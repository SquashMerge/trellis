//! Document-sized retained joins. The caller opens and validates a fresh captured/destination
//! snapshot for each advance. Only private stage rows and bounded cursors survive a yield.
use super::*;
use crate::store::CanonicalInventoryCursor;

const INVENTORY_PAGE_DOCUMENTS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    Reset,
    ClearDestinationInventory,
    Seed,
    CapturedInventory,
    DestinationInventory,
    CapturedDiscovery,
    SplitNames,
    ClaimInventory,
    Eligibility,
    DestinationDiscovery,
    DestinationTargets,
    CapturedTargets,
    WitnessTargets,
    Settlement,
    Closure,
    OutputClosure,
    OutputRows,
    Report,
    Done,
    Failed,
}

/// A single join attempt over an admitted retained batch. Dropping this cursor does not
/// publish anything or clear the durable pending target. The admitted batch owns its stage.
pub(crate) struct JoinContinuation {
    destination: IndexPin,
    limits: BatchLimits,
    mutations: DestinationMutations,
    phase: Phase,
    last: i64,
    inventory_cursor: CanonicalInventoryCursor,
    attempt: i64,
    reset_table: usize,
    output_table: usize,
    stage_base: u64,
    rows: u64,
    ledger: BTreeMap<&'static str, u64>,
    emitted: [i64; OUTPUT_TABLES.len()],
    identical_joins: bool,
    witnessed: bool,
    tallies: BTreeMap<semantic::Language, LanguageTally>,
    /// The producer manifest being hashed, a page a unit, and the captured side's finished one
    /// (freshness rule 2 as amended, #1327).
    manifest: Option<ProducerManifestHasher>,
    captured_manifest: Option<String>,
    /// Whether the producer's languages have the same documents at both pins, once known.
    producer_documents_unchanged: Option<bool>,
    captured_pin: Option<IndexPin>,
    descriptor_sha256: Option<String>,
    split: split::SplitNames,
}

impl JoinContinuation {
    pub(crate) fn new(
        destination: IndexPin,
        limits: BatchLimits,
        mutations: DestinationMutations,
    ) -> Self {
        Self {
            destination,
            limits,
            mutations,
            phase: Phase::Start,
            last: -1,
            inventory_cursor: CanonicalInventoryCursor::default(),
            attempt: 0,
            reset_table: 0,
            output_table: 1,
            stage_base: 0,
            rows: 0,
            ledger: BTreeMap::new(),
            emitted: [0; OUTPUT_TABLES.len()],
            identical_joins: false,
            witnessed: false,
            tallies: BTreeMap::new(),
            manifest: None,
            captured_manifest: None,
            producer_documents_unchanged: None,
            captured_pin: None,
            descriptor_sha256: None,
            split: Default::default(),
        }
    }

    pub(crate) fn new_witnessed(destination: IndexPin, limits: BatchLimits) -> Self {
        let mut continuation = Self::new(destination, limits, DestinationMutations::default());
        continuation.witnessed = true;
        continuation
    }

    fn transition(&mut self, phase: Phase) {
        self.phase = phase;
        self.last = -1;
        self.inventory_cursor = CanonicalInventoryCursor::default();
    }

    /// Returns `None` after one unit, or a sealed batch after all closure checks. An error
    /// poisons this attempt: discard its private stage instead of resuming partial writes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn advance(
        &mut self,
        admitted: &mut AdmittedBatch,
        captured: &NativeReader<'_>,
        destination_reader: &NativeReader<'_>,
        budget: &mut LookupBudget,
        counters: &mut BatchCounters,
        cancel: &CancelFlag,
    ) -> Result<Option<JoinedBatch>> {
        anyhow::ensure!(
            self.phase != Phase::Failed && self.phase != Phase::Done,
            "staged continuation is not active"
        );
        let captured_pin = admitted.captured_pin();
        anyhow::ensure!(
            captured.pin() == captured_pin && destination_reader.pin() == self.destination,
            "staged continuation reader identity changed"
        );
        if let Some(pin) = self.captured_pin {
            anyhow::ensure!(
                pin == captured_pin
                    && self.descriptor_sha256.as_deref() == Some(admitted.descriptor_sha256()),
                "staged continuation admitted identity changed"
            );
        } else {
            self.captured_pin = Some(captured_pin);
            self.descriptor_sha256 = Some(admitted.descriptor_sha256().to_owned());
        }
        let shared = captured_pin == self.destination;
        let stage_budget = admitted.stage().budget(&self.limits);
        let parts = admitted.join_parts()?;
        if self.phase == Phase::Start {
            self.stage_base = stage_bytes(parts.conn)?;
        }
        let ctx = JoinCtx {
            rows: Cell::new(self.rows),
            ledger: RefCell::new(std::mem::take(&mut self.ledger)),
            ..JoinCtx::new(
                parts.conn,
                &self.limits,
                budget,
                self.stage_base,
                shared,
                self.mutations,
                cancel,
            )
        };
        let producer = parts.producer.producer();
        let result = (|| {
            ctx.check_cancel()?;
            let captured_header = captured.header()?;
            let destination_header = destination_reader.header()?;
            let join = build_join(
                &ctx,
                &producer,
                &parts,
                JoinReaders {
                    captured,
                    captured_header: &captured_header,
                    destination: destination_reader,
                    destination_header: &destination_header,
                },
                shared,
                JoinResume {
                    emitted: self.emitted,
                    identical_joins: self.identical_joins,
                    witnessed: self.witnessed,
                },
            );
            let result = in_transaction(ctx.conn, || self.unit(&join, shared));
            self.emitted = join.emitted.get();
            ctx.check_output()?;
            stage_budget.check()?;
            result
        })();
        self.rows = ctx.rows.get();
        self.ledger = ctx.ledger.into_inner();
        *budget = ctx.budget.into_inner();
        let mut measured = ctx.counters.into_inner();
        measured.join_reservation_high_water_bytes = ctx.live.high_water();
        measured.staged_row_attempts = self
            .ledger
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect();
        counters.absorb_join(&measured);
        if result.is_err() {
            self.phase = Phase::Failed;
        }
        result
    }
}

impl JoinContinuation {
    fn document(
        &self,
        join: &StagedJoin<'_>,
        rev: u8,
    ) -> Result<Option<(i64, native::DocumentKey)>> {
        Ok(join.conn().prepare_cached("SELECT ord,language,path FROM nat_docs WHERE rev=?1 AND ord>?2 ORDER BY ord LIMIT 1")?.query_row(
            params![rev, self.last], |row| Ok((row.get(0)?, native::DocumentKey {
                source_set_id: if rev == 0 { join.captured.source_set_id() }
                    else { join.destination.source_set_id() }.to_owned(),
                language: row.get(1)?, path: row.get(2)?,
            })),
        ).optional()?)
    }

    /// One bounded unit of the current phase. Each `step_*` function is one phase's unit: it
    /// does the work of a single call and leaves the cursor where the next call resumes.
    fn unit(&mut self, join: &StagedJoin<'_>, shared: bool) -> Result<Option<JoinedBatch>> {
        match self.phase {
            Phase::Start => self.step_start(join)?,
            Phase::Reset => self.step_reset(join)?,
            Phase::ClearDestinationInventory => self.step_clear_destination_inventory(join)?,
            Phase::Seed => self.step_seed(join)?,
            Phase::CapturedInventory | Phase::DestinationInventory => {
                self.step_inventory(join, shared)?
            }
            Phase::CapturedDiscovery | Phase::DestinationDiscovery => {
                self.step_discovery(join, shared)?
            }
            Phase::SplitNames => {
                if self.split.advance(join.ctx)? {
                    self.transition(Phase::ClaimInventory);
                }
            }
            Phase::ClaimInventory => self.step_claim_inventory(join)?,
            Phase::Eligibility => self.step_eligibility(join, shared)?,
            Phase::DestinationTargets | Phase::CapturedTargets => self.step_targets(join)?,
            Phase::WitnessTargets => self.step_witness_targets(join)?,
            // The producer manifests are a separate bounded inventory pass. Never rescan the
            // whole inventory for every settlement document.
            Phase::Settlement if self.producer_documents_unchanged.is_none() => {
                self.step_manifest(join)?
            }
            Phase::Settlement => self.step_settlement(join, shared)?,
            Phase::Closure => self.step_closure(join)?,
            Phase::OutputClosure => self.step_output_closure(join)?,
            Phase::OutputRows => self.step_output_rows(join)?,
            Phase::Report => return self.step_report(join).map(Some),
            Phase::Done | Phase::Failed => anyhow::bail!("staged continuation is not active"),
        }
        Ok(None)
    }

    /// The phase that follows one side's complete inventory.
    fn after_inventory(&self, shared: bool, rev: u8) -> Phase {
        if shared || rev == 1 {
            if self.witnessed {
                Phase::WitnessTargets
            } else {
                Phase::CapturedDiscovery
            }
        } else {
            Phase::DestinationInventory
        }
    }

    /// The admitted source after the cursor, in `sources` order.
    fn next_source(&self, conn: &Connection) -> Result<Option<(i64, String, String)>> {
        let next = conn
            .prepare_cached(
                "SELECT ord,language,path FROM sources WHERE ord>?1 ORDER BY ord LIMIT 1",
            )?
            .query_row([self.last], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        Ok(next)
    }

    fn step_start(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        // Invalidate any old seal before clearing its output, then delete bounded
        // pages. The stage may still contain the original captured-witness join.
        self.attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed) as i64;
        conn.execute(
            "INSERT OR REPLACE INTO join_state VALUES(1,?1,?2,?3)",
            params![
                self.destination.index_generation.to_string(),
                self.destination.index_revision as i64,
                self.attempt
            ],
        )?;
        conn.execute_batch(CONTINUATION_TABLES_SQL)?;
        self.transition(Phase::Reset);
        Ok(())
    }

    fn step_reset(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        if let Some(table) = reset_tables().nth(self.reset_table) {
            let changed = reset_page(conn, table)?;
            if changed == 0 {
                self.reset_table += 1;
            }
        } else {
            // Empty-table index creation does no whole-corpus work.
            crate::store::staging::build_output_indexes(conn, &mut || {
                join.ctx.check_cancel()?;
                join.ctx.check_output()
            })?;
            for table in &OUTPUT_TABLES[1..] {
                conn.execute_batch(&format!(
                    "CREATE INDEX IF NOT EXISTS continuation_{table}_doc ON {table}(doc)"
                ))?;
            }
            conn.execute_batch("CREATE INDEX IF NOT EXISTS continuation_coverage_key ON out_coverage(language,path)")?;
            self.transition(Phase::ClearDestinationInventory);
        }
        Ok(())
    }

    fn step_clear_destination_inventory(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        let deleted = conn.execute(CLEAR_DESTINATION_DOCS_SQL, [])?;
        if deleted == 0 {
            conn.execute("DELETE FROM nat_done WHERE rev=1", [])?;
            self.transition(Phase::Seed);
        }
        Ok(())
    }

    fn step_seed(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        let page: Vec<i64> = conn
            .prepare_cached(
                "SELECT ord FROM nat_docs WHERE rev=0 AND ord>?1 ORDER BY ord LIMIT 128",
            )?
            .query_map([self.last], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        join.ctx.reserve_rows(RETAINED_SEED, page.len() as u64)?;
        if let Some(last) = page.last() {
            self.last = *last;
        } else {
            self.transition(Phase::CapturedInventory);
        }
        Ok(())
    }

    fn step_inventory(&mut self, join: &StagedJoin<'_>, shared: bool) -> Result<()> {
        let conn = join.conn();
        let rev = u8::from(self.phase == Phase::DestinationInventory);
        let side = if rev == 0 {
            &join.captured
        } else {
            &join.destination
        };
        if exists(conn, "SELECT 1 FROM nat_done WHERE rev=?1", &[&rev])? {
            self.transition(self.after_inventory(shared, rev));
            if shared {
                self.manifest = None;
            }
        } else {
            let page = side
                .reader
                .canonical_inventory_page(&mut self.inventory_cursor, INVENTORY_PAGE_DOCUMENTS)?;
            for document in &page {
                join.ctx.check_cancel()?;
                join.ctx.row("nat_docs")?;
                #[cfg(feature = "test-support")]
                if !self.witnessed && (rev == 1 || shared) {
                    crate::semantic_import::note_destination_document();
                }
                self.last += 1;
                conn.prepare_cached("INSERT INTO nat_docs VALUES(?1,?2,?3,?4,?5,?6,NULL)")?
                    .execute(params![
                        rev,
                        self.last,
                        document.key.language,
                        document.key.path,
                        document.content_hash,
                        document.byte_length as i64
                    ])?;
            }
            if page.is_empty() {
                #[cfg(feature = "test-support")]
                if !self.witnessed && (rev == 1 || shared) {
                    crate::semantic_import::note_destination_index_build();
                }
                conn.execute("INSERT INTO nat_done VALUES(?1)", [rev])?;
                self.transition(self.after_inventory(shared, rev));
                self.manifest = None;
            }
        }
        Ok(())
    }

    fn step_discovery(&mut self, join: &StagedJoin<'_>, shared: bool) -> Result<()> {
        let captured = self.phase == Phase::CapturedDiscovery;
        let side = if captured {
            &join.captured
        } else {
            &join.filtered
        };
        if let Some((ord, document)) = self.document(join, side.rev)? {
            streaming::discover_document(
                side,
                join.admitted_encoding,
                if !captured {
                    streaming::TargetStatus::OwnAndCaptured
                } else if shared {
                    streaming::TargetStatus::Own
                } else {
                    streaming::TargetStatus::None
                },
                &document,
            )?;
            self.last = ord;
        } else if captured {
            self.identical_joins = shared;
            self.transition(Phase::SplitNames);
        } else {
            self.transition(Phase::DestinationTargets);
        }
        Ok(())
    }

    fn step_claim_inventory(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        let next = self.next_source(conn)?;
        if let Some((ord, language, path)) = next {
            anyhow::ensure!(
                !exists(
                    conn,
                    "SELECT 1 FROM claims WHERE source_ord=?1 LIMIT 1",
                    &[&ord]
                )? || exists(
                    conn,
                    "SELECT 1 FROM nat_docs WHERE rev=0 AND language=?1 AND path=?2",
                    &[&language, &path]
                )?,
                "missing admitted claim document"
            );
            self.last = ord;
        } else {
            self.transition(Phase::Eligibility);
        }
        Ok(())
    }

    fn step_eligibility(&mut self, join: &StagedJoin<'_>, shared: bool) -> Result<()> {
        if let Some((ord, document)) = self.document(join, 0)? {
            let (flags, joined) = join.eligibility_document(&document, &captured_global(join)?)?;
            if joined.is_some() && (!flags.eligible || flags.failed) {
                self.identical_joins = false;
            }
            self.last = ord;
        } else {
            self.transition(if shared {
                Phase::Settlement
            } else {
                Phase::DestinationDiscovery
            });
        }
        Ok(())
    }

    fn step_targets(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        let next = self.next_source(conn)?;
        if let Some((ord, language, path)) = next {
            let document = native::DocumentKey {
                source_set_id: join.captured.source_set_id().to_owned(),
                language,
                path,
            };
            streaming::remaining_document_status(
                &join.captured,
                &join.destination,
                ord,
                &document,
                self.phase == Phase::CapturedTargets,
            )?;
            self.last = ord;
        } else {
            self.transition(if self.phase == Phase::DestinationTargets {
                Phase::CapturedTargets
            } else {
                Phase::Settlement
            });
        }
        Ok(())
    }

    fn step_witness_targets(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        let mut statement = conn.prepare_cached(
            "SELECT rowid,rev,language,path,syntax_id,n,named,name_ok,text_bound \
            FROM witness_target_status WHERE rowid>?1 ORDER BY rowid LIMIT 128",
        )?;
        let mut rows = statement.query([self.last])?;
        let mut any = false;
        while let Some(row) = rows.next()? {
            join.ctx.check_cancel()?;
            join.ctx.row("nat_declarations")?;
            let cursor: i64 = row.get(0)?;
            let bytes = [2usize, 3, 4].into_iter().try_fold(0u64, |total, column| {
                let bytes = row.get_ref(column)?.as_bytes()?.len() as u64;
                total.checked_add(bytes).ok_or_else(|| {
                    anyhow::anyhow!(ScipCaptureError::LimitExceeded("unit expansion".into()))
                })
            })?;
            let _owned = join.ctx.live.reserve(bytes)?;
            conn.execute(
                "INSERT INTO nat_declarations SELECT ?1,d.ord,?4,?5,?6,?7,?8 FROM nat_docs d \
                WHERE d.rev=?1 AND d.language=?2 AND d.path=?3",
                params![
                    row.get::<_, u8>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Vec<u8>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, bool>(6)?,
                    row.get::<_, bool>(7)?,
                    row.get::<_, bool>(8)?
                ],
            )?;
            self.last = cursor;
            any = true;
        }
        if !any {
            witness::check_complete(join)?;
            self.transition(Phase::Settlement);
        }
        Ok(())
    }

    /// The first units of settlement: the producer manifests of the captured and then the
    /// destination inventory, a page a call, and whether they agree (freshness rule 2 as
    /// amended, owner ruling 2026-11-25, #1327). A shared pin is one inventory.
    fn step_manifest(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        if join.captured.rev == join.destination.rev {
            self.producer_documents_unchanged = Some(true);
            return Ok(());
        }
        let side = if self.captured_manifest.is_none() {
            &join.captured
        } else {
            &join.destination
        };
        let conn = join.conn();
        let mut statement = conn.prepare_cached(
            "SELECT ord,language,path,content_hash FROM nat_docs WHERE rev=?1 AND ord>?2 ORDER BY ord LIMIT 128")?;
        let page = statement
            .query_map(params![side.rev, self.last], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let manifest = self.manifest.get_or_insert_with(|| {
            ProducerManifestHasher::new(side.source_set_id(), &join.producer.languages)
        });
        for (ord, language, path, hash) in &page {
            manifest.push(language, path, hash);
            self.last = *ord;
        }
        if page.is_empty() {
            let finished = self.manifest.take().expect("manifest initialized").finish();
            self.last = -1;
            match self.captured_manifest.take() {
                None => self.captured_manifest = Some(finished),
                Some(captured) => {
                    self.producer_documents_unchanged = Some(captured == finished);
                }
            }
        }
        Ok(())
    }

    fn step_settlement(&mut self, join: &StagedJoin<'_>, shared: bool) -> Result<()> {
        if let Some((ord, document)) = self.document(join, join.destination.rev)? {
            if self.witnessed && witness::copied(join, &document)? {
                self.last = ord;
                return Ok(());
            }
            let captured = captured_global(join)?;
            let destination = if shared {
                captured.eligible_view()?
            } else {
                streaming::CompletedGlobal::new(
                    join.ctx,
                    1,
                    false,
                    join.destination.source_set_id(),
                )?
            };
            let (flags, excluded) = if self.witnessed {
                witness::document_flags(join, &document)?
            } else {
                join.document_flags(&document)?
            };
            let outcome = if flags.eligible && !flags.failed {
                join.settle_document(
                    &document,
                    &captured,
                    &destination,
                    self.producer_documents_unchanged
                        .context("producer manifests not compared")?,
                    None,
                )?
            } else {
                settle::DocumentOutcome::default()
            };
            join.document_coverage(
                &document,
                flags,
                excluded.as_deref(),
                &outcome,
                &mut self.tallies,
            )?;
            self.last = ord;
        } else {
            #[cfg(feature = "test-support")]
            crate::semantic_batch::testing::run_before_closure_hook(join.conn());
            self.transition(Phase::Closure);
        }
        Ok(())
    }

    fn step_closure(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        if let Some((ord, document)) = self.document(join, join.destination.rev)? {
            if !(self.witnessed && witness::copied(join, &document)?) {
                self.closure_document(join, &document)?;
            }
            self.last = ord;
        } else {
            self.transition(Phase::OutputClosure);
        }
        Ok(())
    }

    fn step_output_closure(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        let next: Option<(i64, String, String)> = conn
            .prepare_cached(
                "SELECT ord,language,path FROM out_coverage WHERE ord>?1 ORDER BY ord LIMIT 1",
            )?
            .query_row([self.last], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        if let Some((ord, language, path)) = next {
            let at = || Some(format!("{language} document {path}"));
            if !exists(
                conn,
                "SELECT 1 FROM continuation_closure_documents WHERE language=?1 AND path=?2",
                &[&language, &path],
            )? {
                return Err(closure_failure("coverage on an unselected document", at()));
            }
            if exists(
                conn,
                "SELECT 1 FROM out_coverage WHERE language=?1 AND path=?2 AND ord<>?3 LIMIT 1",
                &[&language, &path, &ord],
            )? {
                return Err(closure_failure("duplicate coverage row", at()));
            }
            self.last = ord;
        } else {
            self.transition(Phase::OutputRows);
        }
        Ok(())
    }

    fn step_output_rows(&mut self, join: &StagedJoin<'_>) -> Result<()> {
        let conn = join.conn();
        if let Some(table) = OUTPUT_TABLES.get(self.output_table) {
            let page = conn
                .prepare_cached(&format!(
                    "SELECT ord,doc FROM {table} WHERE ord>?1 ORDER BY ord LIMIT 128"
                ))?
                .query_map([self.last], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (ord, doc) in &page {
                join.ctx.check_cancel()?;
                if !exists(conn, "SELECT 1 FROM out_coverage WHERE ord=?1", &[doc])? {
                    return Err(closure_failure("semantic row without coverage", None));
                }
                self.last = *ord;
            }
            if page.is_empty() {
                self.output_table += 1;
                self.last = -1;
            }
        } else {
            self.transition(Phase::Report);
        }
        Ok(())
    }

    fn step_report(&mut self, join: &StagedJoin<'_>) -> Result<JoinedBatch> {
        let report = join.report(std::mem::take(&mut self.tallies))?;
        self.transition(Phase::Done);
        Ok(JoinedBatch::seal(
            self.captured_pin.expect("captured identity initialized"),
            self.destination,
            join.destination_id().to_owned(),
            join.descriptor_sha256.to_owned(),
            self.attempt,
            report,
        ))
    }
}

/// The tables a continuation adds to the stage.
const CONTINUATION_TABLES_SQL: &str = "CREATE TABLE IF NOT EXISTS continuation_symbol_keys(artifact INTEGER NOT NULL,key TEXT NOT NULL,symbol TEXT,scope TEXT NOT NULL,PRIMARY KEY(artifact,key));
                    CREATE INDEX IF NOT EXISTS continuation_symbol_buckets ON continuation_symbol_keys(artifact,symbol,scope);
                    CREATE TABLE IF NOT EXISTS continuation_closure_documents(language TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(language,path));";

/// Deletes one page of the destination's native documents.
const CLEAR_DESTINATION_DOCS_SQL: &str = "DELETE FROM nat_docs WHERE rev=1 AND ord IN \
    (SELECT ord FROM nat_docs WHERE rev=1 ORDER BY ord LIMIT 128)";

/// Every table a reset empties, in order.
fn reset_tables() -> impl Iterator<Item = &'static str> {
    JOIN_TABLES
        .iter()
        .copied()
        .chain(["continuation_symbol_keys", "continuation_closure_documents"])
}

/// The key of a join table stored `WITHOUT ROWID`.
fn reset_key(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "nat_declarations" => Some(&["rev", "doc_ord", "syntax_id", "n"]),
        "g_definitions" => Some(&["side", "symbol", "local_doc", "owner_doc", "syntax_id"]),
        _ => None,
    }
}

/// Deletes one row by `key`, or a page of rows by rowid.
fn reset_sql(table: &str, key: Option<&[&str]>) -> String {
    match key {
        Some(key) => format!("DELETE FROM {table} WHERE {}=?", key.join("=? AND ")),
        None => format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} LIMIT 128)"),
    }
}

fn reset_page(conn: &Connection, table: &str) -> Result<usize> {
    let key = reset_key(table);
    let mut delete = conn.prepare(&reset_sql(table, key))?;
    let Some(key) = key else {
        return Ok(delete.execute([])?);
    };
    // Row by row: for a list of keys with several columns, SQLite 3.55 scans the table (#2047).
    let rows = conn
        .prepare(&format!("SELECT {} FROM {table} LIMIT 128", key.join(",")))?
        .query_map([], |row| {
            (0..key.len())
                .map(|column| row.get(column))
                .collect::<rusqlite::Result<Vec<rusqlite::types::Value>>>()
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for row in &rows {
        delete.execute(rusqlite::params_from_iter(row))?;
    }
    Ok(rows.len())
}

/// A per-document closure check (#1603): a failure is typed `index_failed: <check>` and names
/// the document for the daemon's failure line.
fn closure_check(ok: bool, check: &'static str, document: &native::DocumentKey) -> Result<()> {
    if ok {
        return Ok(());
    }
    Err(closure_failure(
        check,
        Some(format!("{} document {}", document.language, document.path)),
    ))
}

/// The captured side's completed global rows, with a live reservation for their source set.
fn captured_global<'a>(join: &StagedJoin<'a>) -> Result<streaming::CompletedGlobal<'a>> {
    streaming::CompletedGlobal::new(join.ctx, 0, false, join.captured.source_set_id())
}

impl JoinContinuation {
    fn closure_document(
        &self,
        join: &StagedJoin<'_>,
        document: &native::DocumentKey,
    ) -> Result<()> {
        let conn = join.conn();
        let coverage: Option<(i64, String, Option<String>)> = conn
            .prepare_cached(
                "SELECT ord,body,provenance FROM out_coverage WHERE language=?1 AND path=?2",
            )?
            .query_row(params![document.language, document.path], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        let requested = join
            .producer
            .languages
            .contains(&language_of(&document.language)?);
        closure_check(
            coverage.is_some() == requested,
            "coverage count differs from the requested-language source count",
            document,
        )?;
        let Some((doc, body, provenance)) = coverage else {
            return Ok(());
        };
        conn.execute(
            "INSERT INTO continuation_closure_documents VALUES(?1,?2)",
            params![document.language, document.path],
        )?;
        let state: semantic::Coverage = serde_json::from_str(&body)?;
        join.reference_closure(Some(doc))?;
        if let Some(provenance) = provenance.as_deref() {
            let provenance: serde_json::Value = serde_json::from_str(provenance)?;
            closure_check(
                exists(
                    conn,
                    "SELECT 1 FROM nat_docs WHERE rev=0 AND language=?1 AND path=?2 AND content_hash=?3",
                    &[
                        &document.language,
                        &document.path,
                        &provenance["contentHash"].as_str(),
                    ],
                )? && provenance["document"]["language"].as_str()
                    == Some(document.language.as_str())
                    && provenance["document"]["path"].as_str() == Some(document.path.as_str()),
                "captured proof document hash mismatch",
                document,
            )?;
        }
        for table in &OUTPUT_TABLES[2..=PRODUCER_REFERENCES] {
            closure_check(
                !exists(
                    conn,
                    &format!(
                        "SELECT 1 FROM {table} o WHERE o.doc=?1 AND NOT EXISTS \
                 (SELECT 1 FROM out_provenance p WHERE p.id=o.provenance_id AND p.doc=o.doc) LIMIT 1"
                    ),
                    &[&doc],
                )?,
                "semantic row without provenance",
                document,
            )?;
        }
        closure_check(
            !exists(
                conn,
                // `proof_identities` by its arms (claims hold positive IDs, witness proofs negative
                // ones): a LEFT JOIN of the compound view materialized it per document.
                "SELECT 1 FROM out_provenance o \
             LEFT JOIN claims c ON c.claim_id=o.claim_id \
             LEFT JOIN witness_proofs w ON w.identity_id=o.claim_id \
             LEFT JOIN sources s ON s.ord=COALESCE(c.source_ord,w.source_ord) WHERE o.doc=?1 AND \
             (s.ord IS NULL OR s.language<>?2 OR s.path<>?3 OR o.kind NOT IN (0,1,2,3)) LIMIT 1",
                &[&doc, &document.language, &document.path],
            )?,
            "derived provenance without staged claim",
            document,
        )?;
        if provenance.is_none()
            || !matches!(
                state.state,
                semantic::CoverageState::Complete | semantic::CoverageState::Partial
            )
        {
            closure_check(
                !exists(
                    conn,
                    "SELECT 1 FROM out_provenance WHERE doc=?1 LIMIT 1",
                    &[&doc],
                )?,
                "proof on non-fact-bearing coverage",
                document,
            )?;
        }
        // One fact per claim and identity: the first duplicate's fact goes to the log line.
        for (table, identity, check) in [
            (
                "out_declaration_bindings",
                "json_extract(body,'$.join.anchor')",
                "duplicate binding fact",
            ),
            (
                "out_call_bindings",
                "json_extract(body,'$.join.anchor')",
                "duplicate binding fact",
            ),
            (
                "out_type_relationships",
                "json_extract(body,'$.kind'),json_extract(body,'$.source'),\
                 json_extract(body,'$.target')",
                "duplicate relationship fact",
            ),
        ] {
            let duplicate: Option<String> = conn
                .prepare_cached(&format!(
                    "SELECT MIN(body) FROM {table} WHERE doc=?1 GROUP BY provenance_id, \
                     {identity} HAVING COUNT(*)>1 LIMIT 1"
                ))?
                .query_row([&doc], |row| row.get(0))
                .optional()?;
            if let Some(fact) = duplicate {
                return Err(closure_failure(
                    check,
                    Some(format!(
                        "{} document {}: {}",
                        document.language,
                        document.path,
                        closure_fact(&fact)
                    )),
                ));
            }
        }
        let mut symbols = conn.prepare_cached(
            "SELECT c.artifact,json_extract(s.body,'$.key'),json_extract(s.body,'$.key.symbol'), \
             json_extract(s.body,'$.key.scope') FROM out_symbols s JOIN out_provenance p \
             ON p.id=s.provenance_id JOIN claims c ON c.claim_id=p.claim_id WHERE s.doc=?1 ORDER BY s.ord")?;
        let mut rows = symbols.query([doc])?;
        while let Some(row) = rows.next()? {
            join.ctx.check_cancel()?;
            let artifact: i64 = row.get(0)?;
            let key: String = row.get(1)?;
            let symbol: Option<String> = row.get(2)?;
            let scope: String = row.get(3)?;
            let conflict = exists(
                conn,
                "SELECT 1 FROM continuation_symbol_keys WHERE artifact=?1 AND key=?2",
                &[&artifact, &key],
            )? || matches!(scope.as_str(), "global" | "target")
                && exists(
                    conn,
                    "SELECT 1 FROM continuation_symbol_keys WHERE artifact=?1 AND symbol=?2 \
                     AND scope IN ('global','target') AND (scope='global' OR ?3='global') LIMIT 1",
                    &[&artifact, &symbol, &scope],
                )?;
            if conflict {
                return Err(ScipCaptureError::InvalidArtifact(DUPLICATE_SYMBOL_KEY.into()).into());
            }
            join.ctx.row("continuation_symbol_keys")?;
            conn.prepare_cached("INSERT INTO continuation_symbol_keys VALUES(?1,?2,?3,?4)")?
                .execute(params![artifact, key, symbol, scope])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_reset_keeps_the_next_page_on_disk() {
        let parent = tempfile::tempdir().unwrap();
        let mut stage =
            crate::store::staging::Stage::create(parent.path(), "cursor", "reset").unwrap();
        let rows = [
            ("out_coverage", "(?1,'java',?2,'{}',NULL,0)"),
            ("out_producer_references", "(?1,?1,X'00',?2)"),
            ("out_reference_regions", "(?1,?1,?2)"),
            ("out_reference_authority", "(?1,?1,0,?1,NULL,?2)"),
            ("out_reference_settlement", "(?1,?1,?2,NULL,'{}')"),
        ];
        {
            let conn = stage.conn().unwrap();
            for (table, values) in rows {
                for ord in 0..129 {
                    conn.execute(
                        &format!("INSERT INTO {table} VALUES{values}"),
                        params![ord, format!("{ord}.java")],
                    )
                    .unwrap();
                }
                assert_eq!(reset_page(conn, table).unwrap(), 128);
            }
        }
        stage.release_connection();
        let conn = stage.conn().unwrap();
        for (table, _) in rows {
            let left: i64 = conn
                .query_row(&format!("SELECT ord FROM {table}"), [], |row| row.get(0))
                .unwrap();
            assert_eq!(left, 128);
            assert_eq!(reset_page(conn, table).unwrap(), 1);
            assert_eq!(reset_page(conn, table).unwrap(), 0);
        }
    }

    /// A reset and the clearing of the destination's documents find their rows by key, never by
    /// a scan of the table per page (#2047), and the tables stored `WITHOUT ROWID` lose a page
    /// at a time like the others.
    #[test]
    fn reset_finds_its_rows_by_key() {
        let parent = tempfile::tempdir().unwrap();
        let mut stage =
            crate::store::staging::Stage::create(parent.path(), "cursor", "plans").unwrap();
        let conn = stage.conn().unwrap();
        conn.execute_batch(CONTINUATION_TABLES_SQL).unwrap();
        let statements = reset_tables()
            .map(|table| reset_sql(table, reset_key(table)))
            .chain([CLEAR_DESTINATION_DOCS_SQL.to_owned()]);
        for sql in statements {
            let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let step: String = plan.raw_query().next().unwrap().unwrap().get(3).unwrap();
            assert!(step.starts_with("SEARCH "), "{step}: {sql}");
        }
        for ord in 0..129_i64 {
            conn.execute(
                "INSERT INTO nat_declarations VALUES(1,?1,zeroblob(16),0,1,1,1)",
                [ord],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO g_definitions VALUES(0,'s',-1,?1,zeroblob(16),1,0)",
                [ord],
            )
            .unwrap();
        }
        for table in ["nat_declarations", "g_definitions"] {
            for deleted in [128, 1, 0] {
                assert_eq!(reset_page(conn, table).unwrap(), deleted, "{table}");
            }
        }
    }

    #[test]
    fn phase_transition_resets_only_document_cursor() {
        let mut cursor = JoinContinuation::new(
            IndexPin {
                index_generation: uuid::Uuid::nil(),
                index_revision: 1,
            },
            BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        );
        cursor.last = 7;
        cursor.rows = 11;
        cursor.emitted = [3; OUTPUT_TABLES.len()];
        cursor.transition(Phase::Eligibility);
        assert_eq!(cursor.phase, Phase::Eligibility);
        assert_eq!(cursor.last, -1);
        assert_eq!(cursor.rows, 11);
        assert_eq!(cursor.emitted, [3; OUTPUT_TABLES.len()]);
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn yielded_join_matches_full_and_reopens_every_snapshot() {
        check_yielded_join(false);
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn yielded_join_resets_and_reopens_nonempty_reference_evidence() {
        check_yielded_join(true);
    }

    #[cfg(feature = "test-support")]
    fn check_yielded_join(rust_references: bool) {
        use crate::semantic_batch::descriptor::SourceManifestHasher;
        use crate::{
            indexer::{IndexOptions, index_workspace_bundle},
            semantic_batch::{StageInput, StageOwner, stage_batch, testing},
        };
        use protobuf::Message;
        use std::sync::{Arc, atomic::AtomicBool};
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        let rust_source = if rust_references {
            std::fs::write(
                root.join("Cargo.toml"),
                include_str!(
                    "../../../tests/fixtures/scip-rust-analyzer-reference-gap/workspace/Cargo.toml"
                ),
            )
            .unwrap();
            include_str!(
                "../../../tests/fixtures/scip-rust-analyzer-reference-gap/workspace/src/lib.rs"
            )
        } else {
            "fn unrelated() {}\n"
        };
        for (name, text) in [
            ("A.java", "class A { void f() {} }"),
            ("B.java", "class B { void g() {} }"),
            ("a.js", "function unrelated() {}\n"),
            ("src/lib.rs", rust_source),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), &root).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let pin = store
            .publish_native(
                &graph,
                &capture,
                &native,
                &leader,
                store.index_baseline().unwrap(),
                &cancel,
            )
            .unwrap();
        drop(leader);
        let (source_set, canonical) = store
            .with_native_reader(pin, |reader| {
                let mut inventory = reader.inventory()?;
                let mut documents = Vec::new();
                while let Some(document) = inventory.next_document()? {
                    documents.push(document);
                }
                Ok((reader.header()?.source_set.id.clone(), documents))
            })
            .unwrap();
        let mut canonical_cursor = CanonicalInventoryCursor::default();
        let mut paged = Vec::new();
        for _ in 0..5 {
            let page = store
                .with_native_reader(pin, |reader| {
                    reader.canonical_inventory_page(&mut canonical_cursor, 1)
                })
                .unwrap();
            assert!(page.len() <= 1);
            if page.is_empty() {
                break;
            }
            paged.extend(page);
        }
        assert_eq!(paged, canonical);
        let sequence = canonical
            .iter()
            .map(|document| (document.key.language.as_str(), document.key.path.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            sequence,
            [
                ("java", "A.java"),
                ("java", "B.java"),
                ("rust", "src/lib.rs"),
                ("javascript", "a.js")
            ]
        );
        let manifest = |documents: &[native::Document]| {
            let mut manifest = SourceManifestHasher::new(&source_set);
            for document in documents {
                manifest.push(
                    &document.key.language,
                    &document.key.path,
                    &document.content_hash,
                );
            }
            manifest.finish()
        };
        let canonical_manifest = manifest(&canonical);
        assert_eq!(manifest(&paged), canonical_manifest);
        let (producer, language, artifact) = if rust_references {
            let pin = crate::producer_pin::pinned_producer_by_id("rust-analyzer").unwrap();
            let mut artifact = scip::types::Index {
                metadata: Some(scip::types::Metadata {
                    tool_info: Some(scip::types::ToolInfo {
                        name: pin.name,
                        version: pin.version,
                        ..Default::default()
                    })
                    .into(),
                    project_root: format!("file://{}", root.display()),
                    text_document_encoding: protobuf::EnumOrUnknown::from_i32(1),
                    ..Default::default()
                })
                .into(),
                ..Default::default()
            }
            .write_to_bytes()
            .unwrap();
            artifact.extend_from_slice(include_bytes!(
                "../../../tests/fixtures/scip-rust-analyzer-reference-gap/documents.scip"
            ));
            ("rust-analyzer", "rust", artifact)
        } else {
            let mut index = scip::types::Index::new();
            for path in ["A.java", "B.java"] {
                let mut document = scip::types::Document::new();
                document.relative_path = path.into();
                document.language = "java".into();
                let symbol = format!("pkg {path}#method().");
                let mut occurrence = scip::types::Occurrence::new();
                occurrence.range = vec![0, 15, 16];
                occurrence.symbol = symbol.clone();
                occurrence.symbol_roles = 1;
                document.occurrences.push(occurrence);
                let mut info = scip::types::SymbolInformation::new();
                info.symbol = symbol;
                info.kind = protobuf::EnumOrUnknown::from_i32(26);
                document.symbols.push(info);
                index.documents.push(document);
            }
            ("scip-java", "java", index.write_to_bytes().unwrap())
        };
        let (descriptor, pages) =
            testing::single_artifact_batch(&capture, producer, language, &artifact).unwrap();
        let independent = rust_references.then(|| {
            let pages: Vec<_> = pages.iter().map(Vec::as_slice).collect();
            let mut inventories = testing::admit_in_memory_from_capture(
                &capture,
                &descriptor,
                &pages,
                &[&artifact],
                &cancel,
            )
            .unwrap();
            let inventory = inventories.pop().unwrap();
            let parsed: crate::batch_descriptor::Descriptor =
                serde_json::from_slice(&descriptor).unwrap();
            let producer = parsed.check_producer().unwrap().producer();
            let (native, sources) = store.retained_native_snapshot_at(pin).unwrap();
            let document = native
                .revision
                .documents
                .iter()
                .find(|doc| doc.key.language == "rust")
                .unwrap();
            let basis = semantic::SemanticBasis {
                producer_id: producer.id.clone(),
                producer_version: producer.version.clone(),
                producer_hash: producer.executable_hash.clone(),
                artifact_hash: inventory.artifact_hashes[0].clone(),
                language: semantic::Language::Rust,
                source_set_id: document.key.source_set_id.clone(),
                revision_id: native.revision.id.clone(),
                source_manifest_hash: inventory.source_manifest_hash.clone(),
                toolchain_hash: native.revision.toolchain_hash.clone(),
                config_hash: native.revision.config_hash.clone(),
                dependency_hash: native.revision.dependency_hash.clone(),
                lookup_dependencies: Vec::new(),
            };
            crate::semantic_import::RejoinResult::from_covered_inventory(
                &inventory,
                &native,
                &sources,
                &native,
                &sources,
                producer,
                &[(document.key.clone(), basis)].into(),
                1,
                &[document.key.clone()].into(),
            )
            .unwrap()
        });
        let batch_dir = root.join(".trellis-semantic-batch-test");
        std::fs::create_dir(&batch_dir).unwrap();
        std::fs::write(batch_dir.join("source-00000.json"), &pages[0]).unwrap();
        std::fs::write(batch_dir.join("coverage-00000.json"), &pages[1]).unwrap();
        std::fs::write(batch_dir.join("artifact.scip"), artifact).unwrap();
        let descriptor_path = batch_dir.join("descriptor.json");
        std::fs::write(&descriptor_path, &descriptor).unwrap();
        let limits = BatchLimits::PRODUCTION;
        let mut counters = BatchCounters::default();
        let mut input = StageInput::external(&root).unwrap();
        input.input_root = batch_dir;
        let mut admitted = stage_batch(
            &store,
            &input,
            StageOwner {
                request_id: "continuation-test",
                incarnation: "claim-1",
            },
            &descriptor_path,
            &crate::scip_raw::sha(&descriptor),
            &limits,
            &mut counters,
            &cancel,
        )
        .unwrap();
        let mut full_budget = LookupBudget::new(&limits);
        let full = join_staged(
            &mut admitted,
            &store,
            pin,
            &limits,
            &mut full_budget,
            &mut counters,
            DestinationMutations::default(),
            &cancel,
        )
        .unwrap();
        let expected = testing::staged_publication_with_references(&mut admitted).unwrap();
        if rust_references {
            assert_eq!(expected.1.references.len(), 1);
            assert!(!expected.1.regions.is_empty());
        }
        let mut cursor =
            JoinContinuation::new(pin, limits.clone(), DestinationMutations::default());
        let mut budget = LookupBudget::new(&limits);
        let mut completed = None;
        let mut phases = BTreeSet::new();
        for _ in 0..256 {
            phases.insert(format!("{:?}", cursor.phase));
            let next = store
                .with_native_reader(pin, |reader| {
                    cursor.advance(
                        &mut admitted,
                        reader,
                        reader,
                        &mut budget,
                        &mut counters,
                        &cancel,
                    )
                })
                .unwrap();
            admitted.stage_mut().release_connection();
            assert!(!admitted.stage().has_connection());
            if let Some(joined) = next {
                completed = Some(joined);
                break;
            }
        }
        let completed = completed.expect("normal mixed-language join completes in bounded units");
        let staged = admitted
            .join_parts()
            .unwrap()
            .conn
            .prepare("SELECT language,path,content_hash FROM nat_docs WHERE rev=0 ORDER BY ord")
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            staged
                .iter()
                .map(|(language, path, _)| (language.as_str(), path.as_str()))
                .collect::<Vec<_>>(),
            sequence
        );
        let mut staged_manifest = SourceManifestHasher::new(&source_set);
        for (language, path, hash) in staged {
            staged_manifest.push(&language, &path, &hash);
        }
        assert_eq!(staged_manifest.finish(), canonical_manifest);
        // One shared pin: the producer's documents are trivially the same at both ends.
        assert_eq!(cursor.producer_documents_unchanged, Some(true));
        assert!(
            phases.contains("CapturedDiscovery")
                && phases.contains("Eligibility")
                && phases.contains("Settlement")
                && phases.contains("Closure")
        );
        assert_eq!(completed.report(), full.report());
        let reopened = testing::staged_publication_with_references(&mut admitted).unwrap();
        if let Some((oracle, references)) = independent {
            assert_eq!(reopened.1, references);
            assert_eq!(reopened.0.coverage, oracle.publication.coverage);
            for field in [
                "requested",
                "matched",
                "skipped",
                "ambiguous",
                "unsupported",
            ] {
                assert_eq!(
                    completed.report()["languages"][0][field],
                    oracle.report["languages"][0][field],
                    "{field}"
                );
            }
        }
        assert_eq!(reopened, expected);
        assert!(completed.attempt() > full.attempt());
        // Explicit reimport admission can grant only its fully validated native destination.
        let granted = admitted
            .validate_reimport_destination(&store, pin, &cancel)
            .unwrap();
        assert_eq!(
            admitted.join_parts().unwrap().reimport_destination,
            Some(granted.as_str())
        );

        // A later native revision rejoins the same admitted claims in separate units.
        std::fs::write(root.join("B.java"), "class B { void renamed() {} }").unwrap();
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let destination = store
            .publish_native(&graph, &capture, &native, &leader, pin, &cancel)
            .unwrap();
        drop(leader);
        let mut budget = LookupBudget::new(&limits);
        let full = join_staged(
            &mut admitted,
            &store,
            destination,
            &limits,
            &mut budget,
            &mut counters,
            DestinationMutations::default(),
            &cancel,
        )
        .unwrap();
        let expected = testing::staged_publication_with_references(&mut admitted).unwrap();
        let mut cursor =
            JoinContinuation::new(destination, limits.clone(), DestinationMutations::default());
        let mut budget = LookupBudget::new(&limits);
        let mut result = None;
        for _ in 0..256 {
            let next = store
                .with_native_reader(pin, |captured| {
                    store.with_native_reader(destination, |destination| {
                        cursor.advance(
                            &mut admitted,
                            captured,
                            destination,
                            &mut budget,
                            &mut counters,
                            &cancel,
                        )
                    })
                })
                .unwrap();
            admitted.stage_mut().release_connection();
            if next.is_some() {
                result = next;
                break;
            }
        }
        assert_eq!(
            result.expect("changed destination completes").report(),
            full.report()
        );
        let actual = testing::staged_publication_with_references(&mut admitted).unwrap();
        assert!(!actual.0.provenance.is_empty());
        assert!(
            actual
                .0
                .provenance
                .iter()
                .all(|row| (row.freshness == semantic::Freshness::Fresh) == rust_references)
        );
        assert_eq!(actual, expected);
        let stage_path = admitted.stage().dir().to_owned();
        let mut cursor =
            JoinContinuation::new(destination, limits, DestinationMutations::default());
        cancel.store(true, Ordering::Relaxed);
        let error = store
            .with_native_reader(pin, |captured| {
                store.with_native_reader(destination, |destination| {
                    cursor.advance(
                        &mut admitted,
                        captured,
                        destination,
                        &mut budget,
                        &mut counters,
                        &cancel,
                    )
                })
            })
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ScipCaptureError>(),
            Some(ScipCaptureError::Cancelled)
        ));
        assert_eq!(cursor.phase, Phase::Failed);
        drop(admitted);
        assert!(!stage_path.exists());
    }
}
