//! Narrow MCP projections over the already admitted selected SQLite snapshot.
use super::*;

mod call_targets;
pub use call_targets::{CallTargets, OtherUses};
use call_targets::{NewCall, new_call};
mod own_declarations;
mod target_keys;
pub use target_keys::McpCode;
pub(crate) mod uses;
pub use uses::{McpUse, McpUses};

use crate::{
    batch_descriptor::GenerationOrigin,
    call_selection::GraphDirection,
    native_records::{Declaration, DocumentKey},
    semantic_records as sem,
};

/// An indexed producer occurrence and its authenticated proof, distinct from a native call.
#[derive(Debug, Clone)]
pub struct McpProducerReference {
    pub version_id: String,
    pub fact: sem::ProducerReference,
    pub provenance: sem::Provenance,
    pub origin: Option<GenerationOrigin>,
    pub projection: Option<crate::model::SemanticProjection>,
    /// #1690: where a producer call is, for a directional read; other rows have none.
    pub site: Option<McpProducerCallSite>,
}

impl McpProducerReference {
    /// A producer call (#1690), not another producer use.
    pub fn is_call(&self) -> bool {
        !self.fact.use_kind.is_reference()
    }
}

/// #1690: a producer call's place in its cached source, so that an agent can open it.
#[derive(Debug, Clone)]
pub struct McpProducerCallSite {
    pub lines: Option<McpLines>,
    pub callee_text: Option<String>,
    pub callee_text_truncated: bool,
    /// #1852: the call runs in a closure, other than one the read is about.
    pub in_closure: bool,
    /// The calling declaration, for a callers read.
    pub caller: Option<McpProducerCaller>,
}

/// A producer call's enclosing declaration; both fields are `None` for a call outside every
/// declaration.
#[derive(Debug, Clone)]
pub struct McpProducerCaller {
    pub lookup_key: Option<String>,
    pub role: Option<String>,
}

/// #1690: which rows of the ordered reference segment a read returns. Rows before `offset`
/// in each subject's segment, and every row past the first `limit` returned in all, are
/// counted but not read, so a read holds at most `limit` rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReferenceWindow {
    pub offset: usize,
    pub limit: usize,
}

impl ReferenceWindow {
    /// Every row: for the tests and fixtures that read a whole small relation.
    pub const ALL: Self = Self {
        offset: 0,
        limit: usize::MAX,
    };
}

pub struct McpReferenceScope<'a> {
    /// Eligible opposite-end documents (source for callers, destination for callees).
    pub documents: Option<&'a BTreeSet<DocumentKey>>,
    pub include_tests: bool,
    /// The root of an outgoing graph. When it is itself test code, its uses are kept; those of
    /// a test closure in a production root are not (#1855).
    pub test_root: Option<&'a str>,
    /// If supplied, start and end must both be in this handler's range.
    pub range: Option<&'a crate::native_records::Range>,
    /// Eligible owners in the selected source scope. Unowned rows are never promoted.
    pub owners: Option<&'a BTreeSet<String>>,
    /// #1690: the rows to read; every row of the scoped segment is still counted.
    pub window: ReferenceWindow,
    /// #1972: how many rows the reader's list has between the producer calls and the producer
    /// references. The window's positions count them.
    pub between: usize,
    /// #1690: the gap candidates of a callers answer that spell its name, by path, line and the
    /// written name's bytes; the read says which of them are producer calls it counts.
    pub candidates: &'a [(String, u64, std::ops::Range<usize>)],
    /// #2006: another name that a use of the callers' subject can be written with.
    pub other_name: Option<&'a str>,
}

impl Default for McpReferenceScope<'_> {
    fn default() -> Self {
        Self {
            documents: None,
            include_tests: true,
            test_root: None,
            range: None,
            owners: None,
            window: ReferenceWindow::ALL,
            between: 0,
            candidates: &[],
            other_name: None,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook (#1743): the rows this thread's producer reference reads visited and the
    /// SQLite VM steps they took, since the last [`take_producer_reference_work`].
    static PRODUCER_REFERENCE_WORK: std::cell::Cell<(usize, i64)> =
        const { std::cell::Cell::new((0, 0)) };
}

/// The producer reference rows visited and VM steps taken on this thread since the last call.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn take_producer_reference_work() -> (usize, i64) {
    PRODUCER_REFERENCE_WORK.with(|work| work.replace((0, 0)))
}

/// The source and destination documents, by path, a whole-checkout display read selects
/// (#1743). The read filters on them in SQL, so it decodes only rows it may keep; `None`
/// admits every path.
#[derive(Clone, Copy, Default)]
pub(crate) struct ReferencePaths<'a> {
    pub sources: Option<&'a BTreeSet<String>>,
    pub destinations: Option<&'a BTreeSet<String>>,
}

#[derive(Clone)]
pub struct McpReferenceRelation {
    /// One group per supplied subject, in the same order, after direction and scope
    /// filtering: the window's rows of that subject's ordered segment (#1690).
    pub groups: Vec<Vec<McpProducerReference>>,
    /// #1690: each subject's whole scoped segment, its producer calls and then its producer
    /// references, counted on every read.
    pub totals: Vec<usize>,
    /// #1690: how many of each subject's `totals` are producer calls.
    pub call_totals: Vec<usize>,
    /// #1690: the scope's `candidates` that are one of the counted producer calls.
    pub candidate_calls: BTreeSet<(String, u64)>,
    /// #1690: the segment position of each group's first row.
    pub offset: usize,
    pub unmeasured: super::unmeasured::Unmeasured,
}

/// Use the same per-language producer selection as calls. In particular, a language with
/// ambiguous defaults has no selected producer.
pub(super) fn reference_producers(
    db: &Connection,
    selected: &ReadRevision,
    producer: Option<&str>,
) -> Result<String> {
    let selection = semantic_display::select_producers(db, &selected.key, producer)?;
    let producers: BTreeMap<_, _> = sem::LANGUAGE_ORDER
        .iter()
        .filter_map(|language| selection.producer(language).map(|id| (*language, id)))
        .collect();
    Ok(serde_json::to_string(&producers)?)
}

/// What the cheap first pass of a directional reference read sees of one matching row: its
/// keys, endpoints and roles, before its fact or proof is decoded.
struct ReferenceKey {
    subject: usize,
    fact_row: i64,
    document: DocumentKey,
    range: crate::native_records::Range,
    target_document: DocumentKey,
    owner: Option<Vec<u8>>,
    source_test: bool,
    target_test: bool,
    call: bool,
}

#[cfg(feature = "test-support")]
thread_local! {
    /// Producer reference rows decoded in full on this thread (#1690 tests).
    static REFERENCE_ROWS_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl EvidenceResponse {
    /// The producer reference rows decoded in full on this thread since the last call: a
    /// paged read decodes only its window (#1690 tests).
    #[cfg(feature = "test-support")]
    pub fn take_reference_rows_decoded_for_tests() -> usize {
        REFERENCE_ROWS_DECODED.with(|rows| rows.replace(0))
    }

    /// Directional references for a list, or for exactly the graph subjects retained after
    /// native fit. Pass one subject for a standalone list or an Explore section.
    ///
    /// #1690: each subject's rows form one ordered segment: producer calls before producer
    /// references, each by source path, language, start and end, then by target language, path
    /// and ID (for callees the subject is the owner, so the owner comes first). A first pass reads only keys, applies the scope, counts
    /// every subject's segment and picks the window's rows; only those are decoded. More
    /// matching rows than the reference site bound fail `bounded_work`.
    pub fn mcp_producer_references(
        &self,
        pin: IndexPin,
        producer: Option<&str>,
        direction: GraphDirection,
        subjects: &[&Declaration],
        scope: &McpReferenceScope<'_>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpReferenceRelation> {
        let selected = self.selected(Some(pin))?;
        let producers = reference_producers(&self.db, &selected, producer)?;
        let mut totals = vec![0_usize; subjects.len()];
        let mut call_totals = vec![0_usize; subjects.len()];
        // The gap candidates that are exactly the callee of a counted producer call.
        let mut candidate_calls = BTreeSet::new();
        // Only an occurrence is a name in the source; a generated use's range is a macro's gap.
        let mut occurrence = self.db.prepare_cached(
            "SELECT raw.record_kind='occurrence' FROM semantic_producer_references r
             JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
             JOIN semantic_raw_proofs raw ON raw.capture_id=p.capture_id
                 AND raw.proof_id=p.derived_from_provenance_id
             WHERE r.rowid=?1",
        )?;
        let mut window = BTreeSet::new();
        let mut first = scope.window.offset;
        let end = scope.window.offset.saturating_add(scope.window.limit);
        let owners = scope
            .owners
            .map(|owners| {
                owners
                    .iter()
                    .filter_map(|id| id_codec::encode_sid(id))
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();
        // The key pass sorts its matching rows before yielding the first, so their number is
        // bounded first, by an index-served count that sorts nothing.
        self.bound_reference_keys(&selected, &producers, direction, subjects, check)?;
        self.read_reference_keys(&selected, &producers, direction, subjects, check, |key| {
            let subject = subjects[key.subject];
            let (other, test) = match direction {
                GraphDirection::Callers => (&key.document, key.source_test),
                GraphDirection::Callees => (
                    &key.target_document,
                    key.target_test
                        || (key.source_test
                            && !(subject.role == crate::native_records::DeclarationRole::Test
                                && scope.test_root == Some(&subject.syntax_id))),
                ),
            };
            if (scope.include_tests || !test)
                && scope.documents.is_none_or(|keys| keys.contains(other))
                && (scope.owners.is_none()
                    || key.owner.as_ref().is_some_and(|id| owners.contains(id)))
                && scope.range.is_none_or(|range| {
                    range.start <= key.range.start && key.range.end <= range.end
                })
            {
                let position = totals[key.subject];
                totals[key.subject] += 1;
                if key.call {
                    call_totals[key.subject] += 1;
                    let mut written = scope
                        .candidates
                        .iter()
                        .filter(|(path, _, written)| {
                            *path == key.document.path
                                && written.start == key.range.start
                                && written.end == key.range.end
                        })
                        .peekable();
                    if written.peek().is_some()
                        && occurrence
                            .query_row([key.fact_row], |row| row.get(0))
                            .optional()?
                            == Some(true)
                    {
                        candidate_calls
                            .extend(written.map(|(path, line, _)| (path.clone(), *line)));
                    }
                }
                let listed = position + if key.call { 0 } else { scope.between };
                if (scope.window.offset..end).contains(&listed) && window.len() < scope.window.limit
                {
                    if window.is_empty() {
                        first = position;
                    }
                    window.insert((key.subject, key.fact_row));
                }
            }
            Ok(())
        })?;
        let mut groups: Vec<Vec<_>> = (0..subjects.len()).map(|_| Vec::new()).collect();
        if !window.is_empty() {
            let rows: Vec<i64> = window.iter().map(|(_, row)| *row).collect();
            self.read_producer_references(
                &selected,
                &producers,
                Some((direction, subjects, &serde_json::to_string(&rows)?)),
                ReferencePaths::default(),
                check,
                |index, fact_row, row| {
                    if window.contains(&(index, fact_row)) {
                        groups[index].push(row);
                    }
                    Ok(())
                },
            )?;
            ensure!(
                groups.iter().map(Vec::len).sum::<usize>() == window.len(),
                self.corrupt_evidence("store_unavailable: producer reference window changed")
            );
            self.locate_producer_calls(&selected, direction, subjects, &mut groups, check)?;
        }
        let unmeasured = self
            .mcp_reference_unmeasured(&selected, &producers, direction, subjects, scope, check)?;
        Ok(McpReferenceRelation {
            groups,
            totals,
            call_totals,
            candidate_calls,
            offset: first,
            unmeasured,
        })
    }

    /// #1690: a selected document's cached text.
    fn producer_call_source(
        &self,
        selected: &ReadRevision,
        document: &DocumentKey,
    ) -> Result<(V8NativeScope, McpSelectedLines)> {
        let scope = v8_native_scope_for(&self.db, document, selected)?.ok_or_else(|| {
            self.corrupt_evidence("store_unavailable: producer call document absent")
        })?;
        let (_, bytes) = self
            .store
            .mcp_selected_raw_source_for(&self.db, &document.path, selected)?
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: producer call source absent")
            })?;
        Ok((scope, McpSelectedLines::new(bytes)))
    }

    /// #1690: give each decoded producer call its lines, callee text and, for callers, its
    /// caller's stable key. One read of each document the window's calls are in.
    fn locate_producer_calls(
        &self,
        selected: &ReadRevision,
        direction: GraphDirection,
        subjects: &[&Declaration],
        groups: &mut [Vec<McpProducerReference>],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let mut documents = BTreeMap::<DocumentKey, Vec<(&str, &mut McpProducerReference)>>::new();
        for (subject, rows) in subjects.iter().zip(groups) {
            for row in rows.iter_mut().filter(|row| row.is_call()) {
                documents
                    .entry(row.fact.document.clone())
                    .or_default()
                    .push((&subject.syntax_id, row));
            }
        }
        for (document, rows) in documents {
            check()?;
            let (scope, source) = self.producer_call_source(selected, &document)?;
            let text = std::str::from_utf8(&source.bytes)
                .map_err(|_| anyhow::anyhow!("unsupported_encoding: producer call source"))?;
            let keys = match direction {
                GraphDirection::Callers => {
                    Some(self.mcp_document_lookup_keys(selected, &scope, Some(&source.bytes))?)
                }
                GraphDirection::Callees => None,
            };
            let closures = self.mcp_document_closures(&scope)?;
            for (subject, row) in rows {
                // A generated use's callee is written nowhere in its range (#1690 C3).
                let (callee_text, callee_text_truncated) = if row.fact.names_target() {
                    mcp_callee_text(text, Some(&row.fact.range))?
                } else {
                    (None, false)
                };
                let site = row.site.as_mut().ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: producer call without its site")
                })?;
                site.lines = source.range(&row.fact.range)?;
                site.callee_text = callee_text;
                site.callee_text_truncated = callee_text_truncated;
                let owner = row.fact.owner_syntax_id.as_deref();
                site.in_closure = owner.is_some_and(|id| {
                    closures.holds(id) && (direction == GraphDirection::Callers || id != subject)
                });
                match (&keys, &mut site.caller) {
                    (Some(keys), Some(caller)) => {
                        // #1852: a closure takes the key of its nearest named function.
                        caller.lookup_key = owner
                            .map(|id| closures.function(id).unwrap_or(id))
                            .and_then(|id| keys.get(id).cloned());
                    }
                    _ => site.caller = None,
                }
            }
        }
        Ok(())
    }

    /// The selected producer references whose source and destination paths `paths` admits
    /// and `keep` accepts. Rows outside `paths` are never decoded (#1743).
    pub(crate) fn architecture_producer_references(
        &self,
        pin: IndexPin,
        paths: ReferencePaths<'_>,
        keep: impl Fn(&DocumentKey, &DocumentKey) -> bool,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<McpProducerReference>> {
        let selected = self.selected(Some(pin))?;
        let producers = reference_producers(&self.db, &selected, None)?;
        let mut references = Vec::new();
        self.read_producer_references(&selected, &producers, None, paths, check, |_, _, row| {
            if keep(&row.fact.document, &row.fact.target_document) {
                ensure!(
                    references.len() < crate::references::work::site_limit(),
                    "bounded_work: reference site count"
                );
                references.push(row);
            }
            Ok(())
        })?;
        Ok(references)
    }

    /// The selected rows that match `subjects` in `direction`, as the `matching` CTE of a
    /// reference read, and its JSON subject keys, each with its subject's index.
    fn reference_subjects(
        &self,
        selected: &ReadRevision,
        direction: GraphDirection,
        subjects: &[&Declaration],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<(&'static str, String)> {
        let mut keys = Vec::with_capacity(subjects.len());
        // #1855: a closure and its function may both be subjects; its uses count once.
        let mut seen = BTreeSet::new();
        for (index, subject) in subjects.iter().enumerate() {
            check()?;
            let mut ids = vec![subject.syntax_id.clone()];
            // #1855: a declaration's uses include those of the closures it contains.
            if direction == GraphDirection::Callees
                && let Some(scope) = v8_native_scope_for(&self.db, &subject.document, selected)?
            {
                let closures = self.mcp_document_closures(&scope)?;
                ids.extend(
                    closures
                        .within(&subject.syntax_id)
                        .into_iter()
                        .map(str::to_owned),
                );
            }
            for id in ids {
                if !seen.insert(id.clone()) {
                    continue;
                }
                let id = id_codec::encode_sid(&id).ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: reference subject ID")
                })?;
                keys.push((
                    &subject.document.source_set_id,
                    &subject.document.language,
                    &subject.document.path,
                    hex::encode(id),
                    index,
                    crate::semantic_records::language_group(&subject.document.language)
                        .iter()
                        .find(|&&language| language != subject.document.language),
                ));
            }
        }
        let filter = match direction {
            GraphDirection::Callers => "SELECT s.value->>4 AS subject, r.rowid AS fact_row, p.* FROM json_each(?3) s
                CROSS JOIN semantic_producer_references r INDEXED BY semantic_producer_references_target
                  ON r.target_id=unhex(s.value->>3)
                  AND r.target_language=s.value->>1 AND r.target_path=s.value->>2
                CROSS JOIN semantic_payloads rp ON rp.payload_id=r.payload_id
                CROSS JOIN payloads p ON p.payload_id=r.payload_id AND p.path=rp.path
                  AND p.language=rp.language AND p.source_set=s.value->>0 AND p.language IN (s.value->>1,s.value->>5)",
            GraphDirection::Callees => "SELECT s.value->>4 AS subject, r.rowid AS fact_row, p.* FROM json_each(?3) s
                JOIN payloads p ON p.source_set=s.value->>0 AND p.language=s.value->>1 AND p.path=s.value->>2
                JOIN semantic_producer_references r ON r.payload_id=p.payload_id AND r.owner_id=unhex(s.value->>3)",
        };
        Ok((filter, serde_json::to_string(&keys)?))
    }

    /// #1690: fail `bounded_work` when more rows match `subjects` than the reference site
    /// bound, counting at most one past it through the target or owner index.
    fn bound_reference_keys(
        &self,
        selected: &ReadRevision,
        producers: &str,
        direction: GraphDirection,
        subjects: &[&Declaration],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        check()?;
        if subjects.is_empty() || producers == "{}" {
            return Ok(());
        }
        let (filter, subject_rows) =
            self.reference_subjects(selected, direction, subjects, check)?;
        let limit = crate::references::work::site_limit();
        let matched: i64 = self
            .db
            .prepare_cached(&reference_bound_sql(filter))?
            .query_row(
                params![
                    selected.key,
                    producers,
                    subject_rows,
                    None::<&str>,
                    None::<&str>,
                    i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX)
                ],
                |row| row.get(0),
            )?;
        ensure!(
            usize::try_from(matched).unwrap_or(usize::MAX) <= limit,
            "bounded_work: reference site count"
        );
        check()
    }

    /// #1690: the first pass of a directional read: each matching row's keys, endpoints and
    /// roles in segment order, without decoding its fact or proof.
    fn read_reference_keys(
        &self,
        selected: &ReadRevision,
        producers: &str,
        direction: GraphDirection,
        subjects: &[&Declaration],
        check: &mut dyn FnMut() -> Result<()>,
        mut visit: impl FnMut(ReferenceKey) -> Result<()>,
    ) -> Result<()> {
        check()?;
        if subjects.is_empty() || producers == "{}" {
            return Ok(());
        }
        let (filter, subject_rows) =
            self.reference_subjects(selected, direction, subjects, check)?;
        let sql = reference_sql(
            filter,
            "m.subject,m.fact_row,m.source_set,m.language,m.path,r.start_byte,r.end_byte,
                r.target_language,r.target_path,r.owner_id,owner.role,target.role,
                m.basis_pin IS NOT NULL AND m.source_pending IS NULL,
                target_language.language IS NOT NULL AND endpoint.pending IS NULL,r.is_call",
            "",
            true,
        );
        let mut statement = self.db.prepare_cached(&sql)?;
        let mut rows = statement.query(params![
            selected.key,
            producers,
            subject_rows,
            Option::<&str>::None,
            Option::<&str>::None,
            Option::<&str>::None
        ])?;
        while let Some(row) = rows.next()? {
            check()?;
            self.check_reference_dispositions(row.get(12)?, row.get(13)?)?;
            let target_role: String = row.get::<_, Option<_>>(11)?.ok_or_else(|| {
                self.corrupt_evidence(
                    "store_unavailable: selected producer reference target absent",
                )
            })?;
            let source_set: String = row.get(2)?;
            visit(ReferenceKey {
                subject: usize::try_from(row.get::<_, i64>(0)?)?,
                fact_row: row.get(1)?,
                document: DocumentKey {
                    source_set_id: source_set.clone(),
                    language: row.get(3)?,
                    path: row.get(4)?,
                },
                range: crate::native_records::Range {
                    start: usize::try_from(row.get::<_, i64>(5)?)?,
                    end: usize::try_from(row.get::<_, i64>(6)?)?,
                },
                target_document: DocumentKey {
                    source_set_id: source_set,
                    language: row.get(7)?,
                    path: row.get(8)?,
                },
                owner: row.get(9)?,
                source_test: row.get::<_, Option<String>>(10)?.as_deref() == Some("test"),
                target_test: target_role == "test",
                call: row.get(14)?,
            })?;
        }
        Ok(())
    }

    fn check_reference_dispositions(&self, source: bool, target: bool) -> Result<()> {
        ensure!(
            !source,
            self.corrupt_evidence(
                "store_unavailable: source projection document disposition missing"
            )
        );
        ensure!(
            !target,
            self.corrupt_evidence(
                "store_unavailable: target projection document disposition missing"
            )
        );
        Ok(())
    }

    /// Decode and check each matching row: with `subjects`, only the rows named by the JSON
    /// array of fact rows (a directional read's window); without, every selected row.
    #[allow(clippy::too_many_arguments)]
    fn read_producer_references(
        &self,
        selected: &ReadRevision,
        producers: &str,
        subjects: Option<(GraphDirection, &[&Declaration], &str)>,
        paths: ReferencePaths<'_>,
        check: &mut dyn FnMut() -> Result<()>,
        mut visit: impl FnMut(usize, i64, McpProducerReference) -> Result<()>,
    ) -> Result<()> {
        check()?;
        if subjects.is_some_and(|(_, subjects, _)| subjects.is_empty())
            || producers == "{}"
            || paths.sources.is_some_and(BTreeSet::is_empty)
            || paths.destinations.is_some_and(BTreeSet::is_empty)
        {
            return Ok(());
        }
        let path_set =
            |paths: Option<&BTreeSet<String>>| paths.map(serde_json::to_string).transpose();
        let (source_paths, destination_paths) =
            (path_set(paths.sources)?, path_set(paths.destinations)?);
        let (filter, subject_rows, fact_rows) = match subjects {
            Some((direction, subjects, rows)) => {
                let (filter, keys) =
                    self.reference_subjects(selected, direction, subjects, check)?;
                (filter, keys, Some(rows))
            }
            None => (
                "SELECT 0 AS subject, r.rowid AS fact_row, p.* FROM payloads p
                JOIN semantic_producer_references r ON r.payload_id=p.payload_id WHERE ?3 IS NULL
                AND (?5 IS NULL OR r.target_path IN (SELECT value FROM json_each(?5)))",
                String::new(),
                None,
            ),
        };
        let sql = reference_sql(
            filter,
            "m.subject,m.version_id,m.content_hash,m.language,m.path,m.source_set,m.native,m.basis_pin,
                r.body,r.start_byte,r.end_byte,r.target_language,r.target_path,r.target_id,r.owner_id,
                owner.role,target.role,m.producer_id,p.evidence_kind,raw.record_kind,raw.fact_digest,raw.proof_id,
                f.freshness,b.basis_id,b.producer_id,b.producer_version,b.producer_hash,b.artifact_hash,
                b.language,b.source_set_id,b.captured_native_revision_id,b.source_manifest_hash,
                b.toolchain_hash,b.config_hash,b.dependency_hash,
                json_extract(CAST(batch.descriptor_bytes AS TEXT),'$.generation.origin'),
                rd.language,rd.path,cap.capture_id,m.basis_revision,
                m.basis_pin IS NOT NULL AND m.source_pending IS NULL,
                target_language.language IS NOT NULL AND endpoint.pending IS NULL,m.fact_row,r.is_call",
            "LEFT JOIN semantic_raw_proofs raw ON raw.capture_id=p.capture_id AND raw.proof_id=p.derived_from_provenance_id
            LEFT JOIN semantic_raw_proof_documents rd ON rd.document_id=raw.document_id
            LEFT JOIN semantic_raw_captures cap ON cap.capture_id=raw.capture_id
                AND cap.artifact_hash=b.artifact_hash AND cap.captured_revision=b.captured_native_revision_id
                AND cap.producer_id=m.producer_id AND cap.source_set_id=m.source_set
            LEFT JOIN semantic_raw_batches batch ON batch.batch_id=cap.batch_id",
            subjects.is_some(),
        );
        let mut statement = self.db.prepare_cached(&sql)?;
        #[cfg(test)]
        statement.reset_status(rusqlite::StatementStatus::VmStep);
        let mut rows = statement.query(params![
            selected.key,
            producers,
            subjects.map(|_| subject_rows.as_str()),
            source_paths,
            destination_paths,
            fact_rows
        ])?;
        let mut bases = BTreeMap::<i64, sem::SemanticBasis>::new();
        #[cfg(test)]
        let mut visited = 0;
        while let Some(row) = rows.next()? {
            check()?;
            #[cfg(test)]
            {
                visited += 1;
            }
            #[cfg(feature = "test-support")]
            REFERENCE_ROWS_DECODED.with(|rows| rows.set(rows.get() + 1));
            self.check_reference_dispositions(row.get(40)?, row.get(41)?)?;
            row.get::<_, Option<String>>(16)?.ok_or_else(|| {
                self.corrupt_evidence(
                    "store_unavailable: selected producer reference target absent",
                )
            })?;
            let corrupt =
                || self.corrupt_evidence("store_unavailable: invalid selected producer reference");
            let mut fact: sem::ProducerReference =
                serde_json::from_str(row.get_ref(8)?.as_str()?).map_err(|_| corrupt())?;
            let source_set: String = row.get(5)?;
            let language: String = row.get(3)?;
            let path: String = row.get(4)?;
            let owner: Option<Vec<u8>> = row.get(14)?;
            let owner_role: Option<String> = row.get(15)?;
            let matches_id =
                |stored: Vec<u8>, id: &str| id_codec::encode_sid(id).as_ref() == Some(&stored);
            ensure!(
                fact.document.source_set_id == source_set
                    && fact.document.language == language
                    && fact.document.path == path
                    && fact.content_hash == row.get::<_, String>(2)?
                    && fact.range.start == usize::try_from(row.get::<_, i64>(9)?)?
                    && fact.range.end == usize::try_from(row.get::<_, i64>(10)?)?
                    && fact.target_document.source_set_id == source_set
                    && fact.target_document.language == row.get::<_, String>(11)?
                    && fact.target_document.path == row.get::<_, String>(12)?
                    && matches_id(row.get(13)?, &fact.target_syntax_id)
                    && row.get::<_, bool>(43)? != fact.use_kind.is_reference()
                    && owner.is_some() == owner_role.is_some()
                    && owner.is_some() == fact.owner_syntax_id.is_some()
                    && owner
                        == fact
                            .owner_syntax_id
                            .as_deref()
                            .and_then(id_codec::encode_sid)
                    && row.get::<_, Option<String>>(18)?.as_deref() == Some("semanticReference")
                    && row
                        .get::<_, Option<String>>(19)?
                        .map(semantic_enum::<sem::RecordKind>)
                        .transpose()?
                        == Some(fact.derived_from.record_kind)
                    && fact.proof_form()
                    && row
                        .get::<_, Option<Vec<u8>>>(20)?
                        .is_some_and(|digest| hex::encode(digest) == fact.derived_from.fact_digest)
                    && row
                        .get::<_, Option<Vec<u8>>>(21)?
                        .is_some_and(|id| hex::encode(id) == fact.derived_from.provenance_id)
                    && row.get::<_, Option<String>>(36)?.as_deref() == Some(&language)
                    && row.get::<_, Option<String>>(37)?.as_deref() == Some(&path)
                    && row.get::<_, Option<i64>>(38)?.is_some(),
                corrupt()
            );
            let producer_id: String = row.get(17)?;
            let basis_id: i64 = row.get::<_, Option<_>>(23)?.ok_or_else(corrupt)?;
            let basis = match bases.entry(basis_id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(sem::SemanticBasis {
                        producer_id: row.get(24)?,
                        producer_version: row.get(25)?,
                        producer_hash: row.get(26)?,
                        artifact_hash: row.get(27)?,
                        language: semantic_enum(row.get(28)?)?,
                        source_set_id: row.get(29)?,
                        revision_id: row.get(30)?,
                        source_manifest_hash: row.get(31)?,
                        toolchain_hash: row.get(32)?,
                        config_hash: row.get(33)?,
                        dependency_hash: row.get(34)?,
                        lookup_dependencies: semantic_lookup_dependencies(&self.db, basis_id)?,
                    })
                }
            };
            ensure!(
                basis.producer_id == producer_id
                    && basis.source_set_id == source_set
                    && basis.language.as_str() == language,
                corrupt()
            );
            let freshness = semantic_enum(row.get::<_, Option<String>>(22)?.ok_or_else(corrupt)?)?;
            fact.revision_id = row.get(6)?;
            fact.provenance_id = sem::rejoin_provenance_id(
                &fact.derived_from.provenance_id,
                &fact.revision_id,
                sem::EvidenceKind::SemanticReference,
            );
            let projection = row
                .get::<_, Option<String>>(7)?
                .map(|pin| -> Result<_> {
                    let basis_pin = IndexPin {
                        index_generation: selected.pin.index_generation,
                        index_revision: u64::try_from(row.get::<_, i64>(39)?)?,
                    };
                    ensure!(semantic_pin_key(basis_pin) == pin, corrupt());
                    Ok(crate::model::SemanticProjection {
                        current_pin: selected.pin,
                        semantic_basis_pin: basis_pin,
                        basis_native_revision_id: fact.revision_id.clone(),
                        semantic_status: crate::model::SemanticStatus::OlderBasis,
                    })
                })
                .transpose()?;
            let provenance = sem::Provenance {
                id: fact.provenance_id.clone(),
                producer_id,
                document: fact.document.clone(),
                revision_id: fact.revision_id.clone(),
                content_hash: fact.content_hash.clone(),
                evidence_kind: sem::EvidenceKind::SemanticReference,
                basis: Some(basis.clone()),
                freshness,
                derived_from: Some(fact.derived_from.clone()),
            };
            let origin = row
                .get::<_, Option<String>>(35)?
                .map(semantic_enum)
                .transpose()?;
            // Its place is read with its document, once the window is decoded.
            let site = (!fact.use_kind.is_reference()).then_some(McpProducerCallSite {
                lines: None,
                callee_text: None,
                callee_text_truncated: false,
                in_closure: false,
                caller: Some(McpProducerCaller {
                    lookup_key: None,
                    role: owner_role,
                }),
            });
            visit(
                usize::try_from(row.get::<_, i64>(0)?)?,
                row.get(42)?,
                McpProducerReference {
                    version_id: row.get(1)?,
                    fact,
                    provenance,
                    origin,
                    projection,
                    site,
                },
            )?;
        }
        #[cfg(test)]
        {
            drop(rows);
            let steps = statement.get_status(rusqlite::StatementStatus::VmStep);
            PRODUCER_REFERENCE_WORK.with(|work| {
                let (rows, total) = work.get();
                work.set((rows + visited, total + i64::from(steps)));
            });
        }
        Ok(())
    }

    /// #1688: the documents of a file-level references answer whose uncovered source could
    /// hold another of its sites, at the answer's own pin.
    pub fn architecture_reference_gaps(
        &self,
        pin: IndexPin,
        documents: &[DocumentKey],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<super::unmeasured::ReferenceGaps> {
        if documents.is_empty() {
            return Ok(Default::default());
        }
        let selected = self.selected(Some(pin))?;
        let producers = reference_producers(&self.db, &selected, None)?;
        self.mcp_reference_scope_gaps(&selected, &producers, documents, check)
    }

    /// Captured display context, loaded once per referenced document by the merge, not once
    /// per site. The shared architecture core continues to own structural resolution.
    pub(crate) fn architecture_reference_document(
        &self,
        pin: IndexPin,
        key: &DocumentKey,
    ) -> Result<crate::architecture_inputs::DocumentInput> {
        let selected = self.selected(Some(pin))?;
        let scope = v8_native_scope_for(&self.db, key, &selected)?.ok_or_else(|| {
            self.corrupt_evidence("store_unavailable: reference document missing")
        })?;
        let file = self
            .store
            .selected_source_row_for(&self.db, &key.path, &selected)?
            .filter(|file| file.language == key.language)
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: reference source missing"))?;
        Ok(crate::architecture_inputs::DocumentInput {
            key: key.clone(),
            file,
            declarations: read_native_declarations_v8(&self.db, &scope, None, true)?,
            calls: Vec::new(),
            semantic: Default::default(),
        })
    }
}

impl EvidenceResponse {
    pub fn mcp_language_counts(&self) -> Result<[[u64; 5]; 5]> {
        #[cfg(feature = "test-support")]
        if self
            .store
            .mcp_read_busy_attempts
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count > 0).then(|| count - 1)
            })
            .is_ok()
        {
            return Err(SqliteContention(()).into());
        }
        let selected = self.selected(None)?;
        let mut counts = [[0_u64; 5]; 5];
        let mut rows = self.db.prepare(
            "SELECT language,coverage_selected,coverage_state FROM revision_documents WHERE revision_id=?1"
        )?;
        let records = rows.query_map([&selected.key], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for record in records {
            let (language, chosen, state) = record?;
            let Some(bucket) = crate::semantic_records::language_order(&language) else {
                return Err(self.corrupt_evidence("store_unavailable: invalid selected language"));
            };
            let category = if chosen {
                match state.as_str() {
                    "complete" => 1,
                    "partial" => 2,
                    "failed" => 3,
                    _ => {
                        return Err(
                            self.corrupt_evidence("store_unavailable: invalid selected coverage")
                        );
                    }
                }
            } else {
                4
            };
            counts[bucket][category] += 1;
            if chosen {
                counts[bucket][0] += 1;
            }
        }
        Ok(counts)
    }
}

#[cfg(feature = "test-support")]
impl Store {
    /// Inject direct typed SQLite contention after a W1 selected admission.
    pub fn mcp_busy_reads_for_tests(&self, count: usize) {
        self.mcp_read_busy_attempts.store(count, Ordering::Release);
    }

    /// Use the normal virgin v1 queue staging path before fixture publication.
    pub fn mcp_prepare_virgin_queue_for_tests(&self) -> Result<()> {
        self.prepare_virgin_queue_before_activation()
    }

    /// Introduce one required-row fault through Store's cached connection.
    pub fn mcp_corrupt_find_for_tests(
        &self,
        writer: &topology::WriterGuard,
        fault: &str,
    ) -> Result<()> {
        writer.belongs_to(&self.identity)?;
        self.identity.verify()?;
        writer.verify()?;
        let mut db = self.cache_write()?;
        if fault == "missing_scope" {
            db.pragma_update(None, "foreign_keys", "OFF")?;
        }
        // A length disagreeing with the BLOB can only arrive as on-disk
        // corruption; the schema's CHECK refuses to write it.
        if fault == "bad_length" {
            db.pragma_update(None, "ignore_check_constraints", "ON")?;
        }
        let tx = storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let count = match fault {
            "missing_scope" => tx.execute("UPDATE document_versions SET path='missing.js' WHERE path='a.js'", [])?,
            "missing_header" => tx.execute("DELETE FROM native_version_headers WHERE syntax_id=(SELECT syntax_id FROM native_version_declarations WHERE name='Alpha' LIMIT 1)", [])?,
            "bad_digest" => tx.execute("UPDATE document_versions SET content_hash=?1 WHERE path='a.js'", ["0".repeat(64)])?,
            "bad_length" => tx.execute("UPDATE document_versions SET byte_length=byte_length+1 WHERE path='a.js'", [])?,
            _ => anyhow::bail!("unknown find corruption fixture"),
        };
        ensure!(count == 1, "fixture corruption target absent");
        storage_result(tx.commit())?;
        if fault == "missing_scope" {
            db.pragma_update(None, "foreign_keys", "ON")?;
        }
        if fault == "bad_length" {
            db.pragma_update(None, "ignore_check_constraints", "OFF")?;
        }
        Ok(())
    }

    /// Fixture-only invalid keyed caller role, using Store's cached writer.
    pub fn mcp_corrupt_caller_role_for_tests(
        &self,
        writer: &topology::WriterGuard,
        name: &str,
    ) -> Result<()> {
        writer.belongs_to(&self.identity)?;
        self.identity.verify()?;
        writer.verify()?;
        let mut db = self.cache_write()?;
        db.pragma_update(None, "ignore_check_constraints", "ON")?;
        let result = (|| -> Result<()> {
            let tx = storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
            let changed = storage_result(tx.execute(
                "UPDATE native_version_declarations SET role='invalid' WHERE name=?1 AND vid IN (SELECT vid FROM revision_documents WHERE revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision FROM index_metadata WHERE singleton=1))",
                [name],
            ))?;
            ensure!(changed == 1, "fixture caller absent");
            storage_result(tx.commit())?;
            Ok(())
        })();
        db.pragma_update(None, "ignore_check_constraints", "OFF")?;
        result
    }

    /// Fixture-only foreign indexed call key, through Store's cached writer.
    pub fn mcp_rekey_call_language_for_tests(
        &self,
        writer: &topology::WriterGuard,
        path: &str,
        language: &str,
    ) -> Result<()> {
        writer.belongs_to(&self.identity)?;
        self.identity.verify()?;
        writer.verify()?;
        let mut db = self.cache_write()?;
        let tx = storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let changed = storage_result(tx.execute(
            "UPDATE native_version_calls SET language=?1 WHERE vid=(SELECT vid FROM revision_documents WHERE revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision FROM index_metadata WHERE singleton=1) AND path=?2) AND callee_lookup_key IS NOT NULL",
            params![language, path],
        ))?;
        ensure!(changed == 1, "fixture call absent");
        storage_result(tx.commit())?;
        Ok(())
    }

    /// Fixture-only revision row setup for W1 projection tests. Uses Store's own
    /// cached SQLite connection; never closes another FD on a live index inode.
    pub fn mcp_set_coverage_for_tests(
        &self,
        writer: &topology::WriterGuard,
        path: &str,
        selected: bool,
        state: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(
                state,
                "complete" | "partial" | "failed" | "omitted" | "unsupported"
            ),
            "invalid fixture state"
        );
        writer.belongs_to(&self.identity)?;
        self.identity.verify()?;
        writer.verify()?;
        let mut db = self.cache_write()?;
        let tx = storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let count = storage_result(tx.execute(
            "UPDATE revision_documents SET coverage_selected=?1,coverage_state=?2,coverage_diagnostic=?3 WHERE revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision FROM index_metadata WHERE singleton=1) AND path=?4",
            params![selected, state, (state != "complete").then_some("fixture incomplete coverage"), path],
        ))?;
        anyhow::ensure!(count == 1, "fixture document absent");
        storage_result(tx.commit())?;
        Ok(())
    }
}

/// Verified raw source range from the one selected MCP read snapshot.
#[derive(Clone)]
pub struct McpSource {
    pub path: String,
    pub content_hash: String,
    pub start_line: u64,
    pub end_line: u64,
    pub byte_start: usize,
    pub byte_end: usize,
    pub text: String,
    pub pin: IndexPin,
}

fn mcp_lf_lines(bytes: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .scan(0, |start, line| {
            let bounds = (*start, *start + line.len());
            *start = bounds.1;
            Some(bounds)
        })
}

struct McpSelectedLines {
    bytes: Vec<u8>,
    // Sparse by both line and byte count, so neither long lines nor LF-only
    // source cause repeated full scans or unbounded per-line index allocation.
    checkpoints: Vec<(usize, u64)>,
}

pub(crate) const SOURCE_LINES: u64 = 200;
pub(crate) const SOURCE_BYTES: usize = 16 * 1024;

impl McpSelectedLines {
    fn new(bytes: Vec<u8>) -> Self {
        let mut checkpoints = vec![(0, 1)];
        let mut lines = 1_u64;
        for (at, byte) in bytes.iter().enumerate() {
            if at > 0 && at.is_multiple_of(65536) {
                checkpoints.push((at, lines));
            }
            if *byte == b'\n' {
                lines += 1;
                if (lines - 1).is_multiple_of(256) {
                    checkpoints.push((at + 1, lines));
                }
            }
        }
        Self { bytes, checkpoints }
    }

    fn line(&self, number: u64) -> Option<(usize, usize)> {
        let index = self
            .checkpoints
            .partition_point(|&(_, line)| line < number)
            .saturating_sub(1);
        let (start, line) = self.checkpoints[index];
        let skip = usize::try_from(number.checked_sub(line)?).ok()?;
        mcp_lf_lines(&self.bytes[start..])
            .nth(skip)
            .map(|(from, to)| (start + from, start + to))
    }

    fn range(&self, range: &crate::native_records::Range) -> Result<Option<McpLines>> {
        if !(range.start <= range.end && range.end <= self.bytes.len()) {
            return Err(SelectedIntegrity(
                "store_unavailable: selected byte range outside source".into(),
            )
            .into());
        }
        if self.bytes.is_empty() {
            return Ok(None);
        }
        let line_at = |offset: usize| -> u64 {
            let offset = offset.min(self.bytes.len() - 1);
            let index = self
                .checkpoints
                .partition_point(|&(start, _)| start <= offset)
                - 1;
            let (start, line) = self.checkpoints[index];
            line + self.bytes[start..offset]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count() as u64
        };
        Ok(Some(McpLines {
            start: line_at(range.start),
            end: line_at(if range.end > range.start {
                range.end - 1
            } else {
                range.start
            }),
        }))
    }

    fn declaration_body(
        &self,
        start_byte: usize,
        lines: Option<McpLines>,
    ) -> Result<McpDeclarationBody> {
        let Some(lines) = lines else {
            return Ok(McpDeclarationBody {
                text: String::new(),
                omitted_lines: 0,
            });
        };
        let total = lines.end - lines.start + 1;
        // Use the same EOF convention as `range`, then back up to the start of its line.
        let start_byte = start_byte.min(self.bytes.len() - 1);
        let from = self.bytes[..start_byte]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |at| at + 1);
        // Read at most one byte past the limit, so an unfinished line cannot look complete.
        let bytes = &self.bytes[from..self.bytes.len().min(from + SOURCE_BYTES + 1)];
        let mut end = 0;
        let mut shown = 0;
        for (_, next) in mcp_lf_lines(bytes).take(total.min(SOURCE_LINES) as usize) {
            if next > SOURCE_BYTES {
                break;
            }
            end = next;
            shown += 1;
        }
        Ok(McpDeclarationBody {
            text: mcp_source_text(&bytes[..end])?,
            omitted_lines: total - shown,
        })
    }
}

#[cfg(test)]
fn mcp_lines_for_range(
    bytes: &[u8],
    range: &crate::native_records::Range,
) -> Result<Option<McpLines>> {
    McpSelectedLines::new(bytes.to_vec()).range(range)
}

/// Why a selected source range cannot be read from its cached file: the typed kind behind
/// the wire codes `range_too_large` and `unsupported_encoding` (#818). Its text keeps the
/// code prefix the MCP failure mapping reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceRangeRejected {
    /// More than 200 lines.
    LineCap,
    /// A line past the end of the cached file.
    LineAbsent,
    /// More than 16 KiB of selected bytes.
    ByteCap,
    /// The selected bytes are not UTF-8.
    NotUtf8,
}
impl std::fmt::Display for SourceRangeRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LineCap => "range_too_large: source line cap",
            Self::LineAbsent => "range_too_large: source line absent",
            Self::ByteCap => "range_too_large: source byte cap",
            Self::NotUtf8 => "unsupported_encoding: selected source slice",
        })
    }
}
impl std::error::Error for SourceRangeRejected {}

fn mcp_lf_range(bytes: &[u8], start: u64, end: u64) -> Result<(usize, usize)> {
    ensure!(
        start > 0 && end >= start,
        "invalid_request: reversed source range"
    );
    ensure!(end - start < SOURCE_LINES, SourceRangeRejected::LineCap);
    let first = usize::try_from(start - 1)
        .ok()
        .and_then(|index| mcp_lf_lines(bytes).nth(index));
    let last = usize::try_from(end - 1)
        .ok()
        .and_then(|index| mcp_lf_lines(bytes).nth(index));
    let (from, to) = first
        .map(|(from, _)| from)
        .zip(last.map(|(_, to)| to))
        .ok_or(SourceRangeRejected::LineAbsent)?;
    ensure!(to - from <= SOURCE_BYTES, SourceRangeRejected::ByteCap);
    Ok((from, to))
}

fn mcp_source_text(bytes: &[u8]) -> Result<String> {
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| SourceRangeRejected::NotUtf8)?
        .to_owned())
}

/// #1376: each asked path's stored `(language, file-module role)`, or `None` when the
/// admitted head does not hold it.
pub(crate) type StoredRoles = Vec<Option<(String, String)>>;

impl EvidenceResponse {
    /// #1376: the language and stored file-module role of each of `paths` in the admitted
    /// head, by one keyed lookup each; `None` for a path the head does not hold.
    pub(crate) fn rules_for_files(&self, paths: &[String]) -> Result<(IndexPin, StoredRoles)> {
        let selected = self.selected(None)?;
        let mut statement = self.db.prepare(
            "SELECT m.language,(SELECT d.role FROM native_version_declarations d
                 WHERE d.vid=m.vid AND d.kind='module' AND d.owner_syntax_id IS NULL)
             FROM revision_documents m WHERE m.revision_id=?1 AND m.path=?2 LIMIT 2",
        )?;
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let mut rows = statement.query(params![selected.key, path])?;
            let found = rows
                .next()?
                .map(|row| -> rusqlite::Result<(String, Option<String>)> {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .transpose()?;
            ensure!(
                rows.next()?.is_none(),
                SelectedIntegrity("store_unavailable: ambiguous selected source path".into())
            );
            files.push(match found {
                None => None,
                Some((language, Some(role))) => Some((language, role)),
                Some((_, None)) => {
                    return Err(self.report_index_failure(
                        SelectedIntegrity("store_unavailable: selected file module absent".into())
                            .into(),
                    ));
                }
            });
        }
        Ok((selected.pin, files))
    }

    pub fn mcp_source(
        &self,
        path: &str,
        start_line: u64,
        end_line: u64,
        expected: Option<IndexPin>,
        expected_hash: Option<&str>,
    ) -> Result<Option<McpSource>> {
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let Some((content_hash, bytes)) = self
            .store
            .mcp_selected_raw_source_for(&self.db, path, &selected)?
        else {
            return Ok(None);
        };
        ensure!(
            expected_hash.is_none_or(|hash| hash == content_hash),
            "revision conflict: expected content hash differs from selected source"
        );
        let (byte_start, byte_end) = mcp_lf_range(&bytes, start_line, end_line)?;
        let text = mcp_source_text(&bytes[byte_start..byte_end])?;
        Ok(Some(McpSource {
            path: path.to_owned(),
            content_hash,
            start_line,
            end_line,
            byte_start,
            byte_end,
            text,
            pin: selected.pin,
        }))
    }
}

/// Full selected document-version identity for compact MCP document references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpDocumentVersion {
    pub document: crate::native_records::DocumentKey,
    pub revision_id: String,
    pub content_hash: String,
    pub provenance_id: String,
}

/// Inclusive, 1-based LF-delimited source lines in a selected cached BLOB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McpLines {
    pub start: u64,
    pub end: u64,
}

#[derive(Clone)]
pub struct McpItemSource {
    pub document: McpDocumentVersion,
    pub lines: Option<McpLines>,
    pub stable_lookup_key: Option<String>,
    /// #1852: the item is in the token tree of a macro call that the parser measured.
    pub in_macro: bool,
}

struct McpCheckedSource {
    document: McpDocumentVersion,
    lines: McpSelectedLines,
    macro_expansions: Vec<crate::native_records::Range>,
}

impl McpCheckedSource {
    fn item(&self, range: &crate::native_records::Range) -> Result<McpItemSource> {
        Ok(McpItemSource {
            document: self.document.clone(),
            lines: self.lines.range(range)?,
            stable_lookup_key: None,
            in_macro: crate::native_records::in_macro_expansion(&self.macro_expansions, range),
        })
    }
}

impl EvidenceResponse {
    fn mcp_checked_source<'a>(
        &self,
        cache: &'a mut BTreeMap<crate::native_records::DocumentKey, McpCheckedSource>,
        selected: &ReadRevision,
        declaration: &crate::native_records::Declaration,
        hash: &str,
        provenance: &crate::native_records::Provenance,
    ) -> Result<&'a McpCheckedSource> {
        if !cache.contains_key(&declaration.document) {
            let source = self.mcp_document_version(selected, declaration, hash, provenance)?;
            cache.insert((*declaration.document).clone(), source);
        }
        let source = &cache[&declaration.document];
        if !(*source.document.revision_id == *declaration.revision_id
            && *source.document.provenance_id == *declaration.provenance_id
            && source.document.content_hash == hash
            && provenance.document == source.document.document
            && provenance.revision_id == source.document.revision_id
            && provenance.id == source.document.provenance_id
            && provenance.content_hash == source.document.content_hash)
        {
            return Err(
                self.corrupt_evidence("store_unavailable: selected document proof mismatch")
            );
        }
        Ok(source)
    }

    fn mcp_document_version(
        &self,
        selected: &ReadRevision,
        declaration: &crate::native_records::Declaration,
        hash: &str,
        provenance: &crate::native_records::Provenance,
    ) -> Result<McpCheckedSource> {
        #[cfg(test)]
        super::count_selected_read(|counts| counts.source_reads += 1);
        use sha2::{Digest, Sha256};
        let scope =
            v8_native_scope_for(&self.db, &declaration.document, selected)?.ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: selected document scope absent")
            })?;
        if !(*declaration.revision_id == *scope.native_revision_id
            && *declaration.provenance_id == *scope.proof_id()
            && provenance.document == *declaration.document
            && *provenance.revision_id == *declaration.revision_id
            && *provenance.id == *declaration.provenance_id
            && provenance.content_hash == hash)
        {
            return Err(
                self.corrupt_evidence("store_unavailable: selected document proof mismatch")
            );
        }
        let row: Option<(String, String, String, String, i64, Vec<u8>)> = self
            .db
            .query_row(
                "SELECT s.id,d.language,d.path,d.content_hash,d.byte_length,d.source_bytes
             FROM revision_documents m JOIN document_versions d ON d.vid=m.vid
             JOIN native_source_sets s ON 1=1
             WHERE m.revision_id=?1 AND d.id=?2
               AND s.id=?3 AND m.language=?4 AND m.path=?5
               AND d.language=m.language AND d.path=m.path",
                params![
                    selected.key,
                    scope.version_id,
                    scope.key.source_set_id,
                    scope.key.language,
                    scope.key.path
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let (source_set, language, path, stored_hash, length, bytes) = row.ok_or_else(|| {
            self.corrupt_evidence("store_unavailable: selected raw source version absent")
        })?;
        if !(source_set == declaration.document.source_set_id
            && language == declaration.document.language
            && path == declaration.document.path
            && stored_hash == hash)
        {
            return Err(
                self.corrupt_evidence("store_unavailable: selected raw source identity mismatch")
            );
        }
        if usize::try_from(length).ok() != Some(bytes.len())
            || stored_hash != hex::encode(Sha256::digest(&bytes))
        {
            return Err(self.corrupt_evidence(
                "store_unavailable: selected raw source length or digest mismatch",
            ));
        }
        Ok(McpCheckedSource {
            document: McpDocumentVersion {
                document: (*declaration.document).clone(),
                revision_id: declaration.revision_id.to_string(),
                content_hash: stored_hash,
                provenance_id: declaration.provenance_id.to_string(),
            },
            lines: McpSelectedLines::new(bytes),
            macro_expansions: super::read_native_macro_expansions(&self.db, &scope)?,
        })
    }
}

/// A find result: the emitted hits, each with its document's coverage tuple,
/// and per-language counts of every native coverage tuple in the searched
/// scope (#156). The counts are independent of query, limit and clipping.
pub struct McpFind {
    pub symbols: Vec<McpFindSymbol>,
    /// Per language (java, rust, python, javascript):
    /// [selected, complete, partial, failed, unselected].
    pub scope: [[u64; 5]; 5],
    pub provenance: Vec<crate::native_records::Provenance>,
    pub has_more: bool,
    pub pin: IndexPin,
}

pub struct McpFindSymbol {
    pub declaration: crate::native_records::Declaration,
    pub content_hash: String,
    /// The native coverage tuple of the symbol's document.
    pub coverage: crate::native_records::Coverage,
}

impl EvidenceResponse {
    /// The declarations that `query` finds, of only the documents whose path is in `files` when
    /// given (#851): the first [`APP_FIND_SCAN`] ranked names are filtered, so `has_more` also
    /// holds when that scan stopped before the ranked names ran out.
    pub fn mcp_find_in(
        &self,
        query: &str,
        limit: usize,
        expected: Option<IndexPin>,
        files: Option<&BTreeSet<String>>,
    ) -> Result<McpFind> {
        #[cfg(feature = "test-support")]
        if self
            .store
            .mcp_read_busy_attempts
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count > 0).then(|| count - 1)
            })
            .is_ok()
        {
            return Err(SqliteContention(()).into());
        }
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let scope = self.mcp_find_scope(&selected, &mut || Ok(()))?;
        let lookahead = if files.is_some() {
            APP_FIND_SCAN
        } else {
            limit + 1
        };
        let hits = super::symbol_trigrams::w2_hits(
            &self.db,
            &selected.key,
            query,
            i64::try_from(lookahead)?,
        )?;
        let stopped = files.is_some() && hits.len() >= lookahead;
        let hits: Vec<_> = hits
            .into_iter()
            .filter(|(version, _)| {
                files.is_none_or(|files| {
                    scope
                        .scopes
                        .get(version)
                        .is_some_and(|document| files.contains(&document.key.path))
                })
            })
            .collect();
        let has_more = hits.len() > limit || stopped;
        self.mcp_hydrate_find(
            &selected,
            &scope,
            hits.into_iter().take(limit),
            has_more,
            &mut || Ok(()),
        )
    }
}

/// A document's stable keys refused for its own bounds or encoding: the same on every run,
/// so a suggestion only goes without a label.
fn lookup_keys_refused(error: &anyhow::Error) -> bool {
    let message = error.to_string();
    message.starts_with("input_bounds_exceeded:") || message.starts_with("unsupported_encoding:")
}

/// The stored source of a selected document version.
pub(crate) fn native_source_bytes(db: &Connection, scope: &V8NativeScope) -> Result<Vec<u8>> {
    #[cfg(test)]
    super::count_selected_read(|counts| counts.source_reads += 1);
    Ok(db.query_row(
        "SELECT source_bytes FROM document_versions WHERE id=?1 AND language=?2 AND path=?3",
        params![scope.version_id, scope.key.language, scope.key.path],
        |row| row.get(0),
    )?)
}

impl EvidenceResponse {
    fn mcp_document_lookup_keys(
        &self,
        selected: &ReadRevision,
        scope: &V8NativeScope,
        source: Option<&[u8]>,
    ) -> Result<Arc<BTreeMap<String, String>>> {
        if let Some(keys) = self.stable_lookup_keys.borrow().get(&scope.key) {
            return Ok(keys.clone());
        }
        let declarations = read_native_declarations_v8(&self.db, scope, None, true)?;
        self.document_closures(scope, &declarations)?;
        let needs_source = scope.key.language == "rust"
            && declarations.iter().any(|declaration| {
                declaration.name.is_some()
                    && declaration
                        .ancestors
                        .iter()
                        .any(|key| key.kind == "implementation" && key.name.is_none())
            });
        let owned;
        let text = if needs_source {
            let bytes = match source {
                Some(bytes) => bytes,
                None => {
                    #[cfg(test)]
                    super::count_selected_read(|counts| counts.source_reads += 1);
                    owned = self
                        .store
                        .mcp_selected_raw_source_for(&self.db, &scope.key.path, selected)?
                        .ok_or_else(|| {
                            self.corrupt_evidence("store_unavailable: lookup source absent")
                        })?
                        .1;
                    &owned
                }
            };
            std::str::from_utf8(bytes)
                .map_err(|_| anyhow::anyhow!("unsupported_encoding: lookup source"))?
        } else {
            ""
        };
        let keys = Arc::new(crate::symbol_lookup::keys_from_source(
            &scope.key.path,
            &scope.key.language,
            text,
            &declarations,
        )?);
        self.stable_lookup_keys
            .borrow_mut()
            .insert(scope.key.clone(), keys.clone());
        Ok(keys)
    }

    fn mcp_checked_lookup_key(
        &self,
        selected: &ReadRevision,
        declaration: &crate::native_records::Declaration,
        source: &McpCheckedSource,
    ) -> Result<Option<String>> {
        let scope = v8_native_scope_for(&self.db, &declaration.document, selected)?
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: lookup scope absent"))?;
        Ok(self
            .mcp_document_lookup_keys(selected, &scope, Some(&source.lines.bytes))?
            .get(&declaration.syntax_id)
            .cloned())
    }

    /// #715: the stable lookup keys of `declarations` at `pin`, by syntax ID, for a compact
    /// call graph. Each document's keys are derived once; a declaration without a stable key
    /// (a partial Rust impl parse) is left out.
    pub fn mcp_stable_lookup_keys<'a>(
        &self,
        declarations: impl IntoIterator<Item = &'a crate::native_records::Declaration>,
        pin: IndexPin,
    ) -> Result<BTreeMap<String, String>> {
        let selected = self.selected(Some(pin))?;
        let mut keys = BTreeMap::new();
        for declaration in declarations {
            let scope = v8_native_scope_for(&self.db, &declaration.document, &selected)?
                .ok_or_else(|| self.corrupt_evidence("store_unavailable: lookup scope absent"))?;
            if let Some(key) = self
                .mcp_document_lookup_keys(&selected, &scope, None)?
                .get(&declaration.syntax_id)
            {
                keys.insert(declaration.syntax_id.clone(), key.clone());
            }
        }
        Ok(keys)
    }

    /// #1855: a selected document's closures, read once per response.
    fn mcp_document_closures(
        &self,
        scope: &V8NativeScope,
    ) -> Result<Arc<crate::closures::Closures>> {
        if let Some(closures) = self.closures.borrow().get(&scope.key) {
            return Ok(closures.clone());
        }
        let declarations = read_native_declarations_v8(&self.db, scope, None, true)?;
        self.document_closures(scope, &declarations)
    }

    /// The closures of `declarations`, all of `scope`'s, kept for the response.
    fn document_closures(
        &self,
        scope: &V8NativeScope,
        declarations: &[Declaration],
    ) -> Result<Arc<crate::closures::Closures>> {
        let closures = Arc::new(crate::closures::Closures::new(declarations, &mut || {
            native_source_bytes(&self.db, scope).map(|bytes| Some(bytes.into()))
        })?);
        self.closures
            .borrow_mut()
            .insert(scope.key.clone(), closures.clone());
        Ok(closures)
    }

    /// #1855: how many calls are left out of `declaration`'s outgoing relation, because they
    /// are in closures written in it that belong to no named function here.
    fn mcp_left_out_calls(
        &self,
        selected: &ReadRevision,
        declaration: &Declaration,
    ) -> Result<usize> {
        let scope = v8_native_scope_for(&self.db, &declaration.document, selected)?
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: closure scope absent"))?;
        let closures = self.mcp_document_closures(&scope)?;
        let left_out: BTreeSet<&str> = closures.left_out(&declaration.syntax_id).collect();
        if left_out.is_empty() {
            return Ok(0);
        }
        Ok(read_native_calls_v8(&self.db, &scope, None)?
            .iter()
            .filter(|call| left_out.contains(call.owner_syntax_id.as_str()))
            .count())
    }

    /// #1855: for each closure among `declarations`, the stable lookup key of its nearest named
    /// function, by the closure's syntax ID. A closure that no named function holds is left out.
    pub fn mcp_closure_lookup_keys<'a>(
        &self,
        declarations: impl IntoIterator<Item = &'a crate::native_records::Declaration>,
        pin: IndexPin,
    ) -> Result<BTreeMap<String, String>> {
        let selected = self.selected(Some(pin))?;
        let mut keys = BTreeMap::new();
        for closure in declarations
            .into_iter()
            .filter(|declaration| crate::closures::is_closure(declaration))
        {
            let scope = v8_native_scope_for(&self.db, &closure.document, &selected)?
                .ok_or_else(|| self.corrupt_evidence("store_unavailable: lookup scope absent"))?;
            let named = self.mcp_document_lookup_keys(&selected, &scope, None)?;
            let closures = self.mcp_document_closures(&scope)?;
            if let Some(key) = closures
                .function(&closure.syntax_id)
                .and_then(|function| named.get(function))
            {
                keys.insert(closure.syntax_id.clone(), key.clone());
            }
        }
        Ok(keys)
    }
}

pub struct McpFindSymbolWithLines {
    pub symbol: McpFindSymbol,
    pub source: McpItemSource,
}

pub struct McpFindWithLines {
    pub symbols: Vec<McpFindSymbolWithLines>,
    pub scope: [[u64; 5]; 5],
    pub provenance: Vec<crate::native_records::Provenance>,
    pub has_more: bool,
    pub pin: IndexPin,
}

/// Frozen cached source. Loading validates the selected BLOB once; paging never reads again.
pub struct McpSourceLines {
    pub document: crate::native_records::DocumentKey,
    pub content_hash: String,
    pub pin: IndexPin,
    source: McpSelectedLines,
    total_lines: usize,
    first_line: u64,
}

impl McpSourceLines {
    pub fn total_lines(&self) -> usize {
        self.total_lines
    }

    /// A complete LF-delimited line, with the standalone source guards and raw CRLF bytes.
    pub fn line(&self, offset: usize) -> Result<McpSource> {
        ensure!(offset < self.total_lines, SourceRangeRejected::LineAbsent);
        let (byte_start, byte_end) = self
            .source
            .line(self.first_line + offset as u64)
            .ok_or(SourceRangeRejected::LineAbsent)?;
        ensure!(byte_end - byte_start <= 16384, SourceRangeRejected::ByteCap);
        let text = std::str::from_utf8(&self.source.bytes[byte_start..byte_end])
            .map_err(|_| SourceRangeRejected::NotUtf8)?
            .to_owned();
        Ok(McpSource {
            path: self.document.path.clone(),
            content_hash: self.content_hash.clone(),
            start_line: self.first_line + offset as u64,
            end_line: self.first_line + offset as u64,
            byte_start,
            byte_end,
            text,
            pin: self.pin,
        })
    }
}

/// A file's declarations without its module, all (`?2=0`) or the top-level ones. #1886: what is
/// in an unnamed `function` around top-level code is top level, and the `function` itself isn't.
/// The recursion starts from each such function and reads the owner index for those in it.
const DECLARATIONS_SQL: &str = "WITH RECURSIVE
     file(id) AS (SELECT syntax_id FROM native_version_declarations
       WHERE vid=?1 AND kind='module' AND name IS NULL AND owner_syntax_id IS NULL),
     wrapper(id) AS (SELECT d.syntax_id FROM native_version_declarations d
         WHERE d.vid=?1 AND d.kind='anonymousFunction'
           AND (d.owner_syntax_id IS NULL OR d.owner_syntax_id IN (SELECT id FROM file))
           AND EXISTS (SELECT 1 FROM native_version_header_items h WHERE h.vid=d.vid
             AND h.syntax_id=d.syntax_id AND h.item_kind='modifier' AND h.value='function')
       UNION SELECT d.syntax_id FROM wrapper w CROSS JOIN native_version_declarations d
           ON d.vid=?1 AND d.owner_syntax_id=w.id
         WHERE d.kind='anonymousFunction'
           AND EXISTS (SELECT 1 FROM native_version_header_items h WHERE h.vid=d.vid
             AND h.syntax_id=d.syntax_id AND h.item_kind='modifier' AND h.value='function'))
     SELECT syntax_id FROM native_version_declarations
     WHERE vid=?1 AND syntax_id NOT IN (SELECT id FROM file)
     AND (?2=0 OR (syntax_id NOT IN (SELECT id FROM wrapper)
       AND (owner_syntax_id IS NULL OR owner_syntax_id IN (SELECT id FROM file)
         OR owner_syntax_id IN (SELECT id FROM wrapper))))
     ORDER BY start_byte,end_byte,syntax_id";

impl EvidenceResponse {
    /// Freeze aligned call semantics and own-document statuses for all potentially shown
    /// evidence (including native hints). Retained projectors subsequently close this
    /// inventory over the root, emitted calls and shown hints without another store read.
    pub fn mcp_native_call_semantics<'c, 'd>(
        &self,
        producer: Option<&str>,
        owner: &crate::native_records::DocumentKey,
        calls: impl IntoIterator<Item = &'c crate::native_records::Call>,
        evidence_documents: impl IntoIterator<Item = &'d crate::native_records::DocumentKey>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpSemantic> {
        self.mcp_native_call_semantics_of(producer, owner, calls, None, evidence_documents, check)
    }

    /// The bindings of an incoming relation's kept callers, taken from the scan that kept them
    /// (#1822), with the status of their documents. They were read with the relation's producer
    /// and pin, so this response must read the same pin; they can be taken once.
    pub fn mcp_native_incoming_semantics(
        &self,
        facts: &mut McpNativeIncoming,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpSemantic> {
        check()?;
        let KeptBindings {
            producer,
            pin,
            calls: bound,
        } = facts
            .bindings
            .take()
            .context("store_unavailable: the incoming bindings were already taken")?;
        ensure!(
            pin == self.selected(None)?.pin,
            "store_unavailable: the incoming bindings were read at another basis"
        );
        let producer = producer.as_deref();
        // Every test that reads Explore's callers checks that the scan's bindings are the ones a
        // second read gives, as `callers` uses them (#1982).
        #[cfg(feature = "test-support")]
        {
            let owner = &facts.relation.selected.selected.declaration.document;
            let calls = &facts.relation.calls;
            let mut read = self.mcp_call_semantics_of(
                producer,
                owner,
                calls.iter().map(|call| &call.call),
                None,
            )?;
            let selected = self.selected(None)?;
            let mut own_names = crate::own_names::OwnNames::new(own_declarations::Captured {
                db: &self.db,
                selected: &selected,
            });
            for (call, bound) in calls.iter().zip(&mut read.calls) {
                let language = &call.call.document.language;
                let called = crate::native_records::lookup(language, &call.callee_text)?;
                if let Some(raw) = bound.take() {
                    let own = &mut own_names;
                    let used = own_declarations::as_caller(raw, call.site, &called, own, check)?;
                    *bound = Some(used);
                }
            }
            ensure!(
                format!("{:?}", read.calls) == format!("{bound:?}"),
                "store_unavailable: the incoming scan's bindings disagree with the call reader"
            );
        }
        // #1972: from the callers proven here to those whose binding names another declaration.
        // The sort is stable, so inside a group the ranked order stays.
        let targets = &facts.relation.targets;
        let mut rows: Vec<_> = std::mem::take(&mut facts.relation.calls)
            .into_iter()
            .zip(bound)
            .collect();
        rows.sort_by_key(|(call, bound)| {
            super::semantic_display::BindingMatch::rank(bound.as_ref(), targets.of(call.site))
        });
        let bound;
        (facts.relation.calls, bound) = rows.into_iter().unzip();
        let calls = &facts.relation.calls;
        self.mcp_native_call_semantics_of(
            producer,
            &facts.relation.selected.selected.declaration.document,
            calls.iter().map(|call| &call.call),
            Some(bound),
            calls.iter().map(|call| call.call.document.as_ref()),
            check,
        )
    }

    fn mcp_native_call_semantics_of<'c, 'd>(
        &self,
        producer: Option<&str>,
        owner: &crate::native_records::DocumentKey,
        calls: impl IntoIterator<Item = &'c crate::native_records::Call>,
        bound: Option<Vec<Option<super::CallSemantic>>>,
        evidence_documents: impl IntoIterator<Item = &'d crate::native_records::DocumentKey>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpSemantic> {
        check()?;
        let selected = self.selected(None)?;
        let mut semantic = self.mcp_call_semantics_of(producer, owner, calls, bound)?;
        let mut reader =
            super::semantic_display::SemanticCalls::new(&self.db, &selected, producer)?;
        reader.selection.relabel(&self.auto_run);
        let mut known: BTreeSet<_> = semantic
            .documents
            .iter()
            .map(|status| {
                (
                    status.producer_id.clone(),
                    status.language.clone(),
                    status.path.clone(),
                )
            })
            .collect();
        for document in evidence_documents {
            check()?;
            let Some(producer) = reader.selection.producer(&document.language) else {
                continue;
            };
            let key = (
                producer.to_owned(),
                document.language.clone(),
                document.path.clone(),
            );
            if !known.insert(key) {
                continue;
            }
            if let Some(projection) = super::native_first::semantic_projection_for(
                &self.db,
                selected.pin,
                producer,
                &document.language,
                &document.path,
            )? {
                semantic
                    .documents
                    .push(crate::model::DocumentSemanticStatus {
                        producer_id: producer.to_owned(),
                        language: document.language.clone(),
                        path: document.path.clone(),
                        projection,
                    });
            }
        }
        semantic.documents.sort_by(|a, b| {
            (&a.language, &a.path, &a.producer_id).cmp(&(&b.language, &b.path, &b.producer_id))
        });
        check()?;
        Ok(semantic)
    }

    /// Full indexed document identities, including files without measured declarations.
    pub fn mcp_native_documents(
        &self,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<crate::native_records::DocumentKey>> {
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        check()?;
        let mut statement = self.db.prepare(
            "SELECT s.id,m.language,m.path FROM revision_documents m
             JOIN native_revisions r ON r.id=m.revision_id
             JOIN native_source_sets s ON s.id=r.source_set_id
             WHERE m.revision_id=?1 ORDER BY s.id,m.language,m.path",
        )?;
        let mut rows = statement.query([&selected.key])?;
        let mut documents = Vec::new();
        while let Some(row) = rows.next()? {
            check()?;
            let document = crate::native_records::DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            };
            if crate::semantic_records::language_order(&document.language).is_none() {
                return Err(
                    self.corrupt_evidence("store_unavailable: invalid native coverage language")
                );
            }
            documents.push(document);
        }
        Ok(documents)
    }

    /// The standalone find index's bounded hits, with only names, exact symbol IDs and their
    /// document version IDs. Suggestions do not need hydrated declarations, provenance or
    /// source lines.
    pub(crate) fn mcp_indexed_symbol_names(
        &self,
        probes: &[&str],
        max_name_bytes: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<(String, String, String)>> {
        const PROBE_HITS: i64 = 32;
        let max_name_bytes = i64::try_from(max_name_bytes)?;
        let selected = self.selected(None)?;
        let mut hits = BTreeSet::new();
        for probe in probes {
            // LIMIT bounds hits, not the retained-history scan needed to find them.
            hits.extend(self.search_read(check, |_| {
                super::symbol_trigrams::w2_name_hits(&self.db, &selected.key, probe, PROBE_HITS)
            })?);
        }
        let mut statement = self.db.prepare_cached(
            "SELECT CASE WHEN length(CAST(d.name AS BLOB)) <= ?3 THEN d.name END
             FROM document_versions v
             JOIN native_version_declarations d ON d.vid=v.vid
             WHERE v.id=?1 AND d.syntax_id=?2",
        )?;
        let mut names = Vec::with_capacity(hits.len());
        for (version, id) in hits {
            check()?;
            let name: Option<String> = statement.query_row(
                params![version, id_codec::encode_sid(&id), max_name_bytes],
                |row| row.get(0),
            )?;
            if let Some(name) = name {
                names.push((name, id, version));
            }
        }
        Ok(names)
    }

    /// The stable lookup keys of suggested symbols (#1702), by syntax ID, each from its own
    /// document version's key map; `hits` are `(version, syntax ID)` pairs from
    /// [`Self::mcp_indexed_symbol_names`]. A document whose keys are refused gives its
    /// suggestions no key, so a label never turns a lookup miss into another failure.
    pub(crate) fn mcp_suggestion_lookup_keys(
        &self,
        hits: &[(&str, &str)],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<BTreeMap<String, String>> {
        let mut keys = BTreeMap::new();
        if hits.is_empty() {
            return Ok(keys);
        }
        let selected = self.selected(None)?;
        let scope = self.mcp_find_scope(&selected, check)?;
        for (version, id) in hits {
            check()?;
            let Some(document) = scope.scopes.get(*version) else {
                continue;
            };
            match self.mcp_document_lookup_keys(&selected, document, None) {
                Ok(document_keys) => {
                    if let Some(key) = document_keys.get(*id) {
                        keys.insert((*id).to_owned(), key.clone());
                    }
                }
                Err(error) if lookup_keys_refused(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(keys)
    }

    /// The one callable named `name` directly in a type or impl of an indexed document
    /// `path`, for a literal `path::name` that names no declaration (#1702): a file-qualified
    /// key missing only its type. Every document whose path the literal starts with, followed
    /// by `::` and one further segment, is considered; `None` unless exactly one such member
    /// exists among them, and only when it has a stable key. Never a resolution.
    pub(crate) fn mcp_type_member_candidate(
        &self,
        literal: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<(String, String)>> {
        let selected = self.selected(None)?;
        let scope = self.mcp_find_scope(&selected, check)?;
        let mut found = Vec::new();
        for document in scope.scopes.values() {
            check()?;
            let Some(name) = literal
                .strip_prefix(document.key.path.as_str())
                .and_then(|suffix| suffix.strip_prefix("::"))
                .filter(|name| !name.is_empty() && !name.contains("::"))
            else {
                continue;
            };
            for declaration in read_native_declarations_v8(&self.db, document, None, true)? {
                check()?;
                if declaration.name.as_deref() == Some(name)
                    && matches!(
                        declaration.kind.as_str(),
                        "function" | "method" | "constructor"
                    )
                    && declaration.ancestors.last().is_some_and(|parent| {
                        matches!(parent.kind.as_str(), "type" | "implementation")
                    })
                {
                    found.push((document, declaration.syntax_id));
                    if found.len() > 1 {
                        return Ok(None);
                    }
                }
            }
        }
        let Some((document, id)) = found.pop() else {
            return Ok(None);
        };
        Ok(
            match self.mcp_document_lookup_keys(&selected, document, None) {
                Ok(keys) => keys.get(&id).map(|key| (id, key.clone())),
                Err(error) if lookup_keys_refused(&error) => None,
                Err(error) => Err(error)?,
            },
        )
    }

    /// Exhaustive literal matching, never a ranked search or a first-page uniqueness test.
    pub fn mcp_resolve_native(
        &self,
        literal: &str,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindWithLines> {
        self.mcp_resolve_native_with(literal, &BTreeMap::new(), &BTreeMap::new(), expected, check)
    }

    /// Documents that could contribute the type or member of a Rust associated-item path.
    /// Use the name index to avoid loading the crate's unrelated documents.
    pub(crate) fn rust_named_item_documents(
        &self,
        pin: IndexPin,
        name: &str,
        types: bool,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<BTreeSet<crate::native_records::DocumentKey>> {
        check()?;
        let selected = self.selected(Some(pin))?;
        let mut statement = self.db.prepare_cached(
            "SELECT r.source_set_id, m.path
             FROM native_version_declarations d
             CROSS JOIN revision_documents m ON m.vid=d.vid AND m.revision_id=?1
             JOIN native_revisions r ON r.id=m.revision_id
             WHERE d.name=?2 AND m.language='rust' AND
                 (d.kind='alias' OR (?3 AND d.kind='type')
                                 OR (NOT ?3 AND d.kind IN ('method','variable')))",
        )?;
        let mut rows = statement.query(params![selected.key, name, types])?;
        let mut documents = BTreeSet::new();
        while let Some(row) = rows.next()? {
            check()?;
            documents.insert(crate::native_records::DocumentKey {
                source_set_id: row.get(0)?,
                language: "rust".into(),
                path: row.get(1)?,
            });
        }
        Ok(documents)
    }

    /// [`Self::mcp_resolve_native`], also matching each of `keys`, by the exact document
    /// path it was derived for, as a complete stable lookup key of a declaration in that
    /// document whose every ancestor is a module (#1671: the keys a Rust module path spells
    /// through the proved module tree). Only those paths are looked up; a derived key is
    /// never split into prefixes. Associated-item proofs already identify individual
    /// declarations, so match those by full document identity and syntax ID.
    pub(crate) fn mcp_resolve_native_with(
        &self,
        literal: &str,
        keys: &BTreeMap<String, BTreeSet<String>>,
        associated: &BTreeMap<crate::native_records::DocumentKey, BTreeSet<String>>,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindWithLines> {
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        check()?;
        let scope = self.mcp_find_scope(&selected, check)?;
        let mut hits = BTreeSet::new();
        let mut statement = self.db.prepare(
            // One indexed lookup per selector form; an OR across them scans the table.
            "SELECT v.id,d.syntax_id FROM (
                 SELECT vid,syntax_id FROM native_version_declarations WHERE name=?2
                 UNION SELECT vid,syntax_id FROM native_version_declarations WHERE lookup_key=?2
                 UNION SELECT d.vid,d.syntax_id FROM revision_documents r
                     JOIN native_version_declarations d ON d.vid=r.vid AND d.syntax_id=?3
                     WHERE r.revision_id=?1) d
             JOIN revision_documents m ON m.vid=d.vid AND m.revision_id=?1
             JOIN document_versions v ON v.vid=d.vid",
        )?;
        // An empty literal matches nothing: only `keys` and `associated` are read (#1717).
        if !literal.is_empty() {
            let mut rows = statement.query(params![
                selected.key,
                literal,
                id_codec::encode_sid(literal)
            ])?;
            while let Some(row) = rows.next()? {
                check()?;
                hits.insert((
                    row.get::<_, String>(0)?,
                    id_codec::decode_sid(&row.get::<_, Vec<u8>>(1)?)?,
                ));
            }
            // A syntax ID names its declaration alone, whatever else has it as a name, such as
            // a TypeScript `declare module "sid:v1:…"` (#2159).
            if hits.iter().any(|(_, id)| id == literal) {
                hits.retain(|(_, id)| id == literal);
            }
        }
        for (version, document) in &scope.scopes {
            check()?;
            if let Some(ids) = associated.get(&document.key) {
                hits.extend(ids.iter().map(|id| (version.clone(), id.clone())));
            }
            let path = document.key.path.as_str();
            // The literal is compared against every path prefix, since a stored path may
            // itself contain `::`; derived keys are looked up by their own document path.
            let literal_here = literal
                .strip_prefix(path)
                .is_some_and(|suffix| suffix.starts_with("::"));
            let derived = keys.get(path);
            #[cfg(test)]
            DERIVED_PATH_PROBES.with(|probes| probes.set(probes.get() + 1));
            if !literal_here && derived.is_none() {
                continue;
            }
            let document_keys = self.mcp_document_lookup_keys(&selected, document, None)?;
            let mut through_modules = BTreeSet::new();
            for (id, key) in document_keys.iter() {
                check()?;
                if key == literal {
                    hits.insert((version.clone(), id.clone()));
                } else if derived.is_some_and(|derived| derived.contains(key)) {
                    through_modules.insert(id.as_str());
                }
            }
            // A module path names an item only through modules: every enclosing declaration
            // must be the file's `module` or an inline `mod` (a Rust `namespace`), never a
            // function, impl or other item scope, whose items no path reaches.
            if !through_modules.is_empty() {
                for declaration in read_native_declarations_v8(&self.db, document, None, true)? {
                    check()?;
                    if through_modules.contains(declaration.syntax_id.as_str())
                        && declaration.ancestors.iter().all(|ancestor| {
                            matches!(ancestor.kind.as_str(), "module" | "namespace")
                        })
                    {
                        hits.insert((version.clone(), declaration.syntax_id));
                    }
                }
            }
        }
        let found = self.mcp_hydrate_find(&selected, &scope, hits, false, check)?;
        self.mcp_find_lines(found, check)
    }

    /// All measured declarations of one full identity, optionally only true file children.
    pub fn mcp_native_declarations(
        &self,
        document: &crate::native_records::DocumentKey,
        top_level: bool,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindWithLines> {
        self.mcp_native_declarations_in(
            &BTreeSet::from([document.clone()]),
            top_level,
            expected,
            check,
        )
    }

    /// Batched file/member inventory: read the manifest once and hydrate each selected
    /// document once, in full document-key then native range/identity order.
    pub fn mcp_native_declarations_in(
        &self,
        documents: &BTreeSet<crate::native_records::DocumentKey>,
        top_level: bool,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindWithLines> {
        let (_, found) =
            self.mcp_native_declaration_rows(documents, top_level, 0..usize::MAX, expected, check)?;
        Ok(found)
    }

    /// The rows of [`Self::mcp_native_declarations_in`], with one row for each document before
    /// its declarations: how many declarations each document has, and only those whose row is in
    /// `window`. No other declaration's document or source is read (#2183).
    pub fn mcp_native_declaration_rows(
        &self,
        documents: &BTreeSet<crate::native_records::DocumentKey>,
        top_level: bool,
        window: std::ops::Range<usize>,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<(
        BTreeMap<crate::native_records::DocumentKey, usize>,
        McpFindWithLines,
    )> {
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        check()?;
        let scope = self.mcp_find_scope_in(&selected, Some(documents), check)?;
        let mut hits = Vec::new();
        let mut counts = BTreeMap::new();
        let versions: BTreeMap<_, _> = scope
            .scopes
            .iter()
            .map(|(version, native)| (&native.key, (version, native)))
            .collect();
        let mut position = 0;
        let mut statement = self.db.prepare(DECLARATIONS_SQL)?;
        for document in documents {
            check()?;
            position += 1;
            let Some((version, native)) = versions.get(document) else {
                continue;
            };
            let first = position;
            let mut rows = statement.query(params![native.vid, top_level])?;
            while let Some(row) = rows.next()? {
                check()?;
                if window.contains(&position) {
                    hits.push((
                        (*version).clone(),
                        id_codec::decode_sid(&row.get::<_, Vec<u8>>(0)?)?,
                    ));
                }
                position += 1;
            }
            counts.insert(document.clone(), position - first);
        }
        let found = self.mcp_hydrate_find(&selected, &scope, hits, false, check)?;
        Ok((counts, self.mcp_find_lines(found, check)?))
    }

    /// Load only an included source; callers decide scope before invoking this method.
    /// `range` is a measured byte range, expanded to complete source lines.
    pub fn mcp_native_source_lines(
        &self,
        document: &crate::native_records::DocumentKey,
        range: Option<&crate::native_records::Range>,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<McpSourceLines>> {
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        check()?;
        let Some(native) = v8_native_scope_for(&self.db, document, &selected)? else {
            let declared: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM revision_documents m
                 JOIN native_revisions r ON r.id=m.revision_id
                 WHERE m.revision_id=?1 AND r.source_set_id=?2 AND m.language=?3 AND m.path=?4)",
                params![
                    selected.key,
                    document.source_set_id,
                    document.language,
                    document.path
                ],
                |row| row.get(0),
            )?;
            if declared {
                return Err(
                    self.corrupt_evidence("store_unavailable: selected raw source version absent")
                );
            }
            return Ok(None);
        };
        let (content_hash, length, bytes): (String, i64, Vec<u8>) = self
            .db
            .query_row(
                "SELECT d.content_hash,d.byte_length,d.source_bytes
             FROM revision_documents m JOIN document_versions d ON d.vid=m.vid
             WHERE m.revision_id=?1 AND m.vid=?2 AND m.language=?3 AND m.path=?4
               AND d.language=m.language AND d.path=m.path",
                params![selected.key, native.vid, document.language, document.path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: selected raw source version absent")
            })?;
        use sha2::{Digest, Sha256};
        if usize::try_from(length).ok() != Some(bytes.len())
            || content_hash != hex::encode(Sha256::digest(&bytes))
        {
            return Err(self.corrupt_evidence(
                "store_unavailable: selected raw source length or digest mismatch",
            ));
        }
        let selected_lines = McpSelectedLines::new(bytes);
        let bounds = range
            .map(|range| selected_lines.range(range))
            .transpose()?
            .flatten();
        let first_line = bounds.map_or(1, |lines| lines.start);
        let mut total_lines = 0;
        for (index, line) in mcp_lf_lines(&selected_lines.bytes).enumerate() {
            check()?;
            let number = index as u64 + 1;
            if bounds.is_none_or(|bounds| number >= bounds.start && number <= bounds.end) {
                ensure!(line.1 - line.0 <= 16384, SourceRangeRejected::ByteCap);
                std::str::from_utf8(&selected_lines.bytes[line.0..line.1])
                    .map_err(|_| SourceRangeRejected::NotUtf8)?;
                total_lines += 1;
            }
        }
        Ok(Some(McpSourceLines {
            document: document.clone(),
            content_hash,
            pin: selected.pin,
            source: selected_lines,
            total_lines,
            first_line,
        }))
    }
}

impl EvidenceResponse {
    pub fn mcp_find_with_lines(
        &self,
        query: &str,
        limit: usize,
        expected: Option<IndexPin>,
    ) -> Result<McpFindWithLines> {
        self.mcp_find_with_lines_in(query, limit, expected, None)
    }

    /// [`Self::mcp_find_with_lines`] in only the files `files` names, when given (#851).
    pub fn mcp_find_with_lines_in(
        &self,
        query: &str,
        limit: usize,
        expected: Option<IndexPin>,
        files: Option<&BTreeSet<String>>,
    ) -> Result<McpFindWithLines> {
        let found = self.mcp_find_in(query, limit, expected, files)?;
        self.mcp_find_lines(found, &mut || Ok(()))
    }

    /// Each document version's path at `pin`, by `vid` (#851): what an `app` filter of
    /// a meaning search keeps its ranked hits by.
    pub fn mcp_vid_paths(&self, pin: IndexPin) -> Result<BTreeMap<i64, String>> {
        let selected = self.selected(Some(pin))?;
        let mut statement = self.db.prepare(
            "SELECT vid,path FROM revision_documents WHERE revision_id=?1 AND vid IS NOT NULL",
        )?;
        let rows = statement.query_map([&selected.key], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// Ranked names an `app` filter of a name search scans (#851).
pub const APP_FIND_SCAN: usize = 500;

pub(super) struct McpFindScope {
    pub counts: [[u64; 5]; 5],
    scopes: BTreeMap<String, V8NativeScope>,
}

impl EvidenceResponse {
    /// Scope counts and per-document scopes from one grouped read of the
    /// selected manifest, whatever the document count.
    ///
    /// Coverage tuples are validated per hydrated hit in `mcp_hydrate_find`,
    /// not here. Under #261 selected reads trust what the indexer published,
    /// so corruption in a document that no hit reaches no longer fails the
    /// call; it is found when that document is next hydrated or re-indexed.
    pub(super) fn mcp_find_scope(
        &self,
        selected: &ReadRevision,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindScope> {
        self.mcp_find_scope_in(selected, None, check)
    }

    fn mcp_find_scope_in(
        &self,
        selected: &ReadRevision,
        documents: Option<&BTreeSet<crate::native_records::DocumentKey>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindScope> {
        use crate::native_records::DocumentKey;
        // Include manifest rows without native declarations, including failed and unselected rows.
        let mut stmt = self.db.prepare(
            "SELECT s.id,m.language,m.path,m.coverage_selected,m.coverage_state,
                    d.id,d.vid,r.native_revision_id,d.producer_id
            FROM revision_documents m
            JOIN native_revisions r ON r.id=m.revision_id
            JOIN native_source_sets s ON s.id=r.source_set_id
            LEFT JOIN document_versions d ON d.vid=m.vid
              AND d.language=m.language AND d.path=m.path
            WHERE m.revision_id=?1 ORDER BY s.id,m.language,m.path",
        )?;
        let mut rows = stmt.query([&selected.key])?;
        let mut scope_counts = [[0_u64; 5]; 5];
        let mut scopes = BTreeMap::new();
        while let Some(row) = rows.next()? {
            check()?;
            let key = DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            };
            if documents.is_some_and(|documents| !documents.contains(&key)) {
                continue;
            }
            let chosen: bool = row.get(3)?;
            let state: String = row.get(4)?;
            let Some(language) = crate::semantic_records::language_order(&key.language) else {
                return Err(
                    self.corrupt_evidence("store_unavailable: invalid native coverage language")
                );
            };
            let counts = &mut scope_counts[language];
            if chosen {
                counts[0] += 1;
                counts[match state.as_str() {
                    "complete" => 1,
                    "partial" => 2,
                    _ => 3,
                }] += 1;
            } else {
                counts[4] += 1;
            }
            let version_id: Option<String> = row.get(5)?;
            if let Some(version_id) = version_id {
                scopes.insert(
                    version_id.clone(),
                    V8NativeScope {
                        revision_key: selected.key.clone(),
                        version_id,
                        vid: row.get(6)?,
                        key,
                        native_revision_id: row.get(7)?,
                        producer_id: row.get(8)?,
                        identity: Default::default(),
                    },
                );
            }
        }
        Ok(McpFindScope {
            counts: scope_counts,
            scopes,
        })
    }

    /// Read and validate one hydrated document's native coverage tuple.
    fn mcp_validated_coverage(
        &self,
        scope: &V8NativeScope,
    ) -> Result<crate::native_records::Coverage> {
        let key = &scope.key;
        let row = read_native_coverage_v8(&self.db, scope)?;
        if !(row.revision_id == scope.native_revision_id
            && row.producer_id == scope.producer_id
            && row.language == key.language
            && row.source_set_id == key.source_set_id
            && row.document_path == key.path)
        {
            return Err(
                self.corrupt_evidence("store_unavailable: native coverage identity mismatch")
            );
        }
        let valid_state = match row.state.as_str() {
            "notRequested" => !row.requested && !row.selected && row.diagnostic.is_none(),
            "omitted" | "unsupported" => row.requested && !row.selected && row.diagnostic.is_some(),
            "failed" | "partial" => row.requested && row.selected && row.diagnostic.is_some(),
            "complete" => row.requested && row.selected && row.diagnostic.is_none(),
            _ => false,
        };
        let ordered_roles = |roles: &[String]| {
            roles
                .windows(2)
                .all(|pair| matches!((pair[0].as_str(), pair[1].as_str()), ("definition", "call")))
        };
        if !(valid_state
            && ordered_roles(&row.supported_roles)
            && ordered_roles(&row.observed_roles)
            && row
                .observed_roles
                .iter()
                .all(|role| row.supported_roles.contains(role))
            && row
                .supported_roles
                .iter()
                .all(|role| matches!(role.as_str(), "definition" | "call"))
            && row
                .observed_roles
                .iter()
                .all(|role| matches!(role.as_str(), "definition" | "call")))
        {
            return Err(
                self.corrupt_evidence("store_unavailable: inconsistent native coverage tuple")
            );
        }
        Ok(row)
    }

    pub(super) fn mcp_hydrate_find(
        &self,
        selected: &ReadRevision,
        scope: &McpFindScope,
        hits: impl IntoIterator<Item = (String, String)>,
        has_more: bool,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFind> {
        use crate::native_records::Provenance;
        let scopes = &scope.scopes;
        let mut symbols = Vec::new();
        let mut provenance = Vec::new();
        let mut loaded: BTreeMap<
            String,
            (
                BTreeMap<String, crate::native_records::Declaration>,
                String,
                crate::native_records::Coverage,
            ),
        > = BTreeMap::new();
        for (version, id) in hits {
            check()?;
            let scope = scopes.get(&version).ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: missing native coverage scope")
            })?;
            if !loaded.contains_key(&version) {
                let row = self.mcp_validated_coverage(scope)?;
                let declarations = read_native_declarations_v8(&self.db, scope, None, true)?
                    .into_iter()
                    .map(|d| (d.syntax_id.clone(), d))
                    .collect();
                let hash: String = self.db.query_row(
                    "SELECT content_hash FROM document_versions d JOIN native_source_sets s ON s.id=?2 WHERE d.id=?1 AND d.language=?3 AND d.path=?4",
                    params![scope.version_id, scope.key.source_set_id, scope.key.language, scope.key.path],
                    |r| r.get(0))?;
                loaded.insert(version.clone(), (declarations, hash.clone(), row));
                provenance.push(Provenance {
                    id: scope.proof_id(),
                    producer_id: scope.producer_id.clone(),
                    document: scope.key.clone(),
                    revision_id: scope.native_revision_id.clone(),
                    content_hash: hash,
                    evidence_kind: "measuredSyntax".into(),
                    basis: None,
                    freshness: "fresh".into(),
                    derived_from: None,
                });
            }
            let (declarations, hash, row) = &loaded[&version];
            let declaration = declarations
                .get(&id)
                .ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: selected declaration absent")
                })?
                .clone();
            if !(*declaration.provenance_id == *scope.proof_id()
                && *declaration.revision_id == *scope.native_revision_id)
            {
                return Err(self.corrupt_evidence("store_unavailable: native proof mismatch"));
            }
            symbols.push(McpFindSymbol {
                declaration,
                content_hash: hash.clone(),
                coverage: row.clone(),
            });
        }
        provenance.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(McpFind {
            symbols,
            scope: scope.counts,
            provenance,
            has_more,
            pin: selected.pin,
        })
    }

    pub(super) fn mcp_find_lines(
        &self,
        found: McpFind,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpFindWithLines> {
        let selected = self.selected(Some(found.pin))?;
        // Hits from one document may be interleaved with others in rank order.
        // Visit them document by document so at most one raw BLOB is held (#165).
        let mut by_document: BTreeMap<&crate::native_records::DocumentKey, Vec<usize>> =
            BTreeMap::new();
        for (index, symbol) in found.symbols.iter().enumerate() {
            by_document
                .entry(&symbol.declaration.document)
                .or_default()
                .push(index);
        }
        let mut sources: Vec<Option<McpItemSource>> = std::iter::repeat_with(|| None)
            .take(found.symbols.len())
            .collect();
        for indexes in by_document.into_values() {
            check()?;
            let mut source_cache = BTreeMap::new();
            let first = &found.symbols[indexes[0]].declaration;
            let document_scope = v8_native_scope_for(&self.db, &first.document, &selected)?
                .ok_or_else(|| self.corrupt_evidence("store_unavailable: lookup scope absent"))?;
            for index in indexes {
                check()?;
                let symbol = &found.symbols[index];
                let proof = found
                    .provenance
                    .iter()
                    .find(|proof| *proof.id == *symbol.declaration.provenance_id)
                    .ok_or_else(|| {
                        self.corrupt_evidence("store_unavailable: find provenance absent")
                    })?;
                let checked = self.mcp_checked_source(
                    &mut source_cache,
                    &selected,
                    &symbol.declaration,
                    &symbol.content_hash,
                    proof,
                )?;
                let mut source = checked.item(&symbol.declaration.range)?;
                source.stable_lookup_key = self
                    .mcp_document_lookup_keys(
                        &selected,
                        &document_scope,
                        Some(&checked.lines.bytes),
                    )?
                    .get(&symbol.declaration.syntax_id)
                    .cloned();
                sources[index] = Some(source);
            }
        }
        let symbols = found
            .symbols
            .into_iter()
            .zip(sources)
            .map(|(symbol, source)| McpFindSymbolWithLines {
                symbol,
                source: source.expect("every hit belongs to one document group"),
            })
            .collect();
        Ok(McpFindWithLines {
            symbols,
            scope: found.scope,
            provenance: found.provenance,
            has_more: found.has_more,
            pin: found.pin,
        })
    }
}

/// One selected native declaration with its complete required evidence closure.
#[derive(Clone)]
pub struct McpDeclaration {
    pub declaration: crate::native_records::Declaration,
    pub content_hash: String,
    pub coverage: Vec<crate::native_records::Coverage>,
    pub provenance: Vec<crate::native_records::Provenance>,
    pub pin: IndexPin,
}

impl EvidenceResponse {
    pub fn mcp_declaration(
        &self,
        symbol_id: &str,
        expected: Option<IndexPin>,
    ) -> Result<Option<McpDeclaration>> {
        #[cfg(feature = "test-support")]
        if self
            .store
            .mcp_read_busy_attempts
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count > 0).then(|| count - 1)
            })
            .is_ok()
        {
            return Err(SqliteContention(()).into());
        }
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        self.mcp_declaration_selected(symbol_id, &selected)
    }

    /// Stored evidence on a required path that disagrees with its selected
    /// scope is corruption: it fails typed and schedules a re-index (#261).
    pub(super) fn corrupt_evidence(&self, message: &'static str) -> anyhow::Error {
        SelectedIntegrity(message.into()).into()
    }

    fn mcp_declaration_selected(
        &self,
        symbol_id: &str,
        selected: &ReadRevision,
    ) -> Result<Option<McpDeclaration>> {
        use crate::native_records::Provenance;
        let Some(scope) = v8_owner_scope_for(&self.db, symbol_id, selected)? else {
            return Ok(None);
        };
        let declaration = read_native_declarations_v8(&self.db, &scope, None, true)?
            .into_iter()
            .find(|row| row.syntax_id == symbol_id)
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: selected declaration absent")
            })?;
        if !(*declaration.provenance_id == *scope.proof_id()
            && *declaration.revision_id == *scope.native_revision_id
            && *declaration.document == scope.key)
        {
            return Err(
                self.corrupt_evidence("store_unavailable: selected declaration proof mismatch")
            );
        }
        let coverage = read_native_coverage_v8(&self.db, &scope)?;
        if !(coverage.producer_id == scope.producer_id
            && coverage.language == scope.key.language
            && coverage.source_set_id == scope.key.source_set_id
            && coverage.document_path == scope.key.path
            && coverage.revision_id == scope.native_revision_id
            && coverage.requested
            && coverage.selected
            && matches!(coverage.state.as_str(), "complete" | "partial" | "failed"))
        {
            return Err(
                self.corrupt_evidence("store_unavailable: selected declaration coverage mismatch")
            );
        }
        let hash: String = self.db.query_row(
            "SELECT content_hash FROM document_versions d JOIN native_source_sets s ON s.id=?2 WHERE d.id=?1 AND d.language=?3 AND d.path=?4",
            params![scope.version_id, scope.key.source_set_id, scope.key.language, scope.key.path],
            |r| r.get(0),
        )?;
        let provenance = Provenance {
            id: scope.proof_id(),
            producer_id: scope.producer_id.clone(),
            document: scope.key,
            revision_id: scope.native_revision_id,
            content_hash: hash.clone(),
            evidence_kind: "measuredSyntax".into(),
            basis: None,
            freshness: "fresh".into(),
            derived_from: None,
        };
        Ok(Some(McpDeclaration {
            declaration,
            content_hash: hash,
            coverage: vec![coverage],
            provenance: vec![provenance],
            pin: selected.pin,
        }))
    }
}

#[derive(Clone)]
pub struct McpDeclarationWithLines {
    pub selected: McpDeclaration,
    pub source: McpItemSource,
    pub body: Option<McpDeclarationBody>,
}

#[derive(Clone)]
pub struct McpDeclarationBody {
    pub text: String,
    pub omitted_lines: u64,
}

impl EvidenceResponse {
    pub fn mcp_declaration_with_lines(
        &self,
        symbol_id: &str,
        expected: Option<IndexPin>,
        include_body: bool,
    ) -> Result<Option<McpDeclarationWithLines>> {
        let Some(declaration) = self.mcp_declaration(symbol_id, expected)? else {
            return Ok(None);
        };
        let selected = self.selected(Some(declaration.pin))?;
        let proof = declaration
            .provenance
            .iter()
            .find(|proof| *proof.id == *declaration.declaration.provenance_id)
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: declaration provenance absent")
            })?;
        let checked = self.mcp_document_version(
            &selected,
            &declaration.declaration,
            &declaration.content_hash,
            proof,
        )?;
        let mut source = checked.item(&declaration.declaration.range)?;
        source.stable_lookup_key =
            self.mcp_checked_lookup_key(&selected, &declaration.declaration, &checked)?;
        let body = include_body
            .then(|| {
                checked
                    .lines
                    .declaration_body(declaration.declaration.range.start, source.lines)
            })
            .transpose()?;
        Ok(Some(McpDeclarationWithLines {
            selected: declaration,
            source,
            body,
        }))
    }
}

/// An outgoing call and its optional, independently verified lexical suggestions.
#[derive(Clone)]
pub struct McpOutgoingCall {
    pub call: crate::native_records::Call,
    pub content_hash: String,
    pub callee_text: Option<String>,
    pub callee_text_truncated: bool,
    /// At most eight verified hints, in rank order.
    pub candidates: Vec<McpOutgoingCandidate>,
    /// Distinct eligible matches left unexamined after eight hints passed, or
    /// `None` when the hint budget ran out.
    pub omitted: Option<usize>,
}

#[derive(Clone)]
pub struct McpOutgoingCandidate {
    pub declaration: crate::native_records::Declaration,
    pub coverage: crate::native_records::Coverage,
    pub provenance: crate::native_records::Provenance,
}

pub struct McpOutgoing {
    pub owner: McpDeclaration,
    pub calls: Vec<McpOutgoingCall>,
    pub has_more: bool,
}

#[derive(Clone)]
pub struct McpOutgoingCallWithLines {
    pub selected: McpOutgoingCall,
    pub source: McpItemSource,
    /// Aligned with `selected.candidates`; candidates have no line ranges.
    pub candidate_documents: Vec<McpDocumentVersion>,
}

#[derive(Clone)]
pub struct McpOutgoingWithLines {
    pub owner: McpDeclarationWithLines,
    pub calls: Vec<McpOutgoingCallWithLines>,
    pub has_more: bool,
    /// #1674: the owner's unmeasured source that could hold a call of its own.
    pub unmeasured: super::unmeasured::Unmeasured,
    /// #1855: the calls in closures written in the owner that aren't its own, so not listed.
    pub left_out: usize,
}

fn mcp_callee_text(
    source: &str,
    range: Option<&crate::native_records::Range>,
) -> Result<(Option<String>, bool)> {
    let Some(range) = range else {
        return Ok((None, false));
    };
    let text = source.get(range.start..range.end).ok_or_else(|| {
        SelectedIntegrity("store_unavailable: invalid selected callee range".into())
    })?;
    let end = text
        .char_indices()
        .map(|(at, ch)| at + ch.len_utf8())
        .take_while(|&end| end <= 1024)
        .last()
        .unwrap_or(0);
    Ok((Some(text[..end].to_owned()), end < text.len()))
}

// Only optional candidate work installs this handler on the admitted snapshot.
// Remove it before the connection finishes or can serve another read.
struct OptionalHintProgress<'a> {
    now: &'a dyn Fn() -> std::time::Instant,
    end: std::time::Instant,
}

impl OptionalHintProgress<'_> {
    fn expired(&self) -> bool {
        (self.now)() >= self.end
    }
}

unsafe extern "C" fn optional_hint_progress_callback(arg: *mut std::ffi::c_void) -> libc::c_int {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: the scope below outlives its SQLite progress registration.
        let progress = unsafe { &*(arg as *const OptionalHintProgress<'_>) };
        i32::from(progress.expired())
    }))
    .unwrap_or(1)
}

struct OptionalHintProgressGuard(*mut rusqlite::ffi::sqlite3);
impl Drop for OptionalHintProgressGuard {
    fn drop(&mut self) {
        // SAFETY: the admitted connection remains alive until after this guard.
        unsafe { rusqlite::ffi::sqlite3_progress_handler(self.0, 0, None, std::ptr::null_mut()) };
    }
}

fn optional_hint_interrupt(error: &rusqlite::Error, progress: &OptionalHintProgress<'_>) -> bool {
    progress.expired()
        && matches!(error, rusqlite::Error::SqliteFailure(info, _)
            if info.code == rusqlite::ErrorCode::OperationInterrupted)
}

fn install_optional_hint_progress(
    db: &rusqlite::Connection,
    progress: &OptionalHintProgress<'_>,
) -> OptionalHintProgressGuard {
    // SAFETY: only this thread uses the admitted connection. The guard removes
    // the handler before `progress` or the connection can be dropped.
    let handle = unsafe { db.handle() };
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(
            handle,
            256,
            Some(optional_hint_progress_callback),
            (progress as *const OptionalHintProgress<'_>)
                .cast_mut()
                .cast(),
        );
    }
    OptionalHintProgressGuard(handle)
}

impl EvidenceResponse {
    fn optional_hint_failure(&self, error: anyhow::Error) -> Result<()> {
        if recovery_class(&error) == RecoveryClass::Hard {
            return Err(error);
        }
        self.report_optional_corruption(error);
        Ok(())
    }

    /// Every measured call of `symbol_id`, with all its hints: [`Self::mcp_native_outgoing`]'s.
    fn mcp_outgoing_hinted(
        &self,
        symbol_id: &str,
        expected: Option<IndexPin>,
        now: &dyn Fn() -> std::time::Instant,
        required_deadline: std::time::Instant,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<McpOutgoing>> {
        use crate::native_records::{DocumentKey, Provenance};
        self.note_native_call_read();
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let Some(owner) = self.mcp_declaration(symbol_id, expected)? else {
            return Ok(None);
        };
        let scope = v8_owner_scope_for(&self.db, symbol_id, &selected)?.ok_or_else(|| {
            self.corrupt_evidence("store_unavailable: selected outgoing owner absent")
        })?;
        let source = self
            .store
            .selected_source_row_for(&self.db, &scope.key.path, &selected)?
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: selected outgoing source absent")
            })?;
        if !(source.hash == owner.content_hash) {
            return Err(
                self.corrupt_evidence("store_unavailable: selected outgoing source hash mismatch")
            );
        }
        // #1855: the calls of the closures the declaration contains are its calls too.
        let closures = self.mcp_document_closures(&scope)?;
        let mut owners = BTreeSet::from([symbol_id]);
        owners.extend(closures.within(symbol_id));
        let mut measured = read_native_calls_v8(&self.db, &scope, None)?;
        measured.retain(|call| owners.contains(call.owner_syntax_id.as_str()));
        for call in &measured {
            check()?;
            if !(*call.document == scope.key
                && *call.revision_id == *scope.native_revision_id
                && *call.provenance_id == *scope.proof_id())
            {
                return Err(
                    self.corrupt_evidence("store_unavailable: outgoing call proof mismatch")
                );
            }
        }
        measured.sort_by(|a, b| {
            (&a.document.path, a.range.start, a.range.end, &a.id).cmp(&(
                &b.document.path,
                b.range.start,
                b.range.end,
                &b.id,
            ))
        });
        let mut calls = Vec::new();
        for call in measured {
            check()?;
            let (callee_text, callee_text_truncated) =
                mcp_callee_text(&source.text, call.callee_range.as_ref())?;
            calls.push(McpOutgoingCall {
                call,
                content_hash: owner.content_hash.clone(),
                callee_text,
                callee_text_truncated,
                candidates: vec![],
                omitted: Some(0),
            });
        }
        #[cfg(feature = "test-support")]
        crate::testing::phase_hook("outgoing_hint_start")?;
        let progress = OptionalHintProgress {
            now,
            end: required_deadline,
        };
        #[cfg(feature = "test-support")]
        crate::testing::phase_hook("outgoing_hint")?;
        // SQLite checks inside long optional statements as well as between rows.
        // The read-only selected snapshot already holds its shared lock; no new
        // connection or lock transition is needed for these candidate SELECTs.
        let _progress_guard =
            (!calls.is_empty()).then(|| install_optional_hint_progress(&self.db, &progress));
        let owner_is_test = owner.declaration.role == crate::native_records::DeclarationRole::Test;
        // One admitted snapshot: verify and decode each selected version only once.
        // A failed optional verification is never cached as trusted evidence.
        let mut verified_versions = BTreeMap::<
            String,
            (
                Vec<crate::native_records::Declaration>,
                crate::native_records::Coverage,
                String,
            ),
        >::new();
        for (item_index, item) in calls.iter_mut().enumerate() {
            check()?;
            #[cfg(feature = "test-support")]
            if item_index == 1 {
                crate::testing::phase_hook("outgoing_hint_item_1")?;
            }
            #[cfg(not(feature = "test-support"))]
            let _ = item_index;
            if progress.expired() {
                item.omitted = None;
                continue;
            }
            let Some(lookup) = crate::native_records::verified_callee_lookup(
                &scope.key.language,
                &item.call,
                &source.text,
            ) else {
                continue;
            };
            let mut statement = match self.db.prepare(OUTGOING_HINTS) {
                Ok(statement) => statement,
                Err(error) if optional_hint_interrupt(&error, &progress) => {
                    item.omitted = None;
                    continue;
                }
                Err(error) => {
                    self.optional_hint_failure(error.into())?;
                    item.omitted = None;
                    continue;
                }
            };
            let mut rows = match statement.query(params![
                selected.key,
                scope.key.source_set_id,
                scope.key.language,
                lookup
            ]) {
                Ok(rows) => rows,
                Err(error) if optional_hint_interrupt(&error, &progress) => {
                    item.omitted = None;
                    continue;
                }
                Err(error) => {
                    self.optional_hint_failure(error.into())?;
                    item.omitted = None;
                    continue;
                }
            };
            // Rank the cheap lexical rows first, then verify in rank order only
            // until eight hints pass (#170); later matches are left unexamined.
            let mut ranked = Vec::new();
            let mut timed_out = false;
            loop {
                check()?;
                if progress.expired() {
                    timed_out = true;
                    break;
                }
                let row = match rows.next() {
                    Ok(row) => row,
                    Err(error) if optional_hint_interrupt(&error, &progress) => {
                        timed_out = true;
                        break;
                    }
                    Err(error) => {
                        self.optional_hint_failure(error.into())?;
                        timed_out = true;
                        break;
                    }
                };
                let Some(row) = row else { break };
                #[cfg(feature = "test-support")]
                crate::testing::phase_hook("outgoing_hint_row")?;
                if progress.expired() {
                    timed_out = true;
                    break;
                }
                let decoded = (|| -> Result<_> {
                    let version: String = row.get(0)?;
                    let id = id_codec::decode_sid(&row.get::<_, Vec<u8>>(1)?)?;
                    let key = DocumentKey {
                        source_set_id: row.get(2)?,
                        language: row.get(3)?,
                        path: row.get(4)?,
                    };
                    let (start, end): (i64, i64) = (row.get(5)?, row.get(6)?);
                    let role = crate::native_records::DeclarationRole::from_stored(
                        &row.get::<_, String>(7)?,
                    )
                    .map_err(|error| SelectedIntegrity(error.to_string()))?;
                    Ok((version, id, key, start, end, role))
                })();
                let (version, id, key, start, end, role) = match decoded {
                    Ok(row) => row,
                    Err(error) => {
                        self.optional_hint_failure(error)?;
                        continue;
                    }
                };
                // Test code is ineligible for non-test callers.
                if !owner_is_test && role == crate::native_records::DeclarationRole::Test {
                    continue;
                }
                ranked.push((
                    mcp_hint_proximity(&scope.key.path, &key.path),
                    key.path.clone(),
                    start,
                    end,
                    id,
                    version,
                    key,
                ));
            }
            if timed_out || progress.expired() {
                item.omitted = None;
                continue;
            }
            ranked.sort_by(|a, b| (a.0, &a.1, a.2, a.3, &a.4).cmp(&(b.0, &b.1, b.2, b.3, &b.4)));
            let mut candidates = BTreeMap::<String, McpOutgoingCandidate>::new();
            let mut unexamined = std::collections::BTreeSet::new();
            for (_, _, _, _, id, version, key) in ranked {
                check()?;
                if candidates.len() == 8 {
                    if !candidates.contains_key(&id) {
                        unexamined.insert(id);
                    }
                    continue;
                }
                if progress.expired() {
                    timed_out = true;
                    break;
                }
                let candidate = (|| -> Result<Option<McpOutgoingCandidate>> {
                    optional_hint_check(Some(&|| progress.expired()))?;
                    let candidate_scope = v8_native_scope_for(&self.db, &key, &selected)?
                        .ok_or_else(|| {
                            SelectedIntegrity("optional candidate scope absent".into())
                        })?;
                    if !(candidate_scope.version_id == version) {
                        return Err(SelectedIntegrity(
                            "optional candidate version mismatch".into(),
                        )
                        .into());
                    }
                    if !verified_versions.contains_key(&version) {
                        if progress.expired() {
                            return Ok(None);
                        }
                        #[cfg(feature = "test-support")]
                        crate::testing::phase_hook("outgoing_hint_verify_version")?;
                        if progress.expired() {
                            return Ok(None);
                        }
                        let declarations = read_native_declarations_v8_optional(
                            &self.db,
                            &candidate_scope,
                            None,
                            true,
                            &|| progress.expired(),
                        )?;
                        let coverage = read_native_coverage_v8(&self.db, &candidate_scope)?;
                        // Ineligible candidates are skipped. Corrupt candidates also
                        // schedule recovery after the required answer passes its fence.
                        let declaration = declarations
                            .iter()
                            .find(|row| row.syntax_id == id)
                            .ok_or_else(|| {
                                SelectedIntegrity("optional candidate declaration absent".into())
                            })?;
                        if !(coverage.revision_id == candidate_scope.native_revision_id
                            && coverage.producer_id == candidate_scope.producer_id
                            && coverage.language == key.language
                            && coverage.source_set_id == key.source_set_id
                            && coverage.document_path == key.path)
                        {
                            return Err(SelectedIntegrity(
                                "optional candidate coverage identity mismatch".into(),
                            )
                            .into());
                        }
                        if !coverage.requested
                            || !coverage.selected
                            || !matches!(coverage.state.as_str(), "complete" | "partial")
                        {
                            return Ok(None);
                        }
                        if declaration.name.is_none()
                            || declaration.lookup_key.as_deref() != Some(lookup.as_str())
                            || *declaration.provenance_id != *candidate_scope.proof_id()
                            || *declaration.revision_id != *candidate_scope.native_revision_id
                            || *declaration.document != candidate_scope.key
                            || !mcp_canonical_syntax_id(&id)
                            || coverage.revision_id != candidate_scope.native_revision_id
                            || coverage.producer_id != candidate_scope.producer_id
                            || coverage.language != key.language
                            || coverage.source_set_id != key.source_set_id
                            || coverage.document_path != key.path
                        {
                            return Err(SelectedIntegrity(
                                "optional candidate evidence mismatch".into(),
                            )
                            .into());
                        }
                        let hash: String = self.db.query_row(
                            "SELECT content_hash FROM document_versions d JOIN native_source_sets s ON s.id=?2 WHERE d.id=?1 AND d.language=?3 AND d.path=?4",
                            params![version,key.source_set_id,key.language,key.path],|r|r.get(0))?;
                        if progress.expired() {
                            return Ok(None);
                        }
                        verified_versions.insert(version.clone(), (declarations, coverage, hash));
                    }
                    let (declarations, coverage, hash) = &verified_versions[&version];
                    let declaration = declarations
                        .iter()
                        .find(|row| row.syntax_id == id)
                        .ok_or_else(|| {
                            SelectedIntegrity("optional candidate declaration absent".into())
                        })?;
                    if declaration.name.is_none()
                        || declaration.lookup_key.as_deref() != Some(lookup.as_str())
                        || *declaration.provenance_id != *candidate_scope.proof_id()
                        || *declaration.revision_id != *candidate_scope.native_revision_id
                        || *declaration.document != candidate_scope.key
                        || !mcp_canonical_syntax_id(&id)
                    {
                        return Err(SelectedIntegrity(
                            "optional candidate declaration mismatch".into(),
                        )
                        .into());
                    }
                    if coverage.revision_id != candidate_scope.native_revision_id
                        || coverage.producer_id != candidate_scope.producer_id
                        || coverage.language != key.language
                        || coverage.source_set_id != key.source_set_id
                        || coverage.document_path != key.path
                    {
                        return Err(SelectedIntegrity(
                            "optional candidate coverage mismatch".into(),
                        )
                        .into());
                    }
                    let proof_id = candidate_scope.proof_id();
                    if !(*declaration.provenance_id == *proof_id) {
                        return Err(
                            SelectedIntegrity("optional candidate proof mismatch".into()).into(),
                        );
                    }
                    let provenance = Provenance {
                        id: proof_id,
                        producer_id: candidate_scope.producer_id,
                        document: key,
                        revision_id: candidate_scope.native_revision_id,
                        content_hash: hash.clone(),
                        evidence_kind: "measuredSyntax".into(),
                        basis: None,
                        freshness: "fresh".into(),
                        derived_from: None,
                    };
                    if !(mcp_candidate_proof_matches(declaration, &provenance)) {
                        return Err(
                            SelectedIntegrity("optional candidate proof mismatch".into()).into(),
                        );
                    }
                    Ok(Some(McpOutgoingCandidate {
                        declaration: declaration.clone(),
                        coverage: coverage.clone(),
                        provenance,
                    }))
                })();
                let candidate = match candidate {
                    Ok(Some(candidate)) => candidate,
                    Ok(None) => continue,
                    Err(error) => {
                        if error.downcast_ref::<OptionalHintExpired>().is_some() {
                            timed_out = true;
                            break;
                        }
                        if error
                            .downcast_ref::<rusqlite::Error>()
                            .is_some_and(|sqlite| optional_hint_interrupt(sqlite, &progress))
                        {
                            timed_out = true;
                            break;
                        }
                        self.optional_hint_failure(error)?;
                        continue;
                    }
                };
                if let Err(error) = insert_mcp_candidate(&mut candidates, id, candidate) {
                    self.optional_hint_failure(error)?;
                }
            }
            if timed_out || progress.expired() {
                item.omitted = None;
                continue;
            }
            item.candidates = candidates.into_values().collect();
            item.candidates.sort_by(|a, b| {
                let key = |c: &McpOutgoingCandidate| {
                    let d = &c.declaration;
                    (
                        mcp_hint_proximity(&scope.key.path, &d.document.path),
                        d.document.path.clone(),
                        d.range.start,
                        d.range.end,
                        d.syntax_id.clone(),
                    )
                };
                key(a).cmp(&key(b))
            });
            // Distinct eligible matches left unexamined once eight hints passed.
            item.omitted = Some(unexamined.len());
        }
        check()?;
        ensure!(
            !progress.expired(),
            "deadline_exceeded: native outgoing hints"
        );
        if calls.iter().any(|call| call.omitted.is_none()) {
            return Err(
                self.corrupt_evidence("store_unavailable: incomplete native hint enumeration")
            );
        }
        Ok(Some(McpOutgoing {
            owner,
            calls,
            has_more: false,
        }))
    }
}

impl EvidenceResponse {
    /// Complete outgoing relation, with deterministic finite hint work and source-only scope.
    /// Destination declarations and hints are deliberately not source-filtered.
    /// `required_deadline` is on the clock that `now` reads: the call's own (#1868).
    pub fn mcp_native_outgoing(
        &self,
        symbol_id: &str,
        expected: Option<IndexPin>,
        sources: Option<&BTreeSet<crate::native_records::DocumentKey>>,
        now: &dyn Fn() -> std::time::Instant,
        required_deadline: std::time::Instant,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<McpOutgoingWithLines>> {
        check()?;
        let Some(owner) = self.mcp_declaration(symbol_id, expected)? else {
            return Ok(None);
        };
        let included = sources.is_none_or(|sources| sources.contains(&owner.declaration.document));
        if !included {
            ensure!(
                now() < required_deadline,
                "deadline_exceeded: native outgoing calls"
            );
            // Root closure needs raw line bounds, not decoded callee text or hint work.
            let mut result = self.mcp_outgoing_lines(
                McpOutgoing {
                    owner,
                    calls: Vec::new(),
                    has_more: false,
                },
                check,
            )?;
            // #1856: a file that is not searched leaves no gap in what was, and leaves out all
            // of the declaration's calls, not those of its closures alone (#1855).
            if let Some(result) = result.as_mut() {
                result.unmeasured = Default::default();
                result.left_out = 0;
            }
            check()?;
            return Ok(result);
        }
        let Some(outgoing) =
            self.mcp_outgoing_hinted(symbol_id, expected, now, required_deadline, check)?
        else {
            return Ok(None);
        };
        let result = self.mcp_outgoing_lines(outgoing, check)?;
        check()?;
        Ok(result)
    }

    fn mcp_outgoing_lines(
        &self,
        outgoing: McpOutgoing,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<McpOutgoingWithLines>> {
        let selected = self.selected(Some(outgoing.owner.pin))?;
        let proof = outgoing
            .owner
            .provenance
            .iter()
            .find(|proof| *proof.id == *outgoing.owner.declaration.provenance_id)
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: outgoing owner provenance absent")
            })?;
        let mut source_cache = BTreeMap::new();
        let checked = self.mcp_checked_source(
            &mut source_cache,
            &selected,
            &outgoing.owner.declaration,
            &outgoing.owner.content_hash,
            proof,
        )?;
        let mut owner_source = checked.item(&outgoing.owner.declaration.range)?;
        owner_source.stable_lookup_key =
            self.mcp_checked_lookup_key(&selected, &outgoing.owner.declaration, checked)?;
        check()?;
        let unmeasured = self.mcp_unmeasured_within(
            &selected,
            &outgoing.owner.declaration,
            &outgoing.owner.coverage,
            true,
        )?;
        let left_out = self.mcp_left_out_calls(&selected, &outgoing.owner.declaration)?;
        let calls = outgoing
            .calls
            .into_iter()
            .map(|call| {
                check()?;
                if !(call.call.document == outgoing.owner.declaration.document
                    && call.call.revision_id == outgoing.owner.declaration.revision_id
                    && call.call.provenance_id == outgoing.owner.declaration.provenance_id)
                {
                    return Err(
                        self.corrupt_evidence("store_unavailable: outgoing call proof mismatch")
                    );
                }
                let source = self
                    .mcp_checked_source(
                        &mut source_cache,
                        &selected,
                        &outgoing.owner.declaration,
                        &call.content_hash,
                        proof,
                    )?
                    .item(&call.call.range)?;
                // The optional phase already validated each candidate's selected
                // scope, provenance and source hash inside its shared hint budget.
                let candidate_documents = call
                    .candidates
                    .iter()
                    .map(|candidate| McpDocumentVersion {
                        document: candidate.provenance.document.clone(),
                        revision_id: candidate.provenance.revision_id.clone(),
                        content_hash: candidate.provenance.content_hash.clone(),
                        provenance_id: candidate.provenance.id.clone(),
                    })
                    .collect();
                Ok(McpOutgoingCallWithLines {
                    selected: call,
                    source,
                    candidate_documents,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(McpOutgoingWithLines {
            owner: McpDeclarationWithLines {
                body: None,
                selected: outgoing.owner,
                source: owner_source,
            },
            calls,
            has_more: outgoing.has_more,
            unmeasured,
            left_out,
        }))
    }
}

/// Required syntax-tier reverse hits and their selected document evidence.
#[derive(Clone)]
pub struct McpIncomingCallWithLines {
    pub call: crate::native_records::Call,
    pub caller: crate::native_records::Declaration,
    pub content_hash: String,
    pub source: McpItemSource,
    pub callee_text: String,
    pub coverage: crate::native_records::Coverage,
    pub provenance: crate::native_records::Provenance,
    pub site: super::semantic_display::CalledAs,
}

#[derive(Clone)]
pub struct McpIncomingWithLines {
    pub selected: McpDeclarationWithLines,
    pub targets: CallTargets,
    pub calls: Vec<McpIncomingCallWithLines>,
    pub same_name_declarations: u64,
    /// Per language (java, rust, python, javascript): selected, complete,
    /// partial, failed, unselected. Includes zero-hit scope documents.
    pub scope: [[u64; 5]; 5],
    pub has_more: bool,
    /// #724: name-matched callers left out because their fresh, direct binding targets
    /// another declaration, counted over every ranked caller.
    pub bound_elsewhere_omitted: u64,
    /// #1638: name-matched callers left out because their binding proves that they call
    /// another target (`pointsElsewhere`, #994, #1783), counted over the same callers.
    pub points_elsewhere_omitted: u64,
    /// #1674: the searched scope's documents whose unmeasured source could hold a call
    /// spelled with the selected declaration's name.
    pub unmeasured: super::unmeasured::Unmeasured,
}

/// The whole kept relation, with what its scan already read of the bindings.
pub struct McpNativeIncoming {
    pub relation: McpIncomingWithLines,
    /// #1966: the names of all callers left out, each proven to call another target.
    pub proven_elsewhere: Vec<ProvenElsewhere>,
    /// The lookup keys the callers were searched by.
    names: Vec<String>,
    /// #1822: for [`EvidenceResponse::mcp_native_incoming_semantics`], which takes them.
    bindings: Option<KeptBindings>,
}

/// The file and range of a callee's name whose fresh binding proves another target.
type ProvenElsewhere = (
    std::sync::Arc<crate::native_records::DocumentKey>,
    crate::native_records::Range,
);

/// Each kept caller's selected binding, as the scan read it to keep the caller (#1822), with
/// the producer and the pin it was read with.
struct KeptBindings {
    producer: Option<String>,
    pin: IndexPin,
    calls: Vec<Option<super::CallSemantic>>,
}

fn callee_place(call: &crate::native_records::Call) -> Option<ProvenElsewhere> {
    Some((call.document.clone(), call.callee_range.clone()?))
}

/// What a scan records beside the kept callers, for [`McpNativeIncoming`].
#[derive(Default)]
struct KeptIncoming {
    names: Vec<String>,
    proven_elsewhere: Vec<ProvenElsewhere>,
    bindings: Vec<Option<super::CallSemantic>>,
}

#[cfg(test)]
thread_local! {
    /// Path comparisons and lookups that select documents for derived keys on this thread
    /// (#1671 tests).
    static DERIVED_PATH_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "test-support")]
thread_local! {
    /// Ranked incoming name-match rows fetched from SQLite on this thread (#724 tests).
    static INCOMING_ROWS_FETCHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "test-support")]
thread_local! {
    /// Incoming callers left out by the #1638 external-target fast path on this thread.
    static INCOMING_EXTERNAL_FAST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// #1638, test-support builds only: a caller the fast path leaves out is exactly what the
/// per-call reader would label `pointsElsewhere` and not bound elsewhere, so the two cannot
/// drift. Every test that reaches the default scan checks it.
#[cfg(feature = "test-support")]
fn external_agrees_for_tests(
    bindings: &mut super::semantic_display::SemanticCalls<'_>,
    call: &crate::native_records::Call,
    targets: &CallTargets,
) -> Result<()> {
    use super::semantic_display::{BindingMatch, CalledAs};
    INCOMING_EXTERNAL_FAST.with(|count| count.set(count.get() + 1));
    let bound = bindings.call(call)?;
    ensure!(
        BindingMatch::of(bound.as_ref(), targets.of(CalledAs::Plain))
            == BindingMatch::PointsElsewhere
            && bound.as_ref().is_some_and(|bound| {
                !bound.bound_elsewhere(targets.ids())
                    && matches!(
                        bound.binding.declared_target,
                        Some(crate::semantic_records::Target::External { .. })
                    )
            }),
        "store_unavailable: incoming external fast path disagrees with the call reader"
    );
    Ok(())
}

/// Count one fetched ranked incoming row for tests; nothing in production builds.
fn note_incoming_row_fetched() {
    #[cfg(feature = "test-support")]
    INCOMING_ROWS_FETCHED.with(|rows| rows.set(rows.get() + 1));
}

impl EvidenceResponse {
    /// The ranked incoming rows fetched on this thread since the last call (#724 tests).
    #[cfg(feature = "test-support")]
    pub fn take_incoming_rows_fetched_for_tests() -> usize {
        INCOMING_ROWS_FETCHED.with(|rows| rows.replace(0))
    }

    /// The ranked incoming rows fetched on this thread so far, without resetting the count.
    #[cfg(feature = "test-support")]
    pub fn incoming_rows_fetched_for_tests() -> usize {
        INCOMING_ROWS_FETCHED.with(std::cell::Cell::get)
    }

    /// Callers the #1638 external-target fast path left out on this thread since the last call.
    #[cfg(feature = "test-support")]
    pub fn take_incoming_external_fast_for_tests() -> usize {
        INCOMING_EXTERNAL_FAST.with(|count| count.replace(0))
    }

    /// Count one native call relation read on this response's store, for tests; nothing in
    /// production builds.
    fn note_native_call_read(&self) {
        #[cfg(feature = "test-support")]
        self.store
            .native_call_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Complete incoming facts. Source filtering precedes exclusion and paging; name
    /// ambiguity remains checkout-wide. `sources` contains full native document identities.
    /// A `pointsElsewhere` caller is left out only when its binding proves another target
    /// (#1638, #1783).
    pub fn mcp_native_incoming(
        &self,
        symbol_id: &str,
        expected: Option<IndexPin>,
        producer: Option<&str>,
        sources: Option<&BTreeSet<crate::native_records::DocumentKey>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<McpNativeIncoming>> {
        check()?;
        let mut kept = KeptIncoming::default();
        let pin = self.selected(None)?.pin;
        Ok(self
            .mcp_incoming_scan(symbol_id, expected, producer, sources, &mut kept, check)?
            .map(|relation| McpNativeIncoming {
                relation,
                proven_elsewhere: kept.proven_elsewhere,
                names: kept.names,
                bindings: Some(KeptBindings {
                    producer: producer.map(str::to_owned),
                    pin,
                    calls: kept.bindings,
                }),
            }))
    }

    /// How many files of the searched languages a callers' search covers, by language and
    /// coverage state, after checking what the revision says of each of them.
    ///
    /// #2065: this reads every file, whatever the number of callers, so it runs two statements
    /// and not several for each file. The files' own evidence is read where a caller is found.
    fn mcp_incoming_scope(
        &self,
        selected: &ReadRevision,
        selected_key: &crate::native_records::DocumentKey,
        sources: Option<&BTreeSet<crate::native_records::DocumentKey>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<[[u64; 5]; 5]> {
        use crate::native_records::DocumentKey;
        let languages = crate::semantic_records::language_group(&selected_key.language);
        let other_language = languages
            .iter()
            .find(|&&language| language != selected_key.language);
        let searched = params![selected.key, selected_key.language, other_language];
        let mut counts = [[0_u64; 5]; 5];
        let mut statement = self.db.prepare_cached(INCOMING_FILES)?;
        let mut rows = statement.query(searched)?;
        while let Some(row) = rows.next()? {
            check()?;
            let key = DocumentKey {
                source_set_id: selected_key.source_set_id.clone(),
                language: row.get(0)?,
                path: row.get(1)?,
            };
            if row.get::<_, Option<String>>(2)?.as_ref() != Some(&key.source_set_id)
                || !row.get::<_, bool>(3)?
            {
                return Err(self.corrupt_evidence("store_unavailable: incoming scope absent"));
            }
            let (requested, chosen): (bool, bool) = (row.get(4)?, row.get(5)?);
            let state: String = row.get(6)?;
            let diagnostic = row.get::<_, Option<String>>(7)?.is_some();
            // The place of the state among the counts, unless the row contradicts itself.
            let place = match (state.as_str(), requested, chosen, diagnostic) {
                ("notRequested", false, false, false) => 4,
                ("omitted" | "unsupported", true, false, true) => 4,
                ("failed", true, true, true) => 3,
                ("partial", true, true, true) => 2,
                ("complete", true, true, false) => 1,
                _ => {
                    return Err(self.corrupt_evidence(
                        "store_unavailable: inconsistent incoming coverage tuple",
                    ));
                }
            };
            let Some(language) = crate::semantic_records::language_order(&key.language) else {
                return Err(self.corrupt_evidence("store_unavailable: invalid selected language"));
            };
            if sources.is_none_or(|sources| sources.contains(&key)) {
                counts[language][0] += u64::from(chosen);
                counts[language][place] += 1;
            }
        }
        // The roles of a file's coverage come in a row, and count from zero for each kind.
        let mut statement = self.db.prepare_cached(INCOMING_FILE_ROLES)?;
        let mut rows = statement.query(searched)?;
        let mut last = None;
        let mut expected = 0;
        while let Some(row) = rows.next()? {
            check()?;
            let place = (row.get::<_, i64>(0)?, row.get::<_, String>(1)?);
            if !matches!(place.1.as_str(), "supported" | "observed") {
                return Err(SelectedIntegrity("invalid native coverage role kind".into()).into());
            }
            row.get::<_, String>(2)?;
            if last.as_ref() != Some(&place) {
                last = Some(place);
                expected = 0;
            }
            contiguous(row.get(3)?, expected, "coverage role")?;
            expected += 1;
        }
        Ok(counts)
    }

    /// The selected bindings of `producer`, or of the default one, decide which callers are
    /// left out.
    fn mcp_incoming_scan(
        &self,
        symbol_id: &str,
        expected: Option<IndexPin>,
        producer: Option<&str>,
        sources: Option<&BTreeSet<crate::native_records::DocumentKey>>,
        kept: &mut KeptIncoming,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Option<McpIncomingWithLines>> {
        use super::semantic_display::CalledAs;
        use crate::native_records::{DeclarationRole, DocumentKey, Provenance};
        self.note_native_call_read();
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let Some(owner) = self.mcp_declaration_selected(symbol_id, &selected)? else {
            return Ok(None);
        };
        let selected_key = &owner.declaration.document;
        // #2005: JavaScript and TypeScript are searched as one language.
        let languages = crate::semantic_records::language_group(&selected_key.language);
        let searched = |key: &DocumentKey| {
            key.source_set_id == selected_key.source_set_id
                && languages.contains(&key.language.as_str())
        };
        // The other of the two, for the statements below; null matches nothing.
        let other_language = languages
            .iter()
            .find(|&&language| language != selected_key.language);
        let source_paths = sources
            .map(|sources| {
                sources
                    .iter()
                    .filter(|key| searched(key))
                    .map(|key| &key.path)
                    .collect::<Vec<_>>()
            })
            .map(|paths| serde_json::to_string(&paths))
            .transpose()?;
        let scope_counts = self.mcp_incoming_scope(&selected, selected_key, sources, check)?;
        let proof = owner
            .provenance
            .iter()
            .find(|p| *p.id == *owner.declaration.provenance_id)
            .ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: incoming selected provenance absent")
            })?;
        let mut source_cache = BTreeMap::new();
        let selected_source = self.mcp_checked_source(
            &mut source_cache,
            &selected,
            &owner.declaration,
            &owner.content_hash,
            proof,
        )?;
        let mut owner_lines = selected_source.item(&owner.declaration.range)?;
        owner_lines.stable_lookup_key =
            self.mcp_checked_lookup_key(&selected, &owner.declaration, selected_source)?;
        let targets = self.call_targets(
            &owner.declaration,
            &selected_source.lines.bytes,
            &selected,
            check,
        )?;
        kept.names.clone_from(&targets.names);
        let mut calls = Vec::new();
        let mut same_name_declarations = 0;
        let mut bound_elsewhere_omitted = 0_u64;
        let mut points_elsewhere_omitted = 0_u64;
        // #1674: every searched document whose unmeasured source could hold a call spelled
        // with the selected name, in path order, whatever the page emits. The reads are
        // grouped and charged to the call's deadline.
        let mut unmeasured = super::unmeasured::Unmeasured {
            textual: Some(Default::default()),
            ..Default::default()
        };
        if !targets.names.is_empty() {
            let keep = |key: &DocumentKey| {
                searched(key) && sources.is_none_or(|sources| sources.contains(key))
            };
            let rust = selected_key.language == "rust";
            // #1795: each gap document's cause, and the documents searched, for `textual`.
            unmeasured.textual = Some(super::unmeasured::Textual {
                searched: self.mcp_searched_documents(&selected, &keep, check)?,
                rust,
                rust_calls: rust
                    && matches!(owner.declaration.kind.as_str(), "function" | "method"),
                ..Default::default()
            });
            // #2154: calls that no name finds, such as `(target)()`.
            let calls = rust
                .then(|| self.mcp_calls_without_a_name(&selected, &keep, &targets.names, check))
                .transpose()?;
            if let (Some(textual), Some(calls)) = (&mut unmeasured.textual, &calls) {
                textual.unaccounted |= calls.unfinished;
            }
            self.mcp_scope_each(&selected, &keep, true, calls, check, &mut |_, document| {
                self.mcp_classify_unmeasured(document, &targets.names, &mut unmeasured)
            })?;
        }
        // The same binding reader the emitted callers' annotations use (#466), built only
        // after the selected declaration is found, so `not_found` keeps its precedence.
        // Without a producer selected for the searched language no caller can be bound
        // elsewhere, so the semantic reader and the open-ended scan are skipped.
        let mut bindings = Some(super::semantic_display::SemanticCalls::new(
            &self.db, &selected, producer,
        )?)
        .filter(|reader| {
            languages
                .iter()
                .any(|language| reader.selection.producer(language).is_some())
        });
        if let Some(lookup) = targets.names.first() {
            // A second name is a value of its own, null when there is none, as `?8` below.
            let class = targets.names.get(1);
            // Count declarations across every eligible selected version, not calls.
            let count: i64 = self.db.prepare_cached(SAME_NAME_DECLARATIONS)?.query_row(
                params![
                    selected.key,
                    selected_key.language,
                    other_language,
                    lookup,
                    class
                ],
                |r| r.get(0),
            )?;
            same_name_declarations = u64::try_from(count)?;
            // A selected indexed call with a denormalized key that disagrees
            // with its selected version is corrupt, not a negative name match.
            let mismatched: bool = self.db.prepare_cached(MISMATCHED_CALL)?.query_row(
                params![
                    selected.key,
                    selected_key.language,
                    other_language,
                    lookup,
                    class,
                    source_paths
                ],
                |r| r.get(0),
            )?;
            if !(!mismatched) {
                return Err(self
                    .corrupt_evidence("store_unavailable: incoming indexed call scope mismatch"));
            }
            // This uses the exact three-key native-call index. The manifest
            // selects one immutable version; no historical call is a fallback.
            let directory = selected_key
                .path
                .rsplit_once('/')
                .map_or("", |(dir, _)| dir);
            // SQLite orders the indexed matches. A directory match must not include
            // descendants.
            let mut ranked = self.db.prepare(RANKED_INCOMING_CALLS)?;
            let mut rows = ranked.query(params![
                selected.key,
                selected_key.source_set_id,
                selected_key.language,
                lookup,
                selected_key.path,
                directory,
                source_paths,
                other_language,
                class,
            ])?;
            let mut own_names = crate::own_names::OwnNames::new(own_declarations::Captured {
                db: &self.db,
                selected: &selected,
            });
            let mut loaded = BTreeMap::new();
            // #724 review: rows are fetched one at a time, after the deadline check. SQLite's
            // own ranking work before the first row is not interrupted by this check.
            loop {
                check()?;
                let Some(row) = rows.next()? else {
                    break;
                };
                note_incoming_row_fetched();
                let (version, id_blob, caller_blob, path, stored_role) = (
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                );
                let key = DocumentKey {
                    source_set_id: selected_key.source_set_id.clone(),
                    language: row.get(6)?,
                    path,
                };
                let id = id_codec::decode_occ(&id_blob)?;
                let caller_id = id_codec::decode_sid(&caller_blob)?;
                if sources.is_some_and(|sources| !sources.contains(&key)) {
                    continue;
                }
                let role = DeclarationRole::from_stored(&stored_role)
                    .map_err(|error| SelectedIntegrity(error.to_string()))?;
                if !loaded.contains_key(&version) {
                    let scope = v8_native_scope_for(&self.db, &key, &selected)?
                        .filter(|scope| scope.version_id == version)
                        .ok_or_else(|| {
                            self.corrupt_evidence("store_unavailable: incoming call scope absent")
                        })?;
                    let coverage = read_native_coverage_v8(&self.db, &scope)?;
                    if !matches!(coverage.state.as_str(), "complete" | "partial") {
                        return Err(self
                            .corrupt_evidence("store_unavailable: incoming call scope mismatch"));
                    }
                    let measured = read_native_calls_v8(&self.db, &scope, None)?
                        .into_iter()
                        .map(|c| (c.id.clone(), c))
                        .collect::<BTreeMap<_, _>>();
                    let hash: String = self.db.prepare_cached(
                        "SELECT content_hash FROM document_versions d JOIN native_source_sets s ON s.id=?2 WHERE d.id=?1 AND d.language=?3 AND d.path=?4",
                    )?.query_row(
                        params![version, scope.key.source_set_id, scope.key.language, scope.key.path], |r| r.get(0)
                    )?;
                    loaded.insert(
                        version.clone(),
                        (
                            BTreeMap::new(),
                            measured,
                            hash,
                            scope.proof_id(),
                            scope,
                            coverage,
                        ),
                    );
                }
                let (callers, measured, hash, proof_id, scope, coverage) = loaded
                    .get_mut(&version)
                    .expect("the call's version was loaded above");
                // #2065: only the callers of a file are read, not all its declarations.
                if !callers.contains_key(&caller_id) {
                    let caller = read_native_declaration_v8(&self.db, scope, &caller_id)?
                        .ok_or_else(|| {
                            self.corrupt_evidence("store_unavailable: incoming caller absent")
                        })?;
                    callers.insert(caller_id.clone(), caller);
                }
                let caller = &callers[&caller_id];
                let call = measured.get(&id).ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: incoming call absent")
                })?;
                if !(caller.role == role
                    && *caller.document == scope.key
                    && *caller.revision_id == *scope.native_revision_id
                    && *caller.provenance_id == **proof_id
                    && call.owner_syntax_id == caller.syntax_id
                    && *call.document == scope.key
                    && *call.revision_id == *scope.native_revision_id
                    && *call.provenance_id == **proof_id)
                {
                    return Err(self.corrupt_evidence(
                        "store_unavailable: incoming call or caller proof mismatch",
                    ));
                }
                let proof = || Provenance {
                    id: proof_id.clone(),
                    producer_id: scope.producer_id.clone(),
                    document: scope.key.clone(),
                    revision_id: scope.native_revision_id.clone(),
                    content_hash: hash.clone(),
                    evidence_kind: "measuredSyntax".into(),
                    basis: None,
                    freshness: "fresh".into(),
                    derived_from: None,
                };
                // #2006: whether a call that may be of the selected constructor is a `new` call.
                let mut site = CalledAs::Plain;
                let mut new_property = false;
                let mut called = lookup.clone();
                if targets.constructor {
                    let source = self.mcp_checked_source(
                        &mut source_cache,
                        &selected,
                        caller,
                        hash,
                        &proof(),
                    )?;
                    let (named, new) = new_call(call, &source.lines.bytes).ok_or_else(|| {
                        self.corrupt_evidence("store_unavailable: incoming callee outside source")
                    })?;
                    new_property = named == *lookup && new != NewCall::No;
                    called.clone_from(&named);
                    match new {
                        NewCall::No if named != *lookup => continue,
                        NewCall::Unclear => site = CalledAs::MaybeNew,
                        NewCall::No | NewCall::Yes => {}
                    }
                }
                // #1638: most left-out callers name an external target; a keyed read of the
                // call's binding rows proves that without the whole per-call reader. Such a
                // caller points elsewhere and is never proven bound elsewhere (no internal
                // target), so it counts only in `points_elsewhere_omitted`.
                // #1982: unless its name may mean a declaration of the checkout.
                if !new_property
                    && let Some(bindings) = bindings.as_mut()
                    && let Some((true, name)) = bindings.certainly_external(call)?
                    && !own_names.may_be_own(&name, &called, check)?
                {
                    #[cfg(feature = "test-support")]
                    external_agrees_for_tests(bindings, call, &targets)?;
                    points_elsewhere_omitted += 1;
                    kept.proven_elsewhere.extend(callee_place(call));
                    continue;
                }
                let mut kept_binding = None;
                if let Some(bindings) = bindings.as_mut()
                    && let Some(bound) = bindings.call(call)?
                {
                    if new_property && self.names_a_property(&bound, &selected)? {
                        site = CalledAs::Property;
                    } else if bound.bound_elsewhere(targets.ids()) {
                        bound_elsewhere_omitted += 1;
                        kept.proven_elsewhere.extend(callee_place(call));
                        continue;
                    }
                    let bound =
                        own_declarations::as_caller(bound, site, &called, &mut own_names, check)?;
                    // #1638: the binding proves another target. The projection labels a
                    // listed caller with this same test (#994).
                    if bound.proves_target()
                        && super::semantic_display::BindingMatch::of(Some(&bound), targets.of(site))
                            == super::semantic_display::BindingMatch::PointsElsewhere
                    {
                        points_elsewhere_omitted += 1;
                        kept.proven_elsewhere.extend(callee_place(call));
                        continue;
                    }
                    kept_binding = Some(bound);
                }
                let provenance = proof();
                let checked = self.mcp_checked_source(
                    &mut source_cache,
                    &selected,
                    caller,
                    hash,
                    &provenance,
                )?;
                let bytes = &checked.lines.bytes;
                let text = std::str::from_utf8(bytes)
                    .map_err(|_| anyhow::anyhow!("store_unavailable: incoming source encoding"))?;
                let range = call.callee_range.as_ref().ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: incoming callee range absent")
                })?;
                let callee_text = text
                    .get(range.start..range.end)
                    .ok_or_else(|| {
                        self.corrupt_evidence("store_unavailable: incoming callee outside source")
                    })?
                    .to_owned();
                kept.bindings.push(kept_binding);
                calls.push(McpIncomingCallWithLines {
                    call: call.clone(),
                    caller: caller.clone(),
                    content_hash: hash.clone(),
                    source: checked.item(&call.range)?,
                    callee_text,
                    coverage: coverage.clone(),
                    provenance,
                    site,
                });
            }
        }
        Ok(Some(McpIncomingWithLines {
            selected: McpDeclarationWithLines {
                body: None,
                selected: owner,
                source: owner_lines,
            },
            targets,
            calls,
            same_name_declarations,
            scope: scope_counts,
            has_more: false,
            bound_elsewhere_omitted,
            points_elsewhere_omitted,
            unmeasured,
        }))
    }
}

/// The declarations of a revision with the name a call is spelled with. #2065: `CROSS JOIN`
/// makes SQLite start at the name; it would walk the files of the revision for every call.
const OUTGOING_HINTS: &str = "SELECT v.id,d.syntax_id,s.id,m.language,m.path,
        d.start_byte,d.end_byte,d.role
    FROM native_version_declarations d CROSS JOIN revision_documents m
      ON m.vid=d.vid AND m.revision_id=?1
    CROSS JOIN document_versions v ON v.vid=d.vid
    JOIN native_source_sets s ON s.id=?2
    WHERE m.language=?3 AND d.lookup_key=?4";

/// Every file of the languages `?2` and `?3` (null for none) in a revision, with what a callers'
/// search checks and counts. The order is that of the primary key, so SQLite does not sort.
const INCOMING_FILES: &str = "SELECT m.language,m.path,r.source_set_id,d.vid IS NOT NULL,
        m.coverage_requested,m.coverage_selected,m.coverage_state,m.coverage_diagnostic
    FROM revision_documents m LEFT JOIN native_revisions r ON r.id=m.revision_id
    LEFT JOIN document_versions d ON d.vid=m.vid AND d.language=m.language AND d.path=m.path
    WHERE m.revision_id=?1 AND m.language IN (?2,?3) ORDER BY m.language,m.path";

/// The coverage roles of the files that [`INCOMING_FILES`] reads, file by file.
const INCOMING_FILE_ROLES: &str = "SELECT c.vid,c.role_kind,c.role,c.ordinal
    FROM revision_documents m CROSS JOIN native_version_coverage_roles c ON c.vid=m.vid
    WHERE m.revision_id=?1 AND m.language IN (?2,?3)
    ORDER BY m.language,m.path,c.role_kind,c.ordinal";

/// How many declarations of the searched files have one of the names `?4` and `?5`. It starts at
/// the names, not at the files.
const SAME_NAME_DECLARATIONS: &str = "SELECT count(*)
    FROM native_version_declarations n CROSS JOIN revision_documents m
      ON m.vid=n.vid AND m.revision_id=?1
    WHERE n.lookup_key IN (?4,?5) AND n.name IS NOT NULL AND m.language IN (?2,?3)
      AND m.coverage_state IN ('complete','partial')";

/// Whether a call by the name `?4` or `?5` in a document of the revision `?1` has another language
/// than the document, which is `?2` or `?3`, at one of the paths `?6`, or anywhere if that is null.
/// The index begins with the language, so each one that is stored is looked up, known or not:
/// without it SQLite reads the calls of every document (#2160). If only `?2` is searched, its own
/// calls can't be wrong, so they aren't read.
pub(crate) const MISMATCHED_CALL: &str = "
    WITH RECURSIVE stored(language) AS (
        SELECT min(language) FROM native_version_calls
        UNION ALL
        SELECT (SELECT min(c.language) FROM native_version_calls c WHERE c.language>s.language)
        FROM stored s WHERE s.language IS NOT NULL)
    SELECT EXISTS(SELECT 1 FROM stored l
        CROSS JOIN native_version_calls c
          ON c.language=l.language AND c.callee_lookup_key IN (?4,?5)
        CROSS JOIN revision_documents m ON m.vid=c.vid AND m.revision_id=?1
        WHERE (?3 IS NOT NULL OR l.language<>?2)
          AND c.language<>m.language AND m.language IN (?2,?3)
          AND (?6 IS NULL OR m.path IN (SELECT value FROM json_each(?6))))";

/// The selected same-name candidate relation of incoming calls, ranked.
/// `?7` is a JSON array of caller document paths to keep, or null for all of them. `?3` and `?8`
/// are the languages searched as one (#2005), and `?4` and `?9` the names (#2006), each second one
/// null when there is only one. They are plain values: with a subquery for them SQLite starts
/// from the documents, not from the name.
pub(crate) const RANKED_INCOMING_CALLS: &str = "
    SELECT v.id,c.id,c.owner_syntax_id,m.path,d.role,c.ordinal,c.language
    FROM native_version_calls c
    JOIN revision_documents m ON m.vid=c.vid AND m.revision_id=?1
    JOIN document_versions v ON v.vid=c.vid
    JOIN native_source_sets s ON s.id=?2
    JOIN native_version_declarations d ON d.vid=c.vid AND d.syntax_id=c.owner_syntax_id
    WHERE c.language IN (?3,?8) AND c.callee_lookup_key IN (?4,?9)
      AND m.language=c.language
      AND (?7 IS NULL OR m.path IN (SELECT value FROM json_each(?7)))
      AND m.coverage_selected=1 AND m.coverage_state IN ('complete','partial')
    ORDER BY CASE d.role WHEN 'production' THEN 1 WHEN 'test' THEN 2 ELSE 0 END,
      CASE WHEN m.path=?5 THEN 0
        WHEN (?6='' AND instr(m.path,'/')=0)
          OR (?6<>'' AND substr(m.path,1,length(?6)+1)=?6||'/'
              AND instr(substr(m.path,length(?6)+2),'/')=0)
        THEN 1 ELSE 2 END,
      m.path COLLATE BINARY, c.start_byte, c.end_byte, c.id COLLATE BINARY";

/// Hint rank by location relative to the calling document: the same document,
/// then the same directory, then elsewhere (#167).
fn mcp_hint_proximity(owner: &str, candidate: &str) -> u8 {
    fn dir(path: &str) -> &str {
        path.rsplit_once('/').map_or("", |(dir, _)| dir)
    }
    if owner == candidate {
        0
    } else if dir(owner) == dir(candidate) {
        1
    } else {
        2
    }
}

fn mcp_candidate_proof_matches(
    declaration: &crate::native_records::Declaration,
    provenance: &crate::native_records::Provenance,
) -> bool {
    *declaration.document == provenance.document
        && *declaration.revision_id == *provenance.revision_id
        && *declaration.provenance_id == *provenance.id
}

fn insert_mcp_candidate(
    candidates: &mut BTreeMap<String, McpOutgoingCandidate>,
    id: String,
    candidate: McpOutgoingCandidate,
) -> Result<()> {
    match candidates.entry(id) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(candidate);
        }
        std::collections::btree_map::Entry::Occupied(entry) => {
            if !(entry.get().declaration == candidate.declaration
                && entry.get().coverage == candidate.coverage
                && entry.get().provenance == candidate.provenance)
            {
                return Err(SelectedIntegrity(
                    "store_unavailable: conflicting duplicate native hint".into(),
                )
                .into());
            }
        }
    }
    Ok(())
}

fn mcp_canonical_syntax_id(id: &str) -> bool {
    id_codec::encode_sid(id).is_some()
}

#[cfg(test)]
mod outgoing_tests {
    use super::*;
    #[test]
    fn duplicate_verified_hint_dedupes_but_conflicting_record_fails() {
        use crate::native_records::{Coverage, Declaration, DocumentKey, Provenance};
        use serde_json::json;
        let document = DocumentKey {
            source_set_id: "source-set:v1:test".into(),
            language: "javascript".into(),
            path: "a.js".into(),
        };
        let declaration: Declaration = serde_json::from_value(json!({
            "syntaxId":format!("sid:v1:{}","a".repeat(32)),"document":document,
            "revisionId":"revision:v2:test","kind":"function","role":"production","name":"Target",
            "lookupKey":"Target","ancestors":[],
            "key":{"kind":"function","name":"Target","signature":null,"ordinal":0},
            "range":{"start":0,"end":20},"nameRange":null,
            "header":{"kind":"function","name":"Target","modifiers":[],
                "typeParameters":[],"parameters":[],"resultType":null,"bases":[]},
            "provenanceId":"native-proof:v1:test"
        }))
        .unwrap();
        let candidate = McpOutgoingCandidate {
            declaration: declaration.clone(),
            coverage: Coverage {
                producer_id: "native:v1".into(),
                language: "javascript".into(),
                source_set_id: document.source_set_id.clone(),
                document_path: document.path.clone(),
                revision_id: "revision:v2:test".into(),
                requested: true,
                selected: true,
                state: "complete".into(),
                supported_roles: vec!["definition".into()],
                observed_roles: vec!["definition".into()],
                diagnostic: None,
            },
            provenance: Provenance {
                id: "native-proof:v1:test".into(),
                producer_id: "native:v1".into(),
                document,
                revision_id: "revision:v2:test".into(),
                content_hash: "a".repeat(64),
                evidence_kind: "measuredSyntax".into(),
                basis: None,
                freshness: "fresh".into(),
                derived_from: None,
            },
        };
        assert!(mcp_candidate_proof_matches(
            &candidate.declaration,
            &candidate.provenance
        ));
        let mut wrong_proof = candidate.provenance.clone();
        wrong_proof.id.push_str(":other");
        assert!(!mcp_candidate_proof_matches(
            &candidate.declaration,
            &wrong_proof
        ));
        let mut found = BTreeMap::new();
        insert_mcp_candidate(&mut found, declaration.syntax_id.clone(), candidate.clone()).unwrap();
        insert_mcp_candidate(&mut found, declaration.syntax_id.clone(), candidate.clone()).unwrap();
        assert_eq!(found.len(), 1);
        let mut conflict = candidate;
        conflict.provenance.content_hash = "b".repeat(64);
        assert!(
            insert_mcp_candidate(&mut found, declaration.syntax_id, conflict)
                .unwrap_err()
                .to_string()
                .contains("conflicting duplicate native hint")
        );
    }

    #[test]
    fn expired_optional_sqlite_work_interrupts_and_restores_selected_connection() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let ticks = std::cell::Cell::new(0);
        let start = std::time::Instant::now();
        let clock = || {
            let tick = ticks.get();
            ticks.set(tick + 1);
            if tick < 2 {
                start
            } else {
                start + std::time::Duration::from_secs(61)
            }
        };
        let progress = OptionalHintProgress {
            now: &clock,
            end: start + std::time::Duration::from_secs(60),
        };
        let guard = install_optional_hint_progress(&db, &progress);
        let error = db
            .query_row(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100000) SELECT sum(x) FROM n",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_err();
        assert!(optional_hint_interrupt(&error, &progress), "{error}");
        drop(guard);
        assert_eq!(
            db.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn unicode_callee_clips_on_utf8_scalar_boundary() {
        let text = format!("{}éz", "a".repeat(1023));
        let range = crate::native_records::Range {
            start: 0,
            end: text.len(),
        };
        let (shown, clipped) = mcp_callee_text(&text, Some(&range)).unwrap();
        assert_eq!(shown.unwrap().len(), 1023);
        assert!(clipped);
        let range = crate::native_records::Range {
            start: 1023,
            end: 1025,
        };
        assert_eq!(
            mcp_callee_text(&text, Some(&range)).unwrap(),
            (Some("é".into()), false)
        );
        assert_eq!(mcp_callee_text(&text, None).unwrap(), (None, false));
        assert!(
            mcp_callee_text(
                &text,
                Some(&crate::native_records::Range {
                    start: 1024,
                    end: 1025
                })
            )
            .is_err()
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
pub(crate) mod producer_reference_tests {
    use super::*;
    use crate::semantic_batch::{BatchLimits, testing};
    use protobuf::Message;
    use std::{fs, sync::atomic::AtomicBool};

    const PATH: &str = "src/lib.rs";
    const ENDPOINT: &str = "src/endpoint.rs";

    /// One captured rust-analyzer fixture: its `src/lib.rs`, manifest and document units,
    /// and the names of its caller and target declarations.
    struct Capture {
        text: &'static str,
        manifest: &'static str,
        documents: &'static [u8],
        caller: &'static str,
        target: &'static str,
    }

    const REFERENCE_GAP: Capture = Capture {
        text: include_str!(
            "../../tests/fixtures/scip-rust-analyzer-reference-gap/workspace/src/lib.rs"
        ),
        manifest: include_str!(
            "../../tests/fixtures/scip-rust-analyzer-reference-gap/workspace/Cargo.toml"
        ),
        documents: include_bytes!(
            "../../tests/fixtures/scip-rust-analyzer-reference-gap/documents.scip"
        ),
        caller: "caller",
        target: "target",
    };

    /// #1793: uses of `Present` in Rust gaps that rust-analyzer never emits, beside one
    /// it does (see the fixture's README).
    pub(crate) const UNEMITTED_TEXT: &str = include_str!(
        "../../tests/fixtures/scip-rust-analyzer-unemitted-references/workspace/src/lib.rs"
    );
    const UNEMITTED: Capture = Capture {
        text: UNEMITTED_TEXT,
        manifest: include_str!(
            "../../tests/fixtures/scip-rust-analyzer-unemitted-references/workspace/Cargo.toml"
        ),
        documents: include_bytes!(
            "../../tests/fixtures/scip-rust-analyzer-unemitted-references/documents.scip"
        ),
        caller: "qualified",
        target: "Present",
    };

    pub(crate) struct ReferenceFixture {
        _state: tempfile::TempDir,
        _root: tempfile::TempDir,
        pub store: Store,
        pub pin: IndexPin,
        pub native_pin: IndexPin,
        pub caller: Declaration,
        pub target: Declaration,
        pub module: Declaration,
    }

    impl ReferenceFixture {
        pub(crate) fn new() -> Self {
            Self::publish(&REFERENCE_GAP, false, "", |_| {}, |_| {})
        }

        /// #1793: the fixture whose Rust gaps hold uses of `Present` that the producer never
        /// emits. `caller` is `qualified`, whose use it does emit.
        pub(crate) fn unemitted() -> Self {
            Self::publish(&UNEMITTED, false, "", |_| {}, |_| {})
        }

        /// A synthetic two-document variant of the fixture. Move only the target's SCIP
        /// definition; leave the source's measured call without a cross-document binding.
        pub(crate) fn split() -> Self {
            Self::publish(&REFERENCE_GAP, true, "", |_| {}, |_| {})
        }

        /// The fixture with `filler` appended to the source document after the captured
        /// text, which the capture's ranges never reach (#1743).
        pub(crate) fn with_source_suffix(filler: &str) -> Self {
            Self::publish(&REFERENCE_GAP, false, filler, |_| {}, |_| {})
        }

        /// The split fixture with `filler` appended to the source document (#1788).
        pub(crate) fn split_with_source_suffix(filler: &str) -> Self {
            Self::publish(&REFERENCE_GAP, true, filler, |_| {}, |_| {})
        }

        /// The split fixture whose source declares the endpoint as its module. `between` gets
        /// the checkout between the publication of the index and that of the evidence (#2154).
        /// `before` runs before the files are captured, and `between` before the evidence.
        pub(crate) fn split_with_module(
            before: impl FnOnce(&std::path::Path),
            between: impl FnOnce(&std::path::Path),
        ) -> Self {
            Self::publish(&REFERENCE_GAP, true, "mod endpoint;\n", before, between)
        }

        /// The source document's text as written.
        pub(crate) fn source_text(&self) -> String {
            fs::read_to_string(self._root.path().join(PATH)).unwrap()
        }

        fn publish(
            fixture: &Capture,
            split: bool,
            filler: &str,
            before: impl FnOnce(&std::path::Path),
            between: impl FnOnce(&std::path::Path),
        ) -> Self {
            let state = tempfile::tempdir().unwrap();
            let root = tempfile::tempdir().unwrap();
            let physical = root.path().canonicalize().unwrap();
            fs::create_dir(physical.join("src")).unwrap();
            if split {
                fs::write(
                    physical.join(PATH),
                    format!(
                        "{}use std::fmt;\nuse missing::Something;\n{filler}",
                        fixture.text
                    ),
                )
                .unwrap();
                fs::write(
                    physical.join(ENDPOINT),
                    "pub fn target() {}\npub fn alternate() {}\npub fn expr() {}\npub fn absent() {}\n",
                )
                .unwrap();
                fs::write(physical.join("extra.js"), "function unrelated() {}\n").unwrap();
            } else {
                fs::write(physical.join(PATH), format!("{}{filler}", fixture.text)).unwrap();
            }
            fs::write(physical.join("Cargo.toml"), fixture.manifest).unwrap();
            before(&physical);
            let store = Store::open_for_tests(state.path(), &physical).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let (graph, native, capture) = crate::indexer::index_workspace_bundle(
                &crate::model::IndexOptions::new(physical.clone()),
                store.root_id(),
                &cancel,
                |_| {},
            )
            .unwrap();
            let writer = store.writer().unwrap();
            let native_pin = store
                .publish_native(
                    &graph,
                    &capture,
                    &native,
                    &writer,
                    store.index_baseline().unwrap(),
                    &cancel,
                )
                .unwrap();
            between(&physical);
            let producer = crate::scip_admission::pinned_producer_by_id("rust-analyzer").unwrap();
            let mut artifact = scip::types::Index {
                metadata: Some(scip::types::Metadata {
                    tool_info: Some(scip::types::ToolInfo {
                        name: producer.name,
                        version: producer.version,
                        ..Default::default()
                    })
                    .into(),
                    project_root: format!("file://{}", physical.display()),
                    text_document_encoding: protobuf::EnumOrUnknown::from_i32(1),
                    ..Default::default()
                })
                .into(),
                ..Default::default()
            }
            .write_to_bytes()
            .unwrap();
            artifact.extend_from_slice(fixture.documents);
            if split {
                let mut index = scip::types::Index::parse_from_bytes(&artifact).unwrap();
                let source = &mut index.documents[0];
                let definition = source.occurrences.remove(
                    source
                        .occurrences
                        .iter()
                        .position(|row| {
                            row.range == [1, 7, 13] && row.symbol.ends_with(" target().")
                        })
                        .unwrap(),
                );
                source
                    .occurrences
                    .retain(|row| !(row.range == [4, 4, 10] && row.symbol == definition.symbol));
                let symbols = std::mem::take(&mut source.symbols);
                let (moved, retained) = symbols
                    .into_iter()
                    .partition(|row| row.symbol == definition.symbol);
                source.symbols = retained;
                let endpoint = scip::types::Document {
                    relative_path: ENDPOINT.into(),
                    language: source.language.clone(),
                    symbols: moved,
                    occurrences: vec![scip::types::Occurrence {
                        range: vec![0, 7, 13],
                        enclosing_range: vec![0, 0, 18],
                        ..definition
                    }],
                    ..Default::default()
                };
                index.documents.push(endpoint);
                artifact = index.write_to_bytes().unwrap();
            }
            let (descriptor, pages) =
                testing::single_artifact_batch(&capture, "rust-analyzer", "rust", &artifact)
                    .unwrap();
            let descriptor_path = physical.join("descriptor.json");
            fs::write(&descriptor_path, &descriptor).unwrap();
            for (name, bytes) in ["source-00000.json", "coverage-00000.json"]
                .into_iter()
                .zip(pages)
            {
                fs::write(physical.join(name), bytes).unwrap();
            }
            fs::write(physical.join("artifact.scip"), artifact).unwrap();
            let (mut admitted, joined, _) = testing::stage_and_join_admitted(
                &store,
                &physical,
                &descriptor_path,
                &crate::scip_raw::sha(&descriptor),
                &BatchLimits::PRODUCTION,
                Default::default(),
                &cancel,
            )
            .unwrap();
            let pin = store
                .publish_semantic_batch(&joined, admitted.stage_mut(), native_pin, &writer, &cancel)
                .unwrap();
            drop(writer);
            let declaration = |path, name| {
                native
                    .declarations
                    .iter()
                    .find(|d| d.document.path == path && d.name.as_deref() == Some(name))
                    .unwrap()
                    .clone()
            };
            Self {
                _state: state,
                _root: root,
                store,
                pin,
                native_pin,
                caller: declaration(PATH, fixture.caller),
                target: declaration(if split { ENDPOINT } else { PATH }, fixture.target),
                module: native
                    .declarations
                    .iter()
                    .find(|d| {
                        d.kind == "module" && d.ancestors.is_empty() && d.document.path == PATH
                    })
                    .unwrap()
                    .clone(),
            }
        }

        pub(crate) fn advance(&self) -> IndexPin {
            // Change the native inventory without changing the source or endpoint versions.
            fs::write(
                self._root.path().join("extra.js"),
                "function unrelated() { return 1; }\n",
            )
            .unwrap();
            self.serve(self.pin)
        }

        /// The captured files and settings that the publication `pin` is about.
        pub(crate) fn native_revision(&self, pin: IndexPin) -> String {
            Connection::open(self.store.index_db_path_for_tests())
                .unwrap()
                .query_row(
                    "SELECT native_revision_id FROM native_revisions WHERE id=?1",
                    [semantic_pin_key(pin)],
                    |row| row.get(0),
                )
                .unwrap()
        }

        fn serve(&self, prior: IndexPin) -> IndexPin {
            let root = self._root.path().canonicalize().unwrap();
            crate::index_coordinator::IndexJobCoordinator::prepare_with_session(
                &self.store,
                Some(prior),
                self.store.writer_session_for_tests().unwrap(),
            )
            .unwrap()
            .run_serving(
                &crate::model::IndexOptions::new(root),
                &Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap()
        }

        pub(crate) fn endpoint(&self, name: &str) -> Declaration {
            self.store
                .evidence_response()
                .unwrap()
                .architecture_reference_document(self.pin, &self.target.document)
                .unwrap()
                .declarations
                .into_iter()
                .find(|decl| decl.name.as_deref() == Some(name))
                .unwrap()
        }

        pub(crate) fn edit(&self, sql: &str) {
            Connection::open(self.store.index_db_path_for_tests())
                .unwrap()
                .execute_batch(sql)
                .unwrap();
        }

        /// The callers by name, as an answer reads them before the uses.
        fn native(&self) -> McpNativeIncoming {
            let read = self.store.evidence_response().unwrap();
            read.mcp_native_incoming(
                &self.target.syntax_id,
                Some(self.pin),
                None,
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap()
        }

        /// #1966: gives one function `places` uses of the target and `calls` calls of another
        /// name. Returns how many resolved uses there were, each an ordinary call.
        fn add_uses(&self, places: usize, calls: usize) -> i64 {
            let before = self
                .store
                .with_index_read_for_tests(|db| {
                    Ok(db.query_row(
                        "SELECT count(*) FROM semantic_references WHERE site='use'
                           AND resolution='resolved' AND declared_internal_syntax_id=?1",
                        [id_codec::encode_sid(&self.target.syntax_id).unwrap()],
                        |row| row.get(0),
                    )?)
                })
                .unwrap();
            self.edit(&format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{places})
                 INSERT INTO semantic_references(
                     payload_id,reference_id,ordinal,owner_id,start_byte,end_byte,spelling,
                     lookup_key,site,resolution,declared_kind,declared_internal_syntax_id,
                     declared_internal_language,declared_internal_path,provenance_ordinal)
                   SELECT payload_id,CAST(printf('%016d',i) AS BLOB),10000+i,owner_id,
                     100000+2*i,100001+2*i,'target','target','use','resolved','internal',
                     target_id,target_language,target_path,provenance_ordinal
                   FROM semantic_producer_references,n;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{calls})
                 INSERT INTO native_version_calls(
                     vid,id,owner_syntax_id,ordinal,start_byte,end_byte,callee_start,callee_end,
                     spelling,language,callee_lookup_key)
                   SELECT d.vid,CAST(printf('%016d',i) AS BLOB),f.owner_id,10000+i,
                     900000+2*i,900002+2*i,900000+2*i,900001+2*i,'other','rust','other'
                   FROM semantic_producer_references f JOIN semantic_payloads p USING(payload_id)
                   JOIN document_versions d ON d.id=p.version_id,n;"
            ));
            before
        }

        pub(crate) fn relation(
            &self,
            pin: IndexPin,
            direction: GraphDirection,
            subjects: &[&Declaration],
            scope: &McpReferenceScope<'_>,
        ) -> McpReferenceRelation {
            self.store
                .evidence_response()
                .unwrap()
                .mcp_producer_references(pin, None, direction, subjects, scope, &mut || Ok(()))
                .unwrap()
        }
    }

    /// #1690: the key pass sorts its matching rows before it yields the first, so a bound
    /// that only counted yielded rows could not bound that sort. The site bound is checked
    /// first by a count that the target or owner index serves without any temporary B-tree.
    #[test]
    fn the_site_bound_is_index_served_before_the_sorting_key_pass() {
        let fixture = ReferenceFixture::new();
        let read = fixture.store.evidence_response().unwrap();
        let selected = read.selected(Some(fixture.pin)).unwrap();
        let db = Connection::open(fixture.store.index_db_path_for_tests()).unwrap();
        let plan = |sql: &str| {
            let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            statement
                .query_map(
                    params![
                        None::<&str>,
                        None::<&str>,
                        None::<&str>,
                        None::<&str>,
                        None::<&str>,
                        None::<&str>
                    ],
                    |row| row.get::<_, String>(3),
                )
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        for (direction, subject) in [
            (GraphDirection::Callers, &fixture.target),
            (GraphDirection::Callees, &fixture.caller),
        ] {
            let (filter, _) = read
                .reference_subjects(&selected, direction, &[subject], &mut || Ok(()))
                .unwrap();
            let bound = plan(&reference_bound_sql(filter));
            assert!(
                bound.iter().all(|step| !step.contains("TEMP B-TREE")),
                "{direction:?}: {bound:#?}"
            );
            let index = match direction {
                GraphDirection::Callers => "semantic_producer_references_target",
                GraphDirection::Callees => "semantic_producer_references_owner",
            };
            assert!(
                bound.iter().any(|step| step.contains(index)),
                "{direction:?}: {bound:#?}"
            );
            let keys = plan(&reference_sql(filter, "m.fact_row", "", true));
            assert!(
                keys.iter()
                    .any(|step| step.contains("TEMP B-TREE FOR ORDER BY")),
                "{direction:?}: the key pass sorts: {keys:#?}"
            );
        }
    }

    /// #1690 review: the bound and the key pass seek each reference's selected document by
    /// the reference's own payload path, so their work stays flat however many documents the
    /// selected revision holds. With 1,024 matching references, the VM steps at 64, 1,024 and
    /// 4,096 documents are equal.
    #[test]
    fn the_bound_and_key_pass_do_not_scale_with_the_revision_documents() {
        let fixture = ReferenceFixture::new();
        let read = fixture.store.evidence_response().unwrap();
        let selected = read.selected(Some(fixture.pin)).unwrap();
        let producers = reference_producers(&read.db, &selected, None).unwrap();
        let (filter, subjects) = read
            .reference_subjects(
                &selected,
                GraphDirection::Callers,
                &[&fixture.target],
                &mut || Ok(()),
            )
            .unwrap();
        drop(read);
        let db = Connection::open(fixture.store.index_db_path_for_tests()).unwrap();
        // Synthetic documents share one version's rows: only the read's work is measured.
        db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        // 1,023 more uses of the target in the same document, 1,024 in all.
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1023)
             INSERT INTO semantic_producer_references
             SELECT r.payload_id,1000000+2*n.i,1000001+2*n.i,r.target_language,r.target_path,
                 r.target_id,r.owner_id,r.provenance_ordinal,r.body,r.is_call
             FROM semantic_producer_references r, n",
            [],
        )
        .unwrap();
        let documents = |count: i64| {
            let existing: i64 = db
                .query_row(
                    "SELECT count(*) FROM revision_documents WHERE revision_id=?1 AND language='rust'",
                    [&selected.key],
                    |row| row.get(0),
                )
                .unwrap();
            db.execute(
                "WITH RECURSIVE n(i) AS (SELECT ?2 UNION ALL SELECT i+1 FROM n WHERE i<?3)
                 INSERT INTO revision_documents
                 SELECT d.revision_id,d.language,'gen/'||n.i||'.rs',d.vid,d.gid,d.cid,
                     d.capture_stat,d.coverage_requested,d.coverage_selected,d.coverage_state,
                     d.coverage_diagnostic,1000000+n.i,d.class_complete,d.unclear_module
                 FROM revision_documents d, n
                 WHERE d.revision_id=?1 AND d.language='rust' AND d.path='src/lib.rs'",
                params![selected.key, existing, count - 1],
            )
            .unwrap();
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM revision_documents WHERE revision_id=?1 AND language='rust'",
                    [&selected.key],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
                count
            );
        };
        let steps = |sql: &str, limit: Option<i64>| {
            let mut statement = db.prepare(sql).unwrap();
            let mut rows = statement
                .query(params![
                    selected.key,
                    producers,
                    subjects,
                    None::<&str>,
                    None::<&str>,
                    limit
                ])
                .unwrap();
            let mut first = None;
            while let Some(row) = rows.next().unwrap() {
                first.get_or_insert(row.get::<_, i64>(0).unwrap());
            }
            drop(rows);
            (
                first,
                statement.get_status(rusqlite::StatementStatus::VmStep),
            )
        };
        let bound = reference_bound_sql(filter);
        let keys = reference_sql(filter, "m.fact_row", "", true);
        let mut measured = Vec::new();
        for count in [64, 1024, 4096] {
            documents(count);
            let (matched, bound_steps) = steps(&bound, Some(1_000_000));
            assert_eq!(matched, Some(1024), "{count} documents");
            measured.push((count, bound_steps, steps(&keys, None).1));
        }
        for (count, bound_steps, key_steps) in &measured[1..] {
            assert_eq!(
                (*bound_steps, *key_steps),
                (measured[0].1, measured[0].2),
                "work is flat in the documents: {count} vs 64, {measured:?}"
            );
        }
    }

    /// #1855: `holder`, a function whose closure owns one producer reference, and the closure.
    fn closure_reference() -> (ReferenceFixture, Declaration, Declaration) {
        const HOLDER: &str = "pub fn holder() { let run = || target(); run(); }\n";
        let fixture = ReferenceFixture::with_source_suffix(HOLDER);
        let holder = fixture.endpoint("holder");
        let closure = fixture
            .store
            .evidence_response()
            .unwrap()
            .architecture_reference_document(fixture.pin, &fixture.target.document)
            .unwrap()
            .declarations
            .into_iter()
            .find(crate::closures::is_closure)
            .unwrap();
        let start = fixture.source_text().find("|| target()").unwrap() + 3;
        let id = id_codec::encode_sid(&closure.syntax_id).unwrap();
        fixture.edit(&format!(
            "INSERT INTO semantic_producer_references
             SELECT payload_id,{start},{end},target_language,target_path,target_id,x'{id}',
                 provenance_ordinal,json_set(body,'$.ownerSyntaxId','{owner}',
                     '$.range.start',{start},'$.range.end',{end}),is_call
             FROM semantic_producer_references WHERE target_path='{path}' LIMIT 1",
            end = start + "target".len(),
            id = hex::encode(id),
            owner = closure.syntax_id,
            path = fixture.target.document.path,
        ));
        (fixture, holder, closure)
    }

    /// #1855: a function's uses include those its closure owns, once, also when the closure is
    /// asked for with it, as a call graph from a closure back to its function does.
    #[test]
    fn a_function_has_the_references_its_closure_owns_once() {
        let (fixture, holder, closure) = closure_reference();
        let totals = |subjects: &[&Declaration]| {
            fixture
                .relation(
                    fixture.pin,
                    GraphDirection::Callees,
                    subjects,
                    &McpReferenceScope::default(),
                )
                .totals
        };
        assert_eq!(totals(&[&holder]), [1]);
        assert_eq!(totals(&[&closure, &holder]), [1, 0]);
    }

    /// #1855: a test closure in a production root: only the root's own test role keeps its uses.
    #[test]
    fn a_test_closures_references_are_filtered_from_a_production_root() {
        let (fixture, holder, closure) = closure_reference();
        let total = || {
            fixture
                .relation(
                    fixture.pin,
                    GraphDirection::Callees,
                    &[&holder],
                    &McpReferenceScope {
                        include_tests: false,
                        test_root: Some(&holder.syntax_id),
                        ..Default::default()
                    },
                )
                .totals
        };
        assert_eq!(total(), [1]);
        fixture.edit(&format!(
            "UPDATE native_version_declarations SET role='test' WHERE syntax_id=x'{}'",
            hex::encode(id_codec::encode_sid(&closure.syntax_id).unwrap())
        ));
        assert_eq!(total(), [0]);
    }

    /// #1690: a gap candidate is a producer call only when the call's record is an occurrence,
    /// a name in the source. A generated use at the very same range marks nothing.
    #[test]
    fn only_an_occurrence_marks_a_gap_candidate() {
        let fixture = ReferenceFixture::new();
        let db = Connection::open(fixture.store.index_db_path_for_tests()).unwrap();
        let (start, end): (u32, u32) = db
            .query_row(
                "SELECT start_byte,end_byte FROM semantic_producer_references",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        db.execute("UPDATE semantic_producer_references SET is_call=1", [])
            .unwrap();
        let candidates = [("src/lib.rs".to_owned(), 7, start as usize..end as usize)];
        for (kind, marked) in [("occurrence", 1), ("generatedUse", 0)] {
            db.execute(
                "UPDATE semantic_raw_proofs SET record_kind=?1 WHERE (capture_id,proof_id) IN
                    (SELECT p.capture_id,p.derived_from_provenance_id
                     FROM semantic_producer_references r JOIN semantic_provenance p
                       ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal)",
                [kind],
            )
            .unwrap();
            // An empty window: the row's body still says what the producer recorded.
            let relation = fixture.relation(
                fixture.pin,
                GraphDirection::Callers,
                &[&fixture.target],
                &McpReferenceScope {
                    window: ReferenceWindow {
                        offset: 0,
                        limit: 0,
                    },
                    candidates: &candidates,
                    ..Default::default()
                },
            );
            assert_eq!(relation.call_totals, [1], "{kind}");
            assert_eq!(relation.candidate_calls.len(), marked, "{kind}");
        }
    }

    /// #1690: a read decodes only its window's rows, and still counts the whole scoped
    /// segment; more matching rows than the reference site bound fail `bounded_work`.
    #[test]
    fn a_window_decodes_only_its_rows_and_counts_the_whole_segment() {
        let fixture = ReferenceFixture::new();
        let read = |window| {
            fixture.relation(
                fixture.pin,
                GraphDirection::Callers,
                &[&fixture.target],
                &McpReferenceScope {
                    window,
                    ..Default::default()
                },
            )
        };
        EvidenceResponse::take_reference_rows_decoded_for_tests();
        for (window, rows) in [
            (
                ReferenceWindow {
                    offset: 0,
                    limit: 0,
                },
                0,
            ),
            (
                ReferenceWindow {
                    offset: 1,
                    limit: 5,
                },
                0,
            ),
            (
                ReferenceWindow {
                    offset: 0,
                    limit: 5,
                },
                1,
            ),
            (ReferenceWindow::ALL, 1),
        ] {
            let relation = read(window);
            assert_eq!(relation.totals, [1], "{window:?}");
            assert_eq!(relation.offset, window.offset);
            assert_eq!(relation.groups[0].len(), rows, "{window:?}");
            assert_eq!(
                EvidenceResponse::take_reference_rows_decoded_for_tests(),
                rows,
                "only the window's rows are decoded: {window:?}"
            );
        }
        // A scope filter applies before counting.
        let none = BTreeSet::new();
        let scoped = fixture.relation(
            fixture.pin,
            GraphDirection::Callers,
            &[&fixture.target],
            &McpReferenceScope {
                documents: Some(&none),
                ..Default::default()
            },
        );
        assert_eq!(scoped.totals, [0]);
        let _limit = crate::references::set_site_limit_for_tests(0);
        let error = fixture
            .store
            .evidence_response()
            .unwrap()
            .mcp_producer_references(
                fixture.pin,
                None,
                GraphDirection::Callers,
                &[&fixture.target],
                &McpReferenceScope {
                    window: ReferenceWindow {
                        offset: 0,
                        limit: 0,
                    },
                    ..Default::default()
                },
                &mut || Ok(()),
            )
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "bounded_work: reference site count");
    }

    #[test]
    fn owned_reference_respects_handler_range_without_changing_calls() {
        let fixture = ReferenceFixture::new();
        let relation = |scope: &McpReferenceScope<'_>| {
            fixture.relation(
                fixture.pin,
                GraphDirection::Callees,
                &[&fixture.caller],
                scope,
            )
        };
        let outgoing = relation(&McpReferenceScope::default());
        assert_eq!(outgoing.groups[0].len(), 1);
        let row = &outgoing.groups[0][0];
        assert_eq!(
            &REFERENCE_GAP.text[row.fact.range.start..row.fact.range.end],
            "target"
        );
        assert_eq!(
            row.fact.owner_syntax_id.as_deref(),
            Some(fixture.caller.syntax_id.as_str())
        );
        assert_eq!(row.fact.target_syntax_id, fixture.target.syntax_id);
        assert_eq!(row.provenance.id, row.fact.provenance_id);
        assert_eq!(
            row.provenance.derived_from.as_ref(),
            Some(&row.fact.derived_from)
        );
        assert_eq!(row.origin, None);
        let in_range = |range| {
            relation(&McpReferenceScope {
                range: Some(range),
                ..Default::default()
            })
            .groups[0]
                .len()
        };
        assert_eq!(in_range(&row.fact.range), 1, "an exact fit is included");
        assert_eq!(
            in_range(&crate::native_records::Range {
                start: row.fact.range.start,
                end: row.fact.range.end - 1,
            }),
            0,
            "clipping only the end excludes the occurrence"
        );
        let clipped = crate::native_records::Range {
            start: row.fact.range.start + 1,
            end: row.fact.range.end,
        };
        assert!(
            relation(&McpReferenceScope {
                range: Some(&clipped),
                ..Default::default()
            })
            .groups[0]
                .is_empty(),
            "a handler must contain the whole producer span"
        );
        let read = fixture.store.evidence_response().unwrap();
        let native = read
            .mcp_native_outgoing(
                &fixture.caller.syntax_id,
                Some(fixture.pin),
                None,
                &std::time::Instant::now,
                std::time::Instant::now() + crate::testing::HANG_BACKSTOP,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            native.calls.len(),
            1,
            "only the independently measured call"
        );
    }

    #[test]
    fn incoming_keeps_unowned_facts_but_filters_owned_tests_and_documents() {
        let fixture = ReferenceFixture::new();
        let read = |direction, subject: &Declaration, scope: &McpReferenceScope<'_>| {
            fixture
                .relation(fixture.pin, direction, &[subject], scope)
                .groups
                .remove(0)
        };
        let incoming = GraphDirection::Callers;
        let outgoing = GraphDirection::Callees;
        let no_tests = McpReferenceScope {
            include_tests: false,
            ..Default::default()
        };
        let no_files = BTreeSet::new();
        let no_apps = McpReferenceScope {
            documents: Some(&no_files),
            ..Default::default()
        };
        assert_eq!(read(incoming, &fixture.target, &no_tests).len(), 1);
        assert!(read(incoming, &fixture.target, &no_apps).is_empty());
        assert!(read(outgoing, &fixture.caller, &no_apps).is_empty());

        fixture.edit(
            "UPDATE native_version_declarations SET role='test'
                      WHERE syntax_id IN (SELECT owner_id FROM semantic_producer_references)",
        );
        assert!(read(incoming, &fixture.target, &no_tests).is_empty());
        assert!(read(outgoing, &fixture.caller, &no_tests).is_empty());
        let caller = Declaration {
            role: crate::native_records::DeclarationRole::Test,
            ..fixture.caller.clone()
        };
        assert_eq!(
            read(
                outgoing,
                &caller,
                &McpReferenceScope {
                    test_root: Some(&caller.syntax_id),
                    ..no_tests
                }
            )
            .len(),
            1
        );
        let only_outer = BTreeSet::from([fixture.module.syntax_id.clone()]);
        let eligible = McpReferenceScope {
            owners: Some(&only_outer),
            ..Default::default()
        };
        assert!(read(incoming, &fixture.target, &eligible).is_empty());

        // The read-side representation of an ambiguous owner is the same as no owner.
        // A containing declaration still exists, but the read must never promote it.
        fixture.edit(
            "UPDATE semantic_producer_references
                      SET owner_id=NULL,body=json_set(body,'$.ownerSyntaxId',NULL)",
        );
        let unowned = read(incoming, &fixture.target, &McpReferenceScope::default());
        assert_eq!(unowned.len(), 1);
        assert_eq!(unowned[0].fact.owner_syntax_id, None);
        assert!(read(incoming, &fixture.target, &eligible).is_empty());
        assert!(read(outgoing, &fixture.caller, &McpReferenceScope::default()).is_empty());
        assert!(read(outgoing, &fixture.module, &McpReferenceScope::default()).is_empty());
    }

    #[test]
    fn only_equivalent_resolved_native_reference_suppresses_a_producer_row() {
        let fixture = ReferenceFixture::new();
        let native = fixture.native();
        let count = || {
            fixture
                .relation(
                    fixture.pin,
                    GraphDirection::Callers,
                    &[&fixture.target],
                    &McpReferenceScope::default(),
                )
                .groups[0]
                .len()
        };
        assert_eq!(count(), 1);
        // An index-only witness lets the read see the nearby/same-span alternative states
        // without changing the producer's independently admitted reference.
        fixture.edit(
            "INSERT INTO native_version_references
               SELECT d.vid,zeroblob(16),f.owner_id,1000,f.start_byte-1,f.end_byte,'target','target'
               FROM semantic_producer_references f JOIN semantic_payloads p USING(payload_id)
               JOIN document_versions d ON d.id=p.version_id;
             INSERT INTO semantic_references(
                 payload_id,reference_id,ordinal,owner_id,start_byte,end_byte,spelling,
                 lookup_key,site,resolution,declared_kind,declared_internal_syntax_id,
                 declared_internal_language,declared_internal_path,provenance_ordinal)
               SELECT payload_id,zeroblob(16),1000,owner_id,start_byte-1,end_byte,'target',
                 'target','use','resolved','internal',target_id,target_language,target_path,provenance_ordinal
               FROM semantic_producer_references;",
        );
        assert_eq!(count(), 1, "overlap alone is not logical equivalence");
        fixture.edit(
            "UPDATE native_version_references SET start_byte=start_byte+1 WHERE id=zeroblob(16);
             UPDATE semantic_references SET start_byte=start_byte+1,
                 declared_internal_syntax_id=owner_id WHERE reference_id=zeroblob(16);",
        );
        assert_eq!(
            count(),
            1,
            "the same span can resolve to another declaration"
        );
        fixture.edit(
            "UPDATE semantic_references SET resolution='unresolved' WHERE reference_id=zeroblob(16);",
        );
        assert_eq!(count(), 1, "unresolved syntax is not a native proof");
        fixture.edit(
            "UPDATE semantic_references SET resolution='resolved',declared_internal_syntax_id=
                 (SELECT target_id FROM semantic_producer_references) WHERE reference_id=zeroblob(16);",
        );
        assert_eq!(count(), 0, "an equivalent resolved native reference wins");
        // #1966: the place isn't lost with the producer's row: it is a use of the target.
        let documents = BTreeSet::from([(*fixture.target.document).clone()]);
        let uses = || {
            fixture.store.evidence_response().unwrap().mcp_uses(
                fixture.pin,
                &fixture.target,
                &documents,
                &native,
                ReferenceWindow::ALL,
                &mut || Ok(()),
            )
        };
        let found = uses().unwrap();
        assert_eq!((found.total, found.rows.len()), (1, 1));
        let labels = |found: &McpUses| {
            let found = &found.rows[0];
            (found.call, found.maybe_call, found.import)
        };
        assert_eq!(
            labels(&found),
            (false, false, false),
            "no stored syntax, no mark"
        );
        fixture.edit("UPDATE semantic_references SET syntax=1 WHERE reference_id=zeroblob(16);");
        assert_eq!(labels(&uses().unwrap()), (false, true, false));
        // A producer call at the place makes it a call.
        fixture.edit("UPDATE semantic_producer_references SET is_call=1;");
        assert_eq!(labels(&uses().unwrap()), (true, false, false));
        // #2046: older evidence of an unchanged file still lists it, and never as fresh.
        let count = |found: McpUses| {
            let fresh: Vec<_> = found.rows.iter().map(|row| row.fresh).collect();
            (found.total, found.older, fresh)
        };
        assert_eq!(count(uses().unwrap()), (1, 0, vec![true]));
        for (freshness, expected) in [
            ("possiblyStale", (1, 1, vec![false])),
            ("stale", (0, 0, vec![])),
        ] {
            fixture.edit(&format!(
                "UPDATE semantic_coverage_freshness SET freshness='{freshness}';"
            ));
            assert_eq!(count(uses().unwrap()), expected, "{freshness}");
        }
        // Evidence for the current text always has its freshness: without it the index is broken,
        // and the use isn't merely older.
        fixture.edit("PRAGMA foreign_keys=OFF; DELETE FROM semantic_coverage_freshness;");
        let error = uses().unwrap_err();
        assert!(error.is::<SelectedIntegrity>(), "{error:#}");
    }

    /// #1966: a call by name that the native list omits, since its fresh binding proves another
    /// target, isn't a use either, even with a resolved reference at its place.
    #[test]
    fn a_call_proven_elsewhere_is_not_a_use() {
        let fixture = ReferenceFixture::new();
        let documents = BTreeSet::from([(*fixture.target.document).clone()]);
        // The places the list has, those it proves elsewhere, and how many uses it leaves.
        let read = || {
            let native = fixture.native();
            let response = fixture.store.evidence_response().unwrap();
            let uses = response
                .mcp_uses(
                    fixture.pin,
                    &fixture.target,
                    &documents,
                    &native,
                    ReferenceWindow::ALL,
                    &mut || Ok(()),
                )
                .unwrap();
            let listed: BTreeSet<_> = native
                .relation
                .calls
                .iter()
                .filter_map(|call| call.call.callee_range.as_ref())
                .map(|range| (range.start, range.end))
                .collect();
            let elsewhere: BTreeSet<_> = native
                .proven_elsewhere
                .iter()
                .map(|(_, range)| (range.start, range.end))
                .collect();
            (listed, elsewhere, uses.total)
        };
        let (listed, elsewhere, uses) = read();
        assert!(!listed.is_empty() && elsewhere.is_empty());
        assert_eq!(uses, 0, "the native list has every place");
        // An import gives a call the target of its reference, so only an edit parts the two.
        fixture.edit(
            "UPDATE semantic_call_bindings SET declared_internal_syntax_id=
                 (SELECT owner_id FROM semantic_producer_references)
             WHERE declared_internal_syntax_id=
                 (SELECT target_id FROM semantic_producer_references);",
        );
        let (kept, elsewhere, uses) = read();
        assert!(!elsewhere.is_empty(), "the native list omits a call");
        assert_eq!(&kept | &elsewhere, listed);
        for (start, end) in &elsewhere {
            let resolved: i64 = fixture
                .store
                .with_index_read_for_tests(|db| {
                    Ok(db.query_row(
                        "SELECT count(*) FROM semantic_references
                         WHERE site='use' AND resolution='resolved' AND start_byte=?1
                           AND end_byte=?2 AND declared_internal_syntax_id=
                               (SELECT target_id FROM semantic_producer_references)",
                        [i64::try_from(*start)?, i64::try_from(*end)?],
                        |row| row.get(0),
                    )?)
                })
                .unwrap();
            assert_eq!(resolved, 1, "the reference still names the target");
        }
        assert_eq!(uses, 0, "a call proven elsewhere is no use");
    }

    /// #1966: the uses are looked up among a function's calls in work that grows with their
    /// number, not with its square, and SQLite itself stops at the deadline.
    #[test]
    fn reading_uses_grows_with_their_number_and_stops_at_the_deadline() {
        let documents =
            |fixture: &ReferenceFixture| BTreeSet::from([(*fixture.target.document).clone()]);
        // One check for every 1,000 steps of SQLite, and one for each row.
        let checks = |fixture: &ReferenceFixture, native: &McpNativeIncoming, most: usize| {
            let mut checks = 0;
            let read = fixture.store.evidence_response().unwrap();
            let uses = read.mcp_uses(
                fixture.pin,
                &fixture.target,
                &documents(fixture),
                native,
                ReferenceWindow {
                    offset: 0,
                    limit: 0,
                },
                &mut || {
                    checks += 1;
                    ensure!(checks < most, "deadline_exceeded");
                    Ok(())
                },
            );
            (checks, uses)
        };
        let steps = |places: usize| {
            let fixture = ReferenceFixture::new();
            let native = fixture.native();
            fixture.add_uses(places, places);
            let (checks, uses) = checks(&fixture, &native, usize::MAX);
            let total = uses.unwrap().total;
            assert_eq!(total, places);
            (fixture, native, checks - total)
        };
        let (_, _, small) = steps(1_000);
        let (fixture, native, large) = steps(4_000);
        assert!(small > 0 && large < 8 * small, "{small} to {large}");
        let (stopped, uses) = checks(&fixture, &native, large / 2);
        assert_eq!(uses.unwrap_err().to_string(), "deadline_exceeded");
        assert_eq!(stopped, large / 2, "nothing runs on after the deadline");
    }

    /// #1966: far more uses than the site bound cost no more to refuse than a few more, however
    /// many other calls their function has.
    #[test]
    fn uses_past_the_site_bound_are_not_read() {
        let checks = |places: usize, calls: usize| {
            let fixture = ReferenceFixture::new();
            let native = fixture.native();
            fixture.add_uses(places, calls);
            let _sites = crate::references::set_site_limit_for_tests(100);
            let mut checks = 0;
            let uses = fixture
                .store
                .evidence_response()
                .unwrap()
                .mcp_uses(
                    fixture.pin,
                    &fixture.target,
                    &BTreeSet::from([(*fixture.target.document).clone()]),
                    &native,
                    ReferenceWindow::ALL,
                    &mut || {
                        checks += 1;
                        Ok(())
                    },
                )
                .unwrap();
            assert!(uses.too_many && uses.rows.is_empty());
            checks
        };
        // One check for every 1,000 steps of SQLite, and one for each row.
        let (few, many) = (checks(200, 10), checks(20_000, 30_000));
        assert!(many <= few + 5, "{few} to {many}");
    }

    /// #2160: uses in evidence that the read leaves out, such as that of an older revision, aren't
    /// gone through one by one.
    #[test]
    fn uses_in_other_evidence_are_skipped_together() {
        let checks = |others: usize| {
            let fixture = ReferenceFixture::new();
            let native = fixture.native();
            fixture.add_uses(3, 3);
            fixture.edit(&format!(
                "PRAGMA foreign_keys=OFF;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{others})
                 INSERT INTO semantic_references(
                     payload_id,reference_id,ordinal,owner_id,start_byte,end_byte,spelling,
                     lookup_key,site,resolution,declared_kind,declared_internal_syntax_id,
                     declared_internal_language,declared_internal_path,provenance_ordinal)
                   SELECT -1,CAST(printf('%016d',i) AS BLOB),i,owner_id,2*i,1+2*i,'target','target',
                     'use','resolved','internal',target_id,target_language,target_path,0
                   FROM semantic_producer_references,n;"
            ));
            let read = fixture.store.evidence_response().unwrap();
            let here = BTreeSet::from([(*fixture.target.document).clone()]);
            let mut checks = 0;
            let uses = read.mcp_uses(
                fixture.pin,
                &fixture.target,
                &here,
                &native,
                ReferenceWindow {
                    offset: 0,
                    limit: 0,
                },
                &mut || {
                    checks += 1;
                    Ok(())
                },
            );
            assert_eq!(uses.unwrap().total, 3);
            checks
        };
        // One check for every 1,000 steps of SQLite, and one for each row.
        let (few, many) = (checks(10), checks(50_000));
        assert!(many <= few + 5, "{few} to {many}");
    }

    /// #1966: more uses than the site bound leave the uses out, and never fail the callers. Only
    /// uses in the selected files count toward it, and never an ordinary call.
    #[test]
    fn uses_past_the_site_bound_are_left_out() {
        let fixture = ReferenceFixture::new();
        let native = fixture.native();
        let ordinary = fixture.add_uses(3, 3);
        assert!(ordinary > 0, "the fixture has a resolved call by name");
        let read = fixture.store.evidence_response().unwrap();
        let here = BTreeSet::from([(*fixture.target.document).clone()]);
        let elsewhere = BTreeSet::from([DocumentKey {
            path: "src/elsewhere.rs".into(),
            ..(*fixture.target.document).clone()
        }]);
        for (limit, documents, total, too_many) in [
            (3, &here, 3, false),
            (2, &here, 0, true),
            (0, &elsewhere, 0, false),
        ] {
            let _sites = crate::references::set_site_limit_for_tests(limit);
            let uses = read
                .mcp_uses(
                    fixture.pin,
                    &fixture.target,
                    documents,
                    &native,
                    ReferenceWindow {
                        offset: 0,
                        limit: 0,
                    },
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(uses.total, total, "limit {limit}");
            assert_eq!(uses.too_many, too_many, "limit {limit}");
        }
    }

    #[test]
    fn selected_reference_requires_eligible_older_basis_endpoints() {
        let fixture = ReferenceFixture::split();
        let head = fixture.advance();
        assert_ne!(head, fixture.pin);
        let scope = McpReferenceScope::default();
        let try_rows = |pin, target: &Declaration| {
            let read = fixture.store.evidence_response().unwrap();
            let directional = |direction, subject| {
                read.mcp_producer_references(pin, None, direction, &[subject], &scope, &mut || {
                    Ok(())
                })
                .map(|mut relation| relation.groups.remove(0))
            };
            (
                directional(GraphDirection::Callers, target),
                directional(GraphDirection::Callees, &fixture.caller),
                read.architecture_producer_references(
                    pin,
                    Default::default(),
                    |_, _| true,
                    &mut || Ok(()),
                ),
            )
        };
        let rows = |pin| {
            let (incoming, outgoing, architecture) = try_rows(pin, &fixture.target);
            (incoming.unwrap(), outgoing.unwrap(), architecture.unwrap())
        };
        let (incoming, outgoing, architecture) = rows(head);
        let (pinned_in, pinned_out, pinned_arch) = rows(fixture.pin);
        for (historical, pinned) in [
            (incoming, pinned_in),
            (outgoing, pinned_out),
            (architecture, pinned_arch),
        ] {
            let [historical] = historical.as_slice() else {
                panic!("missing eligible historical fact")
            };
            let [pinned] = pinned.as_slice() else {
                panic!("missing pinned fact")
            };
            let projection = historical.projection.as_ref().unwrap();
            assert_eq!(projection.current_pin, head);
            assert_eq!(projection.semantic_basis_pin, fixture.pin);
            assert_eq!(
                projection.semantic_status,
                crate::model::SemanticStatus::OlderBasis
            );
            assert_eq!(
                projection.effective_freshness(historical.provenance.freshness),
                sem::Freshness::PossiblyStale
            );
            assert_eq!(historical.fact, pinned.fact);
            assert_eq!(historical.version_id, pinned.version_id);
            assert!(pinned.projection.is_none());
        }
        let display = |pin| {
            let payload = fixture
                .store
                .evidence_response()
                .unwrap()
                .architecture_response(
                    "references",
                    &serde_json::json!({"expectedBasis":pin,"paths":[PATH]}),
                    &mut || Ok(()),
                )
                .unwrap();
            payload["production"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|edge| edge["sites"].as_array().unwrap())
                .filter(|site| site["target"]["syntaxId"] == fixture.target.syntax_id)
                .cloned()
                .collect::<Vec<_>>()
        };
        let projected = display(head);
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0]["projection"]["semanticStatus"], "olderBasis");
        assert_eq!(projected[0]["freshness"], "possiblyStale");
        assert_eq!(display(fixture.pin).len(), 1);
        assert!(display(fixture.pin)[0].get("projection").is_none());

        let expr = fixture.endpoint("expr");
        let count = |pin| {
            fixture
                .relation(pin, GraphDirection::Callers, &[&expr], &scope)
                .unmeasured
                .documents
        };
        // A Rust region proof earns no credit even at its own pin (#1793), and an older-basis
        // one cannot cover current source either.
        assert_eq!(count(fixture.pin), 1);
        assert_eq!(
            count(head),
            1,
            "older-basis region proof cannot cover current source"
        );

        // Exercise a dependency-pending endpoint with an unchanged native version. The
        // source remains eligible, and the exact same proof remains visible at its pin.
        let pending = |path, pending| {
            fixture.edit(&format!(
                "UPDATE semantic_projection_documents SET pending={pending}
             WHERE revision_id='{}' AND producer_id='rust-analyzer' AND path='{path}'",
                semantic_pin_key(head),
            ))
        };
        let assert_omitted = || {
            let (a, b, c) = rows(head);
            assert!(a.is_empty() && b.is_empty() && c.is_empty());
            let (a, b, c) = rows(fixture.pin);
            assert_eq!((a.len(), b.len(), c.len()), (1, 1, 1));
        };
        pending(ENDPOINT, 1);
        assert_omitted();
        assert!(display(head).is_empty());
        pending(ENDPOINT, 0);
        assert_eq!(rows(head).0.len(), 1);
        pending(PATH, 1);
        assert_omitted();
        assert!(display(head).is_empty());
        assert_eq!(count(head), 1);
        pending(PATH, 0);
        assert_eq!(rows(head).2.len(), 1);

        let assert_corrupt = |target, message: &str| {
            let (incoming, outgoing, architecture) = try_rows(head, target);
            for result in [incoming, outgoing, architecture] {
                let error = result.unwrap_err();
                assert!(
                    error.downcast_ref::<SelectedIntegrity>().is_some(),
                    "{error:#}"
                );
                assert!(error.to_string().contains(message), "{error:#}");
            }
        };
        for (path, message) in [
            (PATH, "source projection document disposition missing"),
            (ENDPOINT, "target projection document disposition missing"),
        ] {
            fixture.edit(&format!(
                "DELETE FROM semantic_projection_documents
                 WHERE revision_id='{}' AND producer_id='rust-analyzer' AND path='{path}'",
                semantic_pin_key(head),
            ));
            assert_corrupt(&fixture.target, message);
            fixture.edit(&format!(
                "INSERT INTO semantic_projection_documents VALUES('{}','rust-analyzer','rust','{path}',0)",
                semantic_pin_key(head),
            ));
            assert_eq!(rows(head).2.len(), 1);
        }

        // The endpoint version and disposition are still eligible. Break the selected
        // fact's declaration link without damaging the admitted native manifest.
        fixture.edit(
            "UPDATE semantic_producer_references SET target_id=zeroblob(16),
             body=json_set(body,'$.targetSyntaxId','sid:v1:00000000000000000000000000000000')",
        );
        let mut missing = fixture.target.clone();
        missing.syntax_id = "sid:v1:00000000000000000000000000000000".into();
        assert_corrupt(&missing, "selected producer reference target absent");
        let target_hex = hex::encode(id_codec::encode_sid(&fixture.target.syntax_id).unwrap());
        fixture.edit(&format!(
            "UPDATE semantic_producer_references SET target_id=x'{target_hex}',
             body=json_set(body,'$.targetSyntaxId','{}')",
            fixture.target.syntax_id,
        ));
        assert_eq!(rows(head).2.len(), 1);

        // Read real later manifests with a changed, then removed endpoint. Force only
        // the source eligible to exercise the endpoint guard instead of source pending.
        let force_source_eligible = |pin| {
            fixture.edit(&format!(
                "UPDATE semantic_projection_documents SET pending=0
                 WHERE revision_id='{}' AND producer_id='rust-analyzer' AND path='{PATH}'",
                semantic_pin_key(pin),
            ));
        };
        let endpoint = fixture._root.path().join(ENDPOINT);
        let text = fs::read_to_string(&endpoint).unwrap();
        fs::write(&endpoint, format!("{text}// changed endpoint version\n")).unwrap();
        let changed = fixture.serve(head);
        force_source_eligible(changed);
        // Even an eligible disposition cannot authorize an older endpoint version.
        fixture.edit(&format!(
            "UPDATE semantic_projection_documents SET pending=0
             WHERE revision_id='{}' AND producer_id='rust-analyzer' AND path='{ENDPOINT}'",
            semantic_pin_key(changed),
        ));
        fs::remove_file(fixture._root.path().join(ENDPOINT)).unwrap();
        let removed = fixture.serve(changed);
        force_source_eligible(removed);
        let read = fixture.store.evidence_response().unwrap();
        let version = |pin, document| {
            v8_native_scope_for(&read.db, document, &read.selected(Some(pin)).unwrap())
                .unwrap()
                .map(|scope| scope.version_id)
        };
        let source = fixture.caller.document.as_ref();
        let target = fixture.target.document.as_ref();
        assert_eq!(version(changed, source), version(fixture.pin, source));
        assert_eq!(version(removed, source), version(fixture.pin, source));
        assert_ne!(
            version(changed, target).unwrap(),
            version(fixture.pin, target).unwrap()
        );
        assert!(version(removed, target).is_none());
        drop(read);
        for pin in [changed, removed] {
            let projection = fixture
                .store
                .semantic_projection_at(pin, "rust-analyzer", "rust", PATH)
                .unwrap()
                .unwrap();
            assert_eq!(
                projection.semantic_status,
                crate::model::SemanticStatus::OlderBasis
            );
            assert_eq!(projection.semantic_basis_pin, fixture.pin);
            let (incoming, outgoing, architecture) = rows(pin);
            assert!(incoming.is_empty() && outgoing.is_empty() && architecture.is_empty());
        }
        let (incoming, outgoing, architecture) = rows(fixture.pin);
        assert_eq!(
            (incoming.len(), outgoing.len(), architecture.len()),
            (1, 1, 1)
        );
    }

    /// Give each producer reference a settled use at its place.
    const EVERY_REFERENCE_A_USE: &str = "INSERT INTO semantic_references(
                 payload_id,reference_id,ordinal,owner_id,start_byte,end_byte,spelling,
                 lookup_key,site,resolution,declared_kind,declared_internal_syntax_id,
                 declared_internal_language,declared_internal_path,provenance_ordinal)
               SELECT payload_id,zeroblob(16),1000,owner_id,start_byte,end_byte,'target',
                 'target','use','resolved','internal',target_id,target_language,target_path,
                 provenance_ordinal
               FROM semantic_producer_references;";

    /// #2046: a use by an older basis is listed only if the publisher said that its file is still
    /// the one the evidence is about. Without its word, or the proof's freshness, the index is
    /// broken.
    #[test]
    fn a_use_by_an_older_basis_needs_its_files_disposition() {
        let fixture = ReferenceFixture::split();
        let native = fixture.native();
        fixture.edit(EVERY_REFERENCE_A_USE);
        let documents = BTreeSet::from([(*fixture.caller.document).clone()]);
        let uses = |pin| {
            let read = fixture.store.evidence_response().unwrap();
            let window = ReferenceWindow::ALL;
            read.mcp_uses(
                pin,
                &fixture.target,
                &documents,
                &native,
                window,
                &mut || Ok(()),
            )
        };
        let count = |pin| {
            let found = uses(pin).unwrap();
            (found.total, found.older)
        };
        assert_eq!(count(fixture.pin), (1, 0));
        let head = fixture.advance();
        assert_eq!(count(head), (1, 1), "the using file didn't change");
        fs::write(
            fixture._root.path().join(PATH),
            format!("{}// changed\n", fixture.source_text()),
        )
        .unwrap();
        let changed = fixture.serve(head);
        assert_eq!(count(changed), (0, 0), "the using file changed");
        let broken = |pin, message: &str| {
            let error = uses(pin).unwrap_err();
            assert!(error.is::<SelectedIntegrity>(), "{error:#}");
            assert!(error.to_string().contains(message), "{error:#}");
        };
        fixture.edit(&format!(
            "DELETE FROM semantic_projection_documents
             WHERE revision_id='{}' AND producer_id='rust-analyzer' AND path='{PATH}'",
            semantic_pin_key(changed),
        ));
        broken(changed, "source projection document disposition missing");
        assert_eq!(count(head), (1, 1));
        fixture.edit("PRAGMA foreign_keys=OFF; DELETE FROM semantic_coverage_freshness;");
        broken(head, "use without its freshness");
    }

    /// #2088: the lookup of an earlier use stops when its request does. Without the revision that
    /// imported the evidence, there is no use to find.
    #[test]
    fn the_lookup_of_a_use_left_out_can_be_stopped() {
        let fixture = ReferenceFixture::split();
        let native = fixture.native();
        fixture.edit(EVERY_REFERENCE_A_USE);
        let documents = BTreeSet::from([(*fixture.caller.document).clone()]);
        let text = format!("{}// changed\n", fixture.source_text());
        fs::write(fixture._root.path().join(PATH), text).unwrap();
        let changed = fixture.serve(fixture.pin);
        // The answer, or the error of the check with this number.
        let stopped_at = |stop: usize| {
            let read = fixture.store.evidence_response().unwrap();
            let mut checks = 0;
            let found = read.mcp_uses(
                changed,
                &fixture.target,
                &documents,
                &native,
                ReferenceWindow::ALL,
                &mut || {
                    checks += 1;
                    anyhow::ensure!(checks != stop, "stopped");
                    Ok(())
                },
            );
            (found.map(|found| found.left_out), checks)
        };
        let (found, checks) = stopped_at(0);
        assert!(found.unwrap());
        // The lookup has two checks of its own, for the use and for the call in its function. The
        // last check of all comes after it.
        let others = checks - 2;
        for stop in others..checks {
            let (stopped, made) = stopped_at(stop);
            assert_eq!(stopped.unwrap_err().to_string(), "stopped");
            assert_eq!(made, stop, "nothing is read after the check that failed");
        }
        fixture.edit(&format!(
            "DELETE FROM semantic_revision_raw_selections WHERE revision_id<>'{}'",
            semantic_pin_key(changed)
        ));
        let (found, without) = stopped_at(0);
        assert!(!found.unwrap());
        assert_eq!(without, others);
    }

    /// #2046: a file whose disposition is missing is an error even if its evidence was cut short
    /// or is stale and has no use of the target, not only a file that wasn't checked.
    #[test]
    fn a_file_without_its_disposition_never_only_counts_as_unchecked() {
        let fixture = ReferenceFixture::split();
        let native = fixture.native();
        let head = fixture.advance();
        let documents = BTreeSet::from([(*fixture.caller.document).clone()]);
        let uses = || {
            let read = fixture.store.evidence_response().unwrap();
            let window = ReferenceWindow::ALL;
            read.mcp_uses(
                head,
                &fixture.target,
                &documents,
                &native,
                window,
                &mut || Ok(()),
            )
        };
        let count = || {
            let found = uses().unwrap();
            (found.total, found.unchecked_files)
        };
        let row = format!(
            "'{}','rust-analyzer','rust','{PATH}'",
            semantic_pin_key(head)
        );
        let reasons = |capped: u8, omitted: u8| {
            format!(
                "DELETE FROM semantic_coverage_reasons;
                 INSERT INTO semantic_coverage_reasons
                   SELECT payload_id,NULL,0,0,0,0,{capped},{omitted},0 FROM semantic_payloads;"
            )
        };
        fixture.edit(&reasons(0, 0));
        assert_eq!(count(), (0, 0), "a checked file without a use");
        for (what, edit) in [
            ("capped", reasons(1, 0)),
            ("omitted", reasons(0, 1)),
            (
                "stale",
                reasons(0, 0) + "UPDATE semantic_coverage_freshness SET freshness='stale';",
            ),
        ] {
            fixture.edit(&edit);
            assert_eq!(count(), (0, 1), "{what}");
            fixture.edit(&format!(
                "DELETE FROM semantic_projection_documents
                 WHERE (revision_id,producer_id,language,path)=({row});"
            ));
            let error = uses().unwrap_err();
            assert!(error.is::<SelectedIntegrity>(), "{what}: {error:#}");
            let missing = "source projection document disposition missing";
            assert!(error.to_string().contains(missing), "{what}: {error:#}");
            fixture.edit(&format!(
                "INSERT INTO semantic_projection_documents VALUES({row},0);"
            ));
        }
    }

    #[test]
    fn missing_current_reference_target_returns_selected_integrity() {
        for missing_document in [false, true] {
            let fixture = ReferenceFixture::split();
            assert_eq!(
                fixture
                    .relation(
                        fixture.pin,
                        GraphDirection::Callees,
                        &[&fixture.caller],
                        &McpReferenceScope::default(),
                    )
                    .groups[0]
                    .len(),
                1
            );
            // Break only the stored fact's endpoint, not the admitted native manifest.
            if missing_document {
                fixture.edit(
                    "UPDATE semantic_producer_references SET target_path='src/missing.rs',
                     body=json_set(body,'$.targetDocument.path','src/missing.rs')",
                );
            } else {
                fixture.edit(
                    "UPDATE semantic_producer_references SET target_id=zeroblob(16),
                     body=json_set(body,'$.targetSyntaxId','sid:v1:00000000000000000000000000000000')",
                );
            }
            let read = fixture.store.evidence_response().unwrap();
            let directional = read
                .mcp_producer_references(
                    fixture.pin,
                    None,
                    GraphDirection::Callees,
                    &[&fixture.caller],
                    &McpReferenceScope::default(),
                    &mut || Ok(()),
                )
                .err()
                .unwrap();
            let architecture = read
                .architecture_producer_references(
                    fixture.pin,
                    Default::default(),
                    |_, _| true,
                    &mut || Ok(()),
                )
                .err()
                .unwrap();
            for error in [directional, architecture] {
                assert!(
                    error.downcast_ref::<SelectedIntegrity>().is_some(),
                    "{error:#}"
                );
                assert!(
                    error
                        .to_string()
                        .contains("selected producer reference target absent")
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod explore_semantic_tests {
    use super::*;
    use crate::{native_ids, semantic_records as s};
    use std::sync::{Arc, atomic::AtomicBool};

    pub(crate) const PRODUCER: &str = "semantic.native-facts";

    /// A real selected publication, shared with the retained-projection regression.
    pub(crate) struct PublishedFixture {
        _state: tempfile::TempDir,
        _root: tempfile::TempDir,
        pub store: Store,
        pub native: crate::native_records::Artifact,
        pub pin: IndexPin,
    }

    impl PublishedFixture {
        /// Sets the freshness of what `path`'s bindings say.
        pub fn set_freshness(&self, path: &str, freshness: &str) {
            let changed = self
                .store
                .cache_write()
                .unwrap()
                .execute(
                    "UPDATE semantic_coverage_freshness SET freshness=?1 WHERE tuple_id IN (SELECT tuple_id FROM semantic_coverage WHERE path=?2)",
                    [freshness, path],
                )
                .unwrap();
            assert!(changed >= 1, "{path}: {freshness}");
        }

        pub fn new(files: &[(&str, &str)], call_targets: &[(&str, &str)]) -> Self {
            let state = tempfile::tempdir().unwrap();
            let root = tempfile::tempdir().unwrap();
            for (path, text) in files {
                let path = root.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            let store = Store::open_for_tests(state.path(), root.path()).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let (graph, native, capture) = crate::indexer::index_workspace_bundle(
                &crate::model::IndexOptions::new(root.path().to_owned()),
                store.root_id(),
                &cancel,
                |_| {},
            )
            .unwrap();
            let (toolchain, config, dependency) = crate::native_evidence::captured_components(
                &capture,
                &native.producer.executable_hash,
            )
            .unwrap();
            let producer = s::Producer {
                id: PRODUCER.into(),
                version: "v1".into(),
                executable_hash: native_ids::digest(b"", b"native-facts-executable"),
                kind: s::SemanticKind::Semantic,
                languages: vec![s::Language::Rust],
                position_encoding: s::PositionEncoding::Utf8,
            };
            let manifest: Vec<_> = native
                .revision
                .documents
                .iter()
                .map(|doc| serde_json::json!({"document":doc.key,"contentHash":doc.content_hash}))
                .collect();
            let basis = s::SemanticBasis {
                producer_id: producer.id.clone(),
                producer_version: producer.version.clone(),
                producer_hash: producer.executable_hash.clone(),
                artifact_hash: native_ids::digest(b"", b"native-facts-artifact"),
                language: s::Language::Rust,
                source_set_id: native.source_set.id.clone(),
                revision_id: native.revision.id.clone(),
                source_manifest_hash: native_ids::digest(
                    b"",
                    &native_ids::canonical(&serde_json::json!(manifest)),
                ),
                toolchain_hash: native.revision.toolchain_hash.clone(),
                config_hash: native.revision.config_hash.clone(),
                dependency_hash: native.revision.dependency_hash.clone(),
                lookup_dependencies: vec![],
            };
            let proof = |id: String, document: &crate::native_records::DocumentKey, kind| {
                let source = native
                    .revision
                    .documents
                    .iter()
                    .find(|doc| &doc.key == document)
                    .unwrap();
                s::Provenance {
                    id,
                    producer_id: producer.id.clone(),
                    document: document.clone(),
                    revision_id: native.revision.id.clone(),
                    content_hash: source.content_hash.clone(),
                    evidence_kind: kind,
                    basis: Some(basis.clone()),
                    freshness: s::Freshness::Fresh,
                    derived_from: None,
                }
            };
            let target = |declaration: &crate::native_records::Declaration| s::Target::Internal {
                syntax_id: declaration.syntax_id.clone(),
                document: (*declaration.document).clone(),
                revision_id: native.revision.id.clone(),
            };
            let join = |document: &crate::native_records::DocumentKey, range, kind, id| {
                let source = native
                    .revision
                    .documents
                    .iter()
                    .find(|doc| &doc.key == document)
                    .unwrap();
                s::Join {
                    anchor: s::MeasuredAnchor {
                        document: document.clone(),
                        revision_id: native.revision.id.clone(),
                        content_hash: source.content_hash.clone(),
                        range,
                        kind,
                    },
                    status: s::JoinStatus::Exact,
                    candidate_ids: vec![id],
                    diagnostic: None,
                }
            };
            let mut semantic = s::SemanticPublication {
                producers: vec![producer.clone()],
                coverage: vec![],
                provenance: vec![],
                symbols: vec![],
                declaration_bindings: vec![],
                references: vec![],
                call_bindings: vec![],
                type_relationships: vec![],
            };
            for (ordinal, declaration) in native
                .declarations
                .iter()
                .filter(|declaration| declaration.name_range.is_some())
                .enumerate()
            {
                let id = format!("native-facts-declaration-{ordinal}");
                let key = s::SymbolKey {
                    scheme: s::SymbolScheme::Scip,
                    symbol: format!(
                        "native-facts {} {}",
                        declaration.document.path, declaration.syntax_id
                    ),
                    scope: s::SymbolScope::Global,
                    document: None,
                };
                semantic.provenance.push(proof(
                    id.clone(),
                    &declaration.document,
                    s::EvidenceKind::DeclarationBinding,
                ));
                semantic.symbols.push(s::Symbol {
                    key: key.clone(),
                    display_name: declaration.name.clone(),
                    declarations: vec![target(declaration)],
                    provenance_id: id.clone(),
                });
                semantic.declaration_bindings.push(s::DeclarationBinding {
                    syntax_id: Some(declaration.syntax_id.clone()),
                    symbols: vec![key],
                    join: join(
                        &declaration.document,
                        declaration.name_range.clone().unwrap(),
                        s::JoinKind::DeclarationName,
                        declaration.syntax_id.clone(),
                    ),
                    provenance_id: id,
                });
            }
            for (ordinal, call) in native.calls.iter().enumerate() {
                let Some((_, destination)) = call_targets
                    .iter()
                    .find(|(path, _)| *path == call.document.path)
                else {
                    continue;
                };
                // `external:<symbol>` binds the call to an external symbol (#1638).
                // #1783: `ambiguous:<path>|<path>` leaves the call between two targets, and
                // `dispatch:<path>` binds it to a target that dispatches.
                let named = |path: &str| {
                    let declaration = native
                        .declarations
                        .iter()
                        .find(|declaration| {
                            declaration.document.path == path
                                && declaration.name.as_deref() == Some("Target")
                        })
                        .unwrap();
                    target(declaration)
                };
                let mut candidates = Vec::new();
                let (resolution, declared_target, dispatch) =
                    if let Some(symbol) = destination.strip_prefix("external:") {
                        (
                            s::Resolution::External,
                            Some(s::Target::External {
                                symbol: s::SymbolKey {
                                    scheme: s::SymbolScheme::Scip,
                                    symbol: symbol.to_owned(),
                                    scope: s::SymbolScope::Global,
                                    document: None,
                                },
                            }),
                            s::Dispatch::Unknown,
                        )
                    } else if let Some(paths) = destination.strip_prefix("ambiguous:") {
                        candidates = paths.split('|').map(named).collect();
                        candidates.sort_by_key(|target| {
                            native_ids::canonical(&serde_json::to_value(target).unwrap())
                        });
                        (s::Resolution::Ambiguous, None, s::Dispatch::Unknown)
                    } else if let Some(path) = destination.strip_prefix("dispatch:") {
                        (
                            s::Resolution::Resolved,
                            Some(named(path)),
                            s::Dispatch::Virtual,
                        )
                    } else {
                        (
                            s::Resolution::Resolved,
                            Some(named(destination)),
                            s::Dispatch::Direct,
                        )
                    };
                let id = format!("native-facts-call-{ordinal}");
                semantic.provenance.push(proof(
                    id.clone(),
                    &call.document,
                    s::EvidenceKind::SemanticReference,
                ));
                semantic.call_bindings.push(s::CallBinding {
                    call_id: Some(call.id.clone()),
                    join: join(
                        &call.document,
                        call.callee_range.clone().unwrap(),
                        s::JoinKind::Callee,
                        call.id.clone(),
                    ),
                    resolution,
                    stale_target: matches!(declared_target, Some(s::Target::Internal { .. }))
                        .then_some(false),
                    declared_target,
                    candidates,
                    dispatch,
                    possible_dispatch: vec![],
                    possible_dispatch_complete: false,
                    provenance_id: id,
                });
            }
            for doc in &native.revision.documents {
                let mut observed = vec![s::Role::Definition];
                if call_targets.iter().any(|(path, _)| *path == doc.key.path) {
                    observed.push(s::Role::Call);
                }
                semantic.coverage.push(s::Coverage {
                    producer_id: producer.id.clone(),
                    language: s::Language::Rust,
                    source_set_id: doc.key.source_set_id.clone(),
                    document_path: doc.key.path.clone(),
                    revision_id: native.revision.id.clone(),
                    requested: true,
                    selected: true,
                    state: s::CoverageState::Complete,
                    supported_roles: vec![s::Role::Definition, s::Role::Call],
                    observed_roles: observed,
                    diagnostic: None,
                    reasons: None,
                });
            }
            let captured = s::CapturedComponents {
                producer_executables: BTreeMap::from([(
                    producer.id.clone(),
                    b"native-facts-executable".to_vec(),
                )]),
                artifacts: BTreeMap::from([(
                    (producer.id.clone(), basis.artifact_hash.clone()),
                    b"native-facts-artifact".to_vec(),
                )]),
                sources: native
                    .revision
                    .documents
                    .iter()
                    .map(|doc| {
                        (
                            doc.key.clone(),
                            std::fs::read(root.path().join(&doc.key.path)).unwrap(),
                        )
                    })
                    .collect(),
                captured_revision: native.revision.clone(),
                native_toolchain: toolchain.clone(),
                native_config: config.clone(),
                native_dependencies: dependency.clone(),
                requested_producers: vec![producer],
                toolchain: native_ids::canonical(&toolchain),
                config: native_ids::canonical(&serde_json::json!(config)),
                dependency: native_ids::canonical(&serde_json::json!(dependency)),
                native_extraction_components: BTreeMap::new(),
            };
            crate::semantic_evidence::validate_evidence(&semantic, &native, &captured).unwrap();
            let pin = {
                let writer = store.writer().unwrap();
                store
                    .publish_native_semantic(
                        &graph,
                        &capture,
                        &native,
                        &semantic,
                        &captured,
                        &writer,
                        store.index_baseline().unwrap(),
                        &cancel,
                    )
                    .unwrap()
            };
            Self {
                _state: state,
                _root: root,
                store,
                native,
                pin,
            }
        }

        pub fn declaration(&self, path: &str, name: &str) -> &crate::native_records::Declaration {
            self.native
                .declarations
                .iter()
                .find(|declaration| {
                    declaration.document.path == path && declaration.name.as_deref() == Some(name)
                })
                .unwrap()
        }

        /// Fixture-only corruption (#1701): leave the selected declaration facts naming
        /// `syntax_id` with a missing proof row, through Store's cached writer, as a damaged
        /// index would hold them. `mixed` keeps the existing proof and adds a second
        /// declaration binding whose proof row is absent; otherwise the existing proof row is
        /// dropped. Returns how many rows changed.
        pub fn dangle_declaration_proof(&self, syntax_id: &str, mixed: bool) -> usize {
            let _writer = self.store.writer().unwrap();
            let db = self.store.cache_write().unwrap();
            db.pragma_update(None, "foreign_keys", "OFF").unwrap();
            let sql = if mixed {
                "INSERT INTO semantic_declaration_bindings(payload_id,ordinal,syntax_id,provenance_ordinal,join_document_language,join_document_path,join_native_revision_id,join_content_hash,join_start,join_end,join_kind,join_status,join_diagnostic) SELECT payload_id,(SELECT max(b.ordinal)+1 FROM semantic_declaration_bindings b WHERE b.payload_id=d.payload_id),syntax_id,(SELECT max(p.ordinal)+1000 FROM semantic_provenance p WHERE p.payload_id=d.payload_id),join_document_language,join_document_path,join_native_revision_id,join_content_hash,join_start,join_end,join_kind,join_status,join_diagnostic FROM semantic_declaration_bindings d WHERE syntax_id=?1"
            } else {
                "DELETE FROM semantic_provenance WHERE (payload_id,ordinal) IN (SELECT payload_id,provenance_ordinal FROM semantic_declaration_bindings WHERE syntax_id=?1)"
            };
            let changed = db
                .execute(sql, [id_codec::encode_sid(syntax_id).unwrap()])
                .unwrap();
            db.pragma_update(None, "foreign_keys", "ON").unwrap();
            changed
        }

        pub fn advance_native(&mut self) {
            std::fs::write(
                self._root.path().join("unrelated.rs"),
                "fn Unrelated() {}\n",
            )
            .unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let (graph, native, capture) = crate::indexer::index_workspace_bundle(
                &crate::model::IndexOptions::new(self._root.path().to_owned()),
                self.store.root_id(),
                &cancel,
                |_| {},
            )
            .unwrap();
            assert_ne!(native.revision.id, self.native.revision.id);
            self.pin = {
                let writer = self.store.writer().unwrap();
                self.store
                    .publish_native(&graph, &capture, &native, &writer, self.pin, &cancel)
                    .unwrap()
            };
            self.native = native;
        }
    }

    #[test]
    fn explore_native_scoped_relation_records_published_ranked_exclusions() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("defs/other.rs", "fn Target() {}\n"),
                ("excluded/first.rs", "fn Outside() { Target(); }\n"),
                ("src/a_keep.rs", "fn A() { Target(); }\n"),
                ("src/b_else.rs", "fn B() { Target(); }\n"),
                ("src/c_keep.rs", "fn C() { Target(); }\n"),
                ("src/d_else.rs", "fn D() { Target(); }\n"),
                ("src/e_keep.rs", "fn E() { Target(); }\n"),
                ("src/f_else.rs", "fn F() { Target(); }\n"),
            ],
            &[
                ("excluded/first.rs", "defs/other.rs"),
                ("src/a_keep.rs", "defs/target.rs"),
                ("src/b_else.rs", "defs/other.rs"),
                ("src/c_keep.rs", "defs/target.rs"),
                ("src/d_else.rs", "defs/other.rs"),
                ("src/e_keep.rs", "defs/target.rs"),
                ("src/f_else.rs", "defs/other.rs"),
            ],
        );
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let sources = read
            .mcp_native_documents(Some(fixture.pin), &mut || Ok(()))
            .unwrap()
            .into_iter()
            .filter(|document| document.path.starts_with("src/"))
            .collect();
        let scoped = read
            .mcp_native_incoming(
                &root.syntax_id,
                Some(fixture.pin),
                Some(PRODUCER),
                Some(&sources),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            scoped
                .relation
                .calls
                .iter()
                .map(|call| call.call.document.path.as_str())
                .collect::<Vec<_>>(),
            ["src/a_keep.rs", "src/c_keep.rs", "src/e_keep.rs"]
        );
        assert_eq!(scoped.relation.same_name_declarations, 2);
        assert_eq!(scoped.relation.scope[1], [6, 6, 0, 0, 0]);
        assert!(!scoped.relation.has_more);
        assert_eq!(scoped.relation.bound_elsewhere_omitted, 3);
        let all = read
            .mcp_native_incoming(
                &root.syntax_id,
                Some(fixture.pin),
                Some(PRODUCER),
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(all.relation.bound_elsewhere_omitted, 4);
    }

    /// #2143: a call's target is looked for in the file that its binding names, never by a walk
    /// through every file. It is where such a walk finds it, for callers bound to each of two
    /// targets. A target that the named file doesn't declare is not found.
    #[test]
    fn targets_are_looked_for_in_the_file_their_binding_names() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("defs/other.rs", "fn Target() {}\n"),
                ("src/a_here.rs", "fn A() { Target(); }\n"),
                ("src/b_else.rs", "fn B() { Target(); }\n"),
                ("src/c_unbound.rs", "fn C() { Target(); }\n"),
                ("src/d_here.rs", "fn D() { Target(); }\n"),
                ("src/e_else.rs", "fn E() { Target(); }\n"),
            ],
            &[
                ("src/a_here.rs", "defs/target.rs"),
                ("src/b_else.rs", "defs/other.rs"),
                ("src/d_here.rs", "defs/target.rs"),
                ("src/e_else.rs", "defs/other.rs"),
            ],
        );
        let read = fixture.store.evidence_response().unwrap();
        let selected = read.selected(None).unwrap();
        let reader = || {
            crate::store::semantic_display::SemanticCalls::new(&read.db, &selected, Some(PRODUCER))
                .unwrap()
        };
        let call = |path: &str| {
            let mut calls = fixture.native.calls.iter();
            calls.find(|call| call.document.path == path).unwrap()
        };
        // The binding, checked against a walk through every file.
        let direct = |path: &str| {
            let bound = reader().call(call(path)).unwrap();
            if let Some(target) = bound.as_ref().and_then(|bound| bound.target_id.as_deref()) {
                let scope = crate::store::v8_owner_scope_for(&read.db, target, &selected)
                    .unwrap()
                    .unwrap();
                let Some(crate::semantic_records::Target::Internal { document, .. }) =
                    &bound.as_ref().unwrap().binding.declared_target
                else {
                    panic!("{bound:?}");
                };
                assert_eq!(&scope.key, document);
            }
            bound
        };
        let target = |path: &str| direct(path).and_then(|bound| bound.target_id);
        let here = fixture.declaration("defs/target.rs", "Target");
        let other = fixture.declaration("defs/other.rs", "Target");
        assert_eq!(target("src/a_here.rs").as_ref(), Some(&here.syntax_id));
        assert_eq!(target("src/b_else.rs").as_ref(), Some(&other.syntax_id));
        assert_eq!(target("src/c_unbound.rs"), None);

        let mut shared = reader();
        crate::store::take_owner_walks_for_tests();
        let read_shared = fixture
            .native
            .calls
            .iter()
            .map(|call| (call.document.path.as_str(), shared.call(call).unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(read_shared.len(), 5);
        // Nor does it walk to tell whether a `new` call's target is a property.
        for (_, bound) in &read_shared {
            if let Some(bound) = bound {
                assert!(!read.names_a_property(bound, &selected).unwrap());
            }
        }
        assert_eq!(crate::store::take_owner_walks_for_tests(), 0);
        let declares = |id: &str, path: &str| {
            let mut document = here.document.as_ref().clone();
            document.path = path.into();
            crate::store::v8_declares(&read.db, id, &document, &selected).unwrap()
        };
        assert!(declares(&here.syntax_id, "defs/target.rs"));
        assert!(!declares(&here.syntax_id, "defs/other.rs"));
        assert!(!declares(&here.syntax_id, "defs/gone.rs"));
        let plan = format!("EXPLAIN QUERY PLAN {}", crate::store::DECLARES);
        let mut plan = read.db.prepare(&plan).unwrap();
        let plan = plan
            .query_map([""; 5], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        for by in [
            "(revision_id=? AND language=? AND path=?)",
            "(vid=? AND syntax_id=?)",
        ] {
            assert!(plan.iter().any(|step| step.contains(by)), "{plan:?}");
        }
        for (path, bound) in &read_shared {
            assert_eq!(
                format!("{bound:?}"),
                format!("{:?}", direct(path)),
                "{path}"
            );
        }

        // The scan leaves out the callers bound to the other declaration; it keeps the rest
        // with their own bindings.
        crate::store::take_owner_walks_for_tests();
        let mut facts = read
            .mcp_native_incoming(
                &here.syntax_id,
                Some(fixture.pin),
                Some(PRODUCER),
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(facts.relation.bound_elsewhere_omitted, 2);
        // Only the read's own subject.
        assert_eq!(crate::store::take_owner_walks_for_tests(), 1);
        let semantic = read
            .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
            .unwrap();
        let kept = facts.relation.calls.iter().zip(&semantic.calls);
        let mut paths = Vec::new();
        for (row, bound) in kept {
            let path = row.call.document.path.as_str();
            assert_eq!(
                format!("{bound:?}"),
                format!("{:?}", direct(path)),
                "{path}"
            );
            paths.push(path);
        }
        assert_eq!(
            paths,
            ["src/a_here.rs", "src/d_here.rs", "src/c_unbound.rs"],
            "the proven callers come first (#1972)"
        );
        // The bindings go with one relation, once.
        assert!(
            read.mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
                .is_err()
        );
    }

    /// How many SQLite instructions `read` runs on `db`.
    fn instructions(db: &rusqlite::Connection, read: impl FnOnce()) -> usize {
        use std::cell::Cell;
        unsafe extern "C" fn count(ran: *mut std::ffi::c_void) -> libc::c_int {
            // SAFETY: `ran` below outlives its registration.
            let ran = unsafe { &*(ran as *const Cell<usize>) };
            ran.set(ran.get() + 1);
            0
        }
        let ran = Cell::new(0_usize);
        let counter = std::ptr::from_ref(&ran).cast_mut().cast();
        /// Removes the handler, also when `read` panics.
        struct Registered<'a>(&'a rusqlite::Connection);
        impl Drop for Registered<'_> {
            fn drop(&mut self) {
                // SAFETY: only this thread uses the connection.
                unsafe {
                    rusqlite::ffi::sqlite3_progress_handler(
                        self.0.handle(),
                        0,
                        None,
                        std::ptr::null_mut(),
                    );
                }
            }
        }
        // SAFETY: only this thread uses the connection, and `Registered` ends the registration
        // before `ran` goes.
        unsafe {
            rusqlite::ffi::sqlite3_progress_handler(db.handle(), 1, Some(count), counter);
        }
        let registered = Registered(db);
        read();
        drop(registered);
        ran.get()
    }

    /// #2065: reading the evidence of a caller takes as much work in a revision of many files as
    /// in one of a few.
    #[test]
    fn a_callers_evidence_takes_the_same_work_among_more_files() {
        let work = |others: usize| {
            let mut files = vec![
                ("defs/target.rs".to_owned(), "fn Target() {}\n"),
                ("src/first.rs".to_owned(), "fn A() { Target(); }\n"),
                ("src/second.rs".to_owned(), "fn B() { Target(); }\n"),
            ];
            files.extend((0..others).map(|n| (format!("src/other_{n}.rs"), "fn O() {}\n")));
            let files: Vec<_> = files.iter().map(|(path, text)| (&**path, *text)).collect();
            let fixture = PublishedFixture::new(
                &files,
                &[
                    ("src/first.rs", "defs/target.rs"),
                    ("src/second.rs", "defs/target.rs"),
                ],
            );
            let read = fixture.store.evidence_response().unwrap();
            let selected = read.selected(None).unwrap();
            let mut reader = crate::store::semantic_display::SemanticCalls::new(
                &read.db,
                &selected,
                Some(PRODUCER),
            )
            .unwrap();
            let [first, second] = &fixture.native.calls[..] else {
                panic!("two calls");
            };
            // The first call also finds the target, once for all of its callers (#1822).
            reader.call(first).unwrap();
            instructions(&read.db, || {
                assert!(reader.call(second).unwrap().unwrap().target_id.is_some());
            })
        };
        assert_eq!(work(4), work(60));
    }

    /// #2065: finding the declarations a call's name may mean takes as much work in a revision of
    /// many files as in one of a few, and finds all of them.
    #[test]
    fn a_calls_name_hints_take_the_same_work_among_more_files() {
        let work = |others: usize| {
            let mut files = vec![
                ("defs/one.rs".to_owned(), "fn Target() {}\n"),
                ("defs/two.rs".to_owned(), "fn Target() {}\nfn Two() {}\n"),
                ("src/caller.rs".to_owned(), "fn A() { Target(); }\n"),
            ];
            files.extend((0..others).map(|n| (format!("src/other_{n}.rs"), "fn O() {}\n")));
            let files: Vec<_> = files.iter().map(|(path, text)| (&**path, *text)).collect();
            let fixture = PublishedFixture::new(&files, &[("src/caller.rs", "defs/one.rs")]);
            let read = fixture.store.evidence_response().unwrap();
            let selected = read.selected(None).unwrap();
            let call = &fixture.native.calls[0];
            let rows = |sql: &str| {
                let mut rows: Vec<(String, i64)> = read
                    .db
                    .prepare(sql)
                    .unwrap()
                    .query_map(
                        params![
                            selected.key,
                            call.document.source_set_id,
                            call.document.language,
                            "Target"
                        ],
                        |row| Ok((row.get(4)?, row.get(5)?)),
                    )
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                rows.sort();
                rows
            };
            let mut found = Vec::new();
            let ran = instructions(&read.db, || found = rows(OUTGOING_HINTS));
            assert_eq!(
                found,
                [("defs/one.rs".to_owned(), 0), ("defs/two.rs".to_owned(), 0)]
            );
            assert_eq!(found, rows(&OUTGOING_HINTS.replace("CROSS JOIN", "JOIN")));
            ran
        };
        assert_eq!(work(4), work(60));
    }

    /// #2065: what a file's evidence says as a whole is read once for the calls in a row there,
    /// and never used for another file.
    #[test]
    fn calls_in_a_row_read_their_files_evidence_once() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                (
                    "src/a.rs",
                    "fn A() { Target(); }\nfn B() { Target(); }\nfn C() { Target(); }\n",
                ),
                ("src/d.rs", "fn D() { Target(); }\n"),
            ],
            &[
                ("src/a.rs", "defs/target.rs"),
                ("src/d.rs", "defs/target.rs"),
            ],
        );
        fixture.set_freshness("src/d.rs", "possiblyStale");
        let read = fixture.store.evidence_response().unwrap();
        let selected = read.selected(None).unwrap();
        let reader = || {
            crate::store::semantic_display::SemanticCalls::new(&read.db, &selected, Some(PRODUCER))
                .unwrap()
        };
        let calls = |path: &str| {
            let calls = fixture.native.calls.iter();
            calls
                .filter(|call| call.document.path == path)
                .collect::<Vec<_>>()
        };
        let (three, one) = (calls("src/a.rs"), calls("src/d.rs"));
        let ([a, b, c], [d]) = (&three[..], &one[..]) else {
            panic!("three calls and one");
        };
        let mut shared = reader();
        let mut work = Vec::new();
        for call in [a, b, d, c] {
            let mut bound = None;
            work.push(instructions(&read.db, || {
                bound = shared.call(call).unwrap()
            }));
            assert_eq!(
                format!("{bound:?}"),
                format!("{:?}", reader().call(call).unwrap())
            );
        }
        // `c` comes after another file, so its file is read again.
        assert!(work[1] * 2 < work[3], "{work:?}");
    }

    /// #1638: the external-target shortcut keeps the per-call reader's typed corruption
    /// checks. A damaged stored scheme, a negative join range, a proof whose raw-proof link is
    /// broken, a gap in the basis's lookup-dependency ordinals or in the tuple's coverage-role
    /// ordinals, or a missing freshness row for the proof's basis fails the default scan as
    /// typed corruption (rebuild) before the shortcut omits anything (the fast-path counter and
    /// its test-support re-read never run), instead of becoming an omitted caller.
    #[cfg(feature = "test-support")]
    #[test]
    fn incoming_external_shortcut_rejects_corrupt_rows_typed() {
        for (fault, corrupt) in [
            (
                "bad scheme",
                // The table name is split so the call-bindings reader guard counts readers only.
                concat!(
                    "UPDATE semantic_",
                    "call_bindings SET declared_external_scheme='bogus' WHERE declared_kind='external'"
                ),
            ),
            (
                "missing raw-proof link",
                concat!(
                    "UPDATE semantic_provenance SET capture_id=987654 WHERE (payload_id,ordinal) IN ",
                    "(SELECT payload_id,provenance_ordinal FROM semantic_",
                    "call_bindings WHERE declared_kind='external')"
                ),
            ),
            (
                "negative join range",
                concat!(
                    "UPDATE semantic_",
                    "call_bindings SET join_start=-5 WHERE declared_kind='external'"
                ),
            ),
            (
                "lookup-dependency ordinal gap",
                "INSERT INTO semantic_basis_lookup_dependencies(basis_id,ordinal,lookup_key) SELECT basis_id,3,'gap' FROM semantic_basis WHERE payload_id IN (SELECT payload_id FROM semantic_coverage WHERE path='src/b_ext.rs')",
            ),
            (
                "coverage-role ordinal gap",
                "UPDATE semantic_coverage_roles SET ordinal=ordinal+5 WHERE payload_id IN (SELECT payload_id FROM semantic_coverage WHERE path='src/b_ext.rs') OR tuple_id IN (SELECT tuple_id FROM semantic_coverage WHERE path='src/b_ext.rs')",
            ),
            (
                "missing freshness",
                "DELETE FROM semantic_coverage_freshness WHERE tuple_id IN (SELECT tuple_id FROM semantic_coverage WHERE path='src/b_ext.rs')",
            ),
        ] {
            let fixture = PublishedFixture::new(
                &[
                    ("defs/target.rs", "fn Target() {}\n"),
                    ("src/a_keep.rs", "fn A() { Target(); }\n"),
                    ("src/b_ext.rs", "fn B() { Target(); }\n"),
                ],
                &[
                    ("src/a_keep.rs", "defs/target.rs"),
                    (
                        "src/b_ext.rs",
                        "external:rust-analyzer cargo std 1.0.0 Target().",
                    ),
                ],
            );
            {
                let db = fixture.store.cache_write().unwrap();
                // On-disk damage: the schema's checks and keys would refuse to write it.
                db.pragma_update(None, "foreign_keys", "OFF").unwrap();
                db.pragma_update(None, "ignore_check_constraints", "ON")
                    .unwrap();
                assert!(db.execute(corrupt, []).unwrap() >= 1, "{fault}");
                db.pragma_update(None, "ignore_check_constraints", "OFF")
                    .unwrap();
                db.pragma_update(None, "foreign_keys", "ON").unwrap();
            }
            let read = fixture.store.evidence_response().unwrap();
            let root = fixture.declaration("defs/target.rs", "Target");
            EvidenceResponse::take_incoming_external_fast_for_tests();
            let error = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    Some(PRODUCER),
                    None,
                    &mut || Ok(()),
                )
                .err()
                .unwrap_or_else(|| panic!("{fault}: corruption read as an omission"));
            // Typed corruption, which schedules a rebuild: `SelectedIntegrity`, or the typed
            // conversion failure the reader's row decoder raises for a bad stored target.
            assert_eq!(
                super::super::recovery_class(&error),
                super::super::RecoveryClass::Rebuild,
                "{fault}: {error:#}"
            );
            assert!(
                format!("{error:#}").contains("incompatible_index"),
                "{fault}: {error:#}"
            );
            assert_eq!(
                EvidenceResponse::take_incoming_external_fast_for_tests(),
                0,
                "{fault}: the shortcut itself must reject the row"
            );
        }
    }

    /// #1783 (owner answer 6): a stale or possibly stale external binding proves nothing, so
    /// the shortcut doesn't leave its caller out: the caller is listed, and the per-call reader
    /// labels it `pointsElsewhere`, not proven bound elsewhere.
    #[cfg(feature = "test-support")]
    #[test]
    fn incoming_external_shortcut_leaves_stale_bindings_to_the_reader() {
        use super::super::semantic_display::{BindingMatch, CallOf};
        for freshness in ["stale", "possiblyStale"] {
            let fixture = PublishedFixture::new(
                &[
                    ("defs/target.rs", "fn Target() {}\n"),
                    ("src/a_keep.rs", "fn A() { Target(); }\n"),
                    ("src/b_ext.rs", "fn B() { Target(); }\n"),
                ],
                &[
                    ("src/a_keep.rs", "defs/target.rs"),
                    (
                        "src/b_ext.rs",
                        "external:rust-analyzer cargo std 1.0.0 Target().",
                    ),
                ],
            );
            fixture.set_freshness("src/b_ext.rs", freshness);
            let read = fixture.store.evidence_response().unwrap();
            let root = fixture.declaration("defs/target.rs", "Target");
            let paths = |found: &McpIncomingWithLines| {
                found
                    .calls
                    .iter()
                    .map(|call| call.call.document.path.clone())
                    .collect::<Vec<_>>()
            };
            EvidenceResponse::take_incoming_external_fast_for_tests();
            let default = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    Some(PRODUCER),
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap()
                .relation;
            assert_eq!(
                EvidenceResponse::take_incoming_external_fast_for_tests(),
                0,
                "{freshness}: the shortcut decides only a proven external caller"
            );
            assert_eq!(
                paths(&default),
                ["src/a_keep.rs", "src/b_ext.rs"],
                "{freshness}"
            );
            assert_eq!(default.points_elsewhere_omitted, 0, "{freshness}");
            assert_eq!(default.bound_elsewhere_omitted, 0, "{freshness}");
            let semantic = read
                .mcp_native_call_semantics(
                    Some(PRODUCER),
                    &root.document,
                    default.calls.iter().map(|call| &call.call),
                    std::iter::empty(),
                    &mut || Ok(()),
                )
                .unwrap();
            let bound = semantic.call(1);
            assert_eq!(
                BindingMatch::of(bound, CallOf::only(&root.syntax_id)),
                BindingMatch::PointsElsewhere,
                "{freshness}"
            );
            assert!(
                bound.is_some_and(
                    |bound| !bound.bound_elsewhere(std::slice::from_ref(&root.syntax_id))
                ),
                "{freshness}"
            );
        }
    }

    /// #1638: a later call in a document whose proof uses a basis the full reader has not yet
    /// decoded for that document is read by the reader before the shortcut decides it. Here the
    /// document's second call is moved to a second basis whose producer hash is not text: the
    /// first call is omitted by the shortcut, then the second fails the scan as typed corruption
    /// (rebuild) before it is omitted.
    #[cfg(feature = "test-support")]
    #[test]
    fn incoming_external_shortcut_reads_each_new_basis_through_the_reader() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a_keep.rs", "fn A() { Target(); }\n"),
                ("src/b_ext.rs", "fn B() { Target(); Target(); }\n"),
            ],
            &[
                ("src/a_keep.rs", "defs/target.rs"),
                (
                    "src/b_ext.rs",
                    "external:rust-analyzer cargo std 1.0.0 Target().",
                ),
            ],
        );
        {
            let db = fixture.store.cache_write().unwrap();
            db.pragma_update(None, "foreign_keys", "OFF").unwrap();
            db.execute_batch(concat!(
                "CREATE TEMP TABLE second AS SELECT * FROM semantic_basis WHERE payload_id=",
                "(SELECT payload_id FROM semantic_coverage WHERE path='src/b_ext.rs');",
                "UPDATE second SET basis_id=(SELECT max(basis_id)+1 FROM semantic_basis),",
                "producer_hash=x'00';",
                "INSERT INTO semantic_basis SELECT * FROM second;",
                "INSERT INTO semantic_coverage_freshness SELECT f.revision_id,f.tuple_id,",
                "(SELECT basis_id FROM second),f.freshness FROM semantic_coverage_freshness f ",
                "WHERE f.basis_id=(SELECT min(basis_id) FROM semantic_basis WHERE payload_id=",
                "(SELECT payload_id FROM second));",
                "UPDATE semantic_provenance SET basis_id=(SELECT basis_id FROM second) ",
                "WHERE payload_id=(SELECT payload_id FROM second) AND ordinal=(SELECT max(ordinal) ",
                "FROM semantic_provenance WHERE payload_id=(SELECT payload_id FROM second) ",
                "AND evidence_kind='semanticReference');",
                "DROP TABLE second;"
            ))
            .unwrap();
            db.pragma_update(None, "foreign_keys", "ON").unwrap();
        }
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        EvidenceResponse::take_incoming_external_fast_for_tests();
        let error = read
            .mcp_native_incoming(
                &root.syntax_id,
                Some(fixture.pin),
                Some(PRODUCER),
                None,
                &mut || Ok(()),
            )
            .err()
            .expect("the second basis is read as an omission");
        assert_eq!(
            super::super::recovery_class(&error),
            super::super::RecoveryClass::Rebuild,
            "{error:#}"
        );
        // Only the document's first call, on the reader-checked basis, was left out by the
        // shortcut; the call on the damaged basis never was.
        assert_eq!(EvidenceResponse::take_incoming_external_fast_for_tests(), 1);
    }

    /// #2065: a list of callers reads each call once and only the callers' declarations, however
    /// many others their files have.
    #[cfg(feature = "test-support")]
    #[test]
    fn incoming_reads_each_call_once_and_only_the_callers_declarations() {
        use super::super::semantic_display::{BindingReads, take_binding_reads_for_tests};
        let read = |unrelated: usize| {
            let more: String = (0..unrelated)
                .map(|n| format!("fn Unrelated{n}(a: i32) {{}}\n"))
                .collect();
            let here = format!("fn A() {{ Target(); Target(); }}\n{more}");
            let there = format!("fn B() {{ Target(); }}\nfn C() {{ Target(); }}\n{more}");
            let fixture = PublishedFixture::new(
                &[
                    ("defs/target.rs", "fn Target() {}\n"),
                    ("defs/other.rs", "fn Target() {}\n"),
                    ("src/a_keep.rs", &here),
                    ("src/b_else.rs", &there),
                ],
                &[
                    ("src/a_keep.rs", "defs/target.rs"),
                    ("src/b_else.rs", "defs/other.rs"),
                ],
            );
            let root = fixture.declaration("defs/target.rs", "Target");
            let read = fixture.store.evidence_response().unwrap();
            take_binding_reads_for_tests();
            super::super::take_declarations_read_for_tests();
            let found = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    Some(PRODUCER),
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap()
                .relation;
            assert_eq!(found.calls.len(), 2);
            assert_eq!(found.bound_elsewhere_omitted, 2);
            (
                take_binding_reads_for_tests(),
                super::super::take_declarations_read_for_tests(),
            )
        };
        let (bindings, declarations) = read(0);
        assert_eq!(
            bindings,
            BindingReads {
                calls: 4,
                external: 4,
                endpoints: 0
            }
        );
        assert_eq!(read(20), (bindings, declarations));
    }

    /// #2065: evidence from an older run proves no caller elsewhere, so an external target there
    /// leaves nobody out, and its rows are not read to find that out. A file is asked once
    /// whether its declarations are still the ones the evidence means.
    #[cfg(feature = "test-support")]
    #[test]
    fn incoming_by_older_evidence_lists_external_callers_and_reads_each_call_once() {
        use super::super::semantic_display::{BindingReads, take_binding_reads_for_tests};
        let mut fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a_keep.rs", "fn A() { Target(); Target(); }\n"),
                ("src/b_ext.rs", "fn B() { Target(); Target(); }\n"),
                ("src/c_keep.rs", "fn C() { Target(); }\n"),
            ],
            &[
                ("src/a_keep.rs", "defs/target.rs"),
                (
                    "src/b_ext.rs",
                    "external:rust-analyzer cargo std 1.0.0 Target().",
                ),
                ("src/c_keep.rs", "defs/target.rs"),
            ],
        );
        let incoming = |fixture: &PublishedFixture| {
            let root = fixture.declaration("defs/target.rs", "Target");
            fixture
                .store
                .evidence_response()
                .unwrap()
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    Some(PRODUCER),
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap()
                .relation
        };
        let current = incoming(&fixture);
        assert_eq!(current.calls.len(), 3);
        assert_eq!(current.points_elsewhere_omitted, 2);

        fixture.advance_native();
        take_binding_reads_for_tests();
        let older = incoming(&fixture);
        let reads = take_binding_reads_for_tests();
        assert_eq!(older.points_elsewhere_omitted, 0);
        assert_eq!(older.bound_elsewhere_omitted, 0);
        assert_eq!(
            older
                .calls
                .iter()
                .map(|call| call.call.document.path.as_str())
                .collect::<Vec<_>>(),
            [
                "src/a_keep.rs",
                "src/a_keep.rs",
                "src/b_ext.rs",
                "src/b_ext.rs",
                "src/c_keep.rs"
            ]
        );
        // The three files with calls, and the target's.
        assert_eq!(
            reads,
            BindingReads {
                calls: 5,
                external: 0,
                endpoints: 4
            }
        );
    }

    /// #2065: a damaged row of a caller fails typed, and one of a declaration that calls nothing
    /// is not read (#261).
    #[cfg(feature = "test-support")]
    #[test]
    fn incoming_rejects_a_damaged_caller_and_does_not_read_its_neighbour() {
        let damage = [
            "DELETE FROM native_version_headers",
            "UPDATE native_version_parameters SET ordinal=ordinal+1",
            "UPDATE native_version_declarations SET role='nobody'",
        ];
        for sql in damage {
            for (name, fails) in [("Caller", true), ("Neighbour", false)] {
                let fixture = PublishedFixture::new(
                    &[
                        ("defs/target.rs", "fn Target() {}\n"),
                        (
                            "src/a_keep.rs",
                            "fn Caller(a: i32) { Target(); }\nfn Neighbour(a: i32) {}\n",
                        ),
                    ],
                    &[("src/a_keep.rs", "defs/target.rs")],
                );
                let damaged = fixture.declaration("src/a_keep.rs", name);
                {
                    let db = fixture.store.cache_write().unwrap();
                    // On-disk damage: the schema's checks and keys would refuse to write it.
                    db.pragma_update(None, "foreign_keys", "OFF").unwrap();
                    db.pragma_update(None, "ignore_check_constraints", "ON")
                        .unwrap();
                    let changed = db
                        .execute(
                            &format!("{sql} WHERE syntax_id=?1"),
                            [id_codec::encode_sid(&damaged.syntax_id).unwrap()],
                        )
                        .unwrap();
                    assert_eq!(changed, 1, "{sql}: {name}");
                    db.pragma_update(None, "ignore_check_constraints", "OFF")
                        .unwrap();
                    db.pragma_update(None, "foreign_keys", "ON").unwrap();
                }
                let root = fixture.declaration("defs/target.rs", "Target");
                let found = fixture
                    .store
                    .evidence_response()
                    .unwrap()
                    .mcp_native_incoming(
                        &root.syntax_id,
                        Some(fixture.pin),
                        Some(PRODUCER),
                        None,
                        &mut || Ok(()),
                    );
                if fails {
                    let error = found.err().unwrap_or_else(|| panic!("{sql}: accepted"));
                    assert_eq!(
                        super::super::recovery_class(&error),
                        super::super::RecoveryClass::Rebuild,
                        "{sql}: {error:#}"
                    );
                } else {
                    let found = found.unwrap_or_else(|error| panic!("{sql}: {error:#}"));
                    assert_eq!(found.unwrap().relation.calls.len(), 1, "{sql}");
                }
            }
        }
    }
}

#[cfg(test)]
mod enriched_read_tests {
    use super::*;
    use crate::model::IndexOptions;
    use std::sync::{Arc, atomic::AtomicBool};

    fn explore_fixture(
        files: &[(&str, &str)],
    ) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = workspace.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        (state, workspace, store, pin)
    }

    #[test]
    fn explore_symbol_probe_deadline_interrupts_ordered_query() {
        use super::super::symbol_trigrams::{ordered_searches, with_ordered_search};

        // The exact hit is found first, but later ordered passes still have to
        // walk past unrelated declarations to look for more matches.
        let mut source = String::from("function Target() {}\n");
        for i in 0..512 {
            use std::fmt::Write as _;
            writeln!(source, "function Unrelated{i}() {{}}").unwrap();
        }
        let (_state, _workspace, store, _pin) = explore_fixture(&[("src/a.js", &source)]);
        let read = store.evidence_response().unwrap();
        with_ordered_search(|| {
            let before = ordered_searches();
            let error = read
                .mcp_indexed_symbol_names(&["Target"], 256, &mut || {
                    if ordered_searches() > before {
                        // Only expire while SQLite is stepping a statement in
                        // the ordered branch, never in a pre/post Rust check.
                        // SAFETY: the admitted connection and its statements
                        // are live; these calls only inspect statement state.
                        unsafe {
                            let db = read.db.handle();
                            let mut stmt = std::ptr::null_mut();
                            loop {
                                stmt = rusqlite::ffi::sqlite3_next_stmt(db, stmt);
                                if stmt.is_null() {
                                    break;
                                }
                                if rusqlite::ffi::sqlite3_stmt_busy(stmt) != 0 {
                                    anyhow::bail!("deadline_exceeded: explore read");
                                }
                            }
                        }
                    }
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(ordered_searches(), before + 1);
            assert_eq!(error.to_string(), "deadline_exceeded: explore read");

            let hits = read
                .mcp_indexed_symbol_names(&["Target"], 256, &mut || Ok(()))
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].0, "Target");
            assert!(!hits[0].2.is_empty());
        });
    }

    /// #1886: test files have an unnamed `function` for each case, side by side or in one
    /// `describe`. Both list the same names, and each `function` reads only what is in it.
    #[test]
    fn top_level_declarations_read_the_owner_index_for_each_unnamed_function() {
        let cases: String = (0..20)
            .map(|i| format!("it(function () {{ function case{i}() {{}} }});\n"))
            .collect();
        let nested = format!("describe(function () {{\n{cases}}});\n");
        let (_state, _workspace, store, pin) =
            explore_fixture(&[("flat.js", &cases), ("nested.js", &nested)]);
        let read = store.evidence_response().unwrap();
        let expected: Vec<_> = (0..20).map(|i| Some(format!("case{i}"))).collect();
        for document in read
            .mcp_native_documents(Some(pin), &mut || Ok(()))
            .unwrap()
        {
            let found = read
                .mcp_native_declarations(&document, true, Some(pin), &mut || Ok(()))
                .unwrap();
            let names: Vec<_> = found
                .symbols
                .into_iter()
                .map(|found| found.symbol.declaration.name)
                .collect();
            assert_eq!(names, expected, "{}", document.path);
        }
        let db = Connection::open(store.index_db_path_for_tests()).unwrap();
        let mut statement = db
            .prepare(&format!("EXPLAIN QUERY PLAN {DECLARATIONS_SQL}"))
            .unwrap();
        let plan = statement
            .query_map(params![1, true], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let recursion = plan
            .iter()
            .skip_while(|step| *step != "RECURSIVE STEP")
            .collect::<Vec<_>>();
        assert!(
            recursion.len() > 2
                && recursion[1] == "SCAN w"
                && recursion[2].starts_with("SEARCH d USING ")
                && recursion[2]
                    .ends_with("native_version_declarations_owner (vid=? AND owner_syntax_id=?)"),
            "{plan:#?}"
        );
    }

    #[test]
    fn explore_native_primitive_resolution_and_file_inventory_are_exhaustive() {
        let repeated: String = (0..23)
            .map(|i| format!("class C{i} {{ Target() {{}} }}\n"))
            .collect();
        let (_state, workspace, store, pin) = explore_fixture(&[
            (
                "src::part/a.js",
                "class Box { Target() {} }\nfunction Top() { function Inner() {} }\n",
            ),
            ("src::part/b.js", "function Target() {}\n"),
            ("src::part/many.js", &repeated),
        ]);
        let read = store.evidence_response().unwrap();
        let documents = read
            .mcp_native_documents(Some(pin), &mut || Ok(()))
            .unwrap();
        assert_eq!(documents.len(), 3);
        let found = read
            .mcp_resolve_native("Target", Some(pin), &mut || Ok(()))
            .unwrap();
        assert_eq!(found.symbols.len(), 25);
        assert!(!found.has_more);
        for symbol in &found.symbols {
            for literal in [
                symbol.symbol.declaration.syntax_id.as_str(),
                symbol.source.stable_lookup_key.as_deref().unwrap(),
            ] {
                let exact = read
                    .mcp_resolve_native(literal, Some(pin), &mut || Ok(()))
                    .unwrap();
                assert_eq!(exact.symbols.len(), 1, "{literal}");
                assert_eq!(
                    exact.symbols[0].symbol.declaration,
                    symbol.symbol.declaration
                );
            }
        }
        assert!(
            read.mcp_resolve_native("find Target please", Some(pin), &mut || Ok(()))
                .unwrap()
                .symbols
                .is_empty()
        );
        let document = documents.iter().find(|d| d.path.ends_with("a.js")).unwrap();
        let names = |top_level| {
            read.mcp_native_declarations(document, top_level, Some(pin), &mut || Ok(()))
                .unwrap()
                .symbols
                .into_iter()
                .filter_map(|s| s.symbol.declaration.name)
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(
            names(false),
            ["Box", "Target", "Top", "Inner"].map(String::from).into()
        );
        assert_eq!(names(true), ["Box", "Top"].map(String::from).into());
        assert_eq!(
            read.mcp_native_declarations(document, true, Some(pin), &mut || Ok(()))
                .unwrap()
                .scope[3],
            [1, 1, 0, 0, 0],
        );
        let batch = read
            .mcp_native_declarations_in(
                &documents.iter().cloned().collect(),
                true,
                Some(pin),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(batch.symbols.len(), 26);
        assert_eq!(batch.scope[3], [3, 3, 0, 0, 0]);
        assert!(batch.symbols.windows(2).all(|pair| {
            pair[0].symbol.declaration.document <= pair[1].symbol.declaration.document
        }));
        // #2183: a window of the rows reads only its own documents, and counts every one.
        let ids = |found: &[McpFindSymbolWithLines]| {
            found
                .iter()
                .map(|found| found.symbol.declaration.syntax_id.clone())
                .collect::<Vec<_>>()
        };
        // Rows 0 to 2 are `a.js` and its two declarations, 3 and 4 `b.js` and its one.
        for (window, symbols, documents_read) in [
            (0..1, 0..0, 0),
            (1..3, 0..2, 1),
            (4..8, 2..5, 2),
            (40..50, 0..0, 0),
        ] {
            let read = store.evidence_response().unwrap();
            crate::store::take_selected_read_counts();
            let (counts, page) = read
                .mcp_native_declaration_rows(
                    &documents.iter().cloned().collect(),
                    true,
                    window.clone(),
                    Some(pin),
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(counts.values().copied().collect::<Vec<_>>(), [2, 1, 23]);
            assert_eq!(
                ids(&page.symbols),
                ids(&batch.symbols[symbols]),
                "{window:?}"
            );
            assert_eq!(page.scope, batch.scope);
            assert_eq!(page.provenance.len(), documents_read, "{window:?}");
            let reads = crate::store::take_selected_read_counts();
            assert_eq!(reads.source_reads, documents_read, "{window:?}");
        }
        std::fs::remove_file(workspace.path().join("src::part/a.js")).unwrap();
        std::fs::write(workspace.path().join("unindexed.js"), "function New() {}").unwrap();
        assert_eq!(
            read.mcp_native_documents(Some(pin), &mut || Ok(()))
                .unwrap(),
            documents
        );
        assert_eq!(names(true), ["Box", "Top"].map(String::from).into());
        let mut wrong = pin;
        wrong.index_revision += 1;
        assert!(
            read.mcp_resolve_native("missing", Some(wrong), &mut || Ok(()))
                .err()
                .unwrap()
                .to_string()
                .contains("revision conflict")
        );
    }

    /// #1671: a derived key is looked up only in the document path it comes by, never split
    /// into prefixes, so the work per derived document does not grow with the `::`
    /// separators of the selector's suffix. The literal still matches stored paths that
    /// contain `::`. A derived key names only a declaration enclosed by modules alone.
    #[test]
    fn explore_derived_keys_select_documents_by_their_own_path() {
        let (_state, _workspace, store, pin) = explore_fixture(&[
            ("src::part/a.js", "function Target() {}\n"),
            ("src::part/b.js", "class Box { Target() {} }\n"),
            ("other.js", "function Target() {}\n"),
        ]);
        let read = store.evidence_response().unwrap();
        let resolve = |literal: &str, keys: &[(String, String)]| {
            let mut by_document: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for (path, key) in keys {
                by_document
                    .entry(path.clone())
                    .or_default()
                    .insert(key.clone());
            }
            let mut checks = 0;
            super::DERIVED_PATH_PROBES.with(|probes| probes.set(0));
            let found = read
                .mcp_resolve_native_with(
                    literal,
                    &by_document,
                    &BTreeMap::new(),
                    Some(pin),
                    &mut || {
                        checks += 1;
                        Ok(())
                    },
                )
                .unwrap();
            let probes = super::DERIVED_PATH_PROBES.with(std::cell::Cell::get);
            let paths: Vec<String> = found
                .symbols
                .iter()
                .map(|found| found.symbol.declaration.document.path.clone())
                .collect();
            (paths, (checks, probes))
        };
        let pair = |path: &str, key: &str| (path.to_owned(), key.to_owned());
        let a = pair("src::part/a.js", "src::part/a.js::Target");
        let (paths, _) = resolve("absent", std::slice::from_ref(&a));
        assert_eq!(paths, ["src::part/a.js"]);
        // A key is matched only in the document it comes by.
        let (paths, _) = resolve("absent", &[pair("other.js", "src::part/a.js::Target")]);
        assert!(paths.is_empty(), "{paths:?}");
        // A class member shares the lexical key spelling but is not reached through modules.
        let (paths, _) = resolve(
            "absent",
            &[pair("src::part/b.js", "src::part/b.js::Box::Target")],
        );
        assert!(paths.is_empty(), "{paths:?}");
        // The literal still finds a stored path that contains `::`.
        let (paths, _) = resolve("src::part/a.js::Target", &[]);
        assert_eq!(paths, ["src::part/a.js"]);
        // 61 crate roots, each with the whole selector as its suffix: the same work for a
        // suffix of one segment or of 1,000.
        let crates = |segments: usize| {
            let suffix = vec!["segment"; segments].join("::");
            let mut keys = vec![a.clone()];
            keys.extend((0..61).map(|i| {
                let root = format!("crates/c{i}/src/lib.rs");
                let key = format!("{root}::{suffix}");
                (root, key)
            }));
            keys
        };
        let (paths, short) = resolve("absent", &crates(1));
        assert_eq!(paths, ["src::part/a.js"]);
        let (paths, long) = resolve("absent", &crates(1_000));
        assert_eq!(paths, ["src::part/a.js"]);
        assert_eq!(long, short);
        // One path lookup per indexed document, whatever the derived keys.
        assert_eq!(short.1, 3);
    }

    #[test]
    fn explore_native_scoped_relation_keeps_name_facts_roles_recursion_and_hint_destinations() {
        let (_state, _workspace, store, pin) = explore_fixture(&[
            ("target.js", "function Target() { Target(); }\n"),
            ("elsewhere.js", "function Target() {}\n"),
            ("src/in.js", "function Caller() { Target(); Target(); }\n"),
            ("outside.js", "function Other() { Target(); }\n"),
            (
                "tests/caller.test.js",
                "function TestCaller() { Target(); }\n",
            ),
            ("tests/target.test.js", "function Target() {}\n"),
        ]);
        let read = store.evidence_response().unwrap();
        let documents = read
            .mcp_native_documents(Some(pin), &mut || Ok(()))
            .unwrap();
        let target = read
            .mcp_resolve_native("Target", Some(pin), &mut || Ok(()))
            .unwrap()
            .symbols
            .into_iter()
            .find(|s| s.symbol.declaration.document.path == "target.js")
            .unwrap()
            .symbol
            .declaration
            .syntax_id;
        let caller = read
            .mcp_resolve_native("Caller", Some(pin), &mut || Ok(()))
            .unwrap()
            .symbols
            .remove(0)
            .symbol
            .declaration
            .syntax_id;
        let all = read
            .mcp_native_incoming(&target, Some(pin), None, None, &mut || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(all.relation.calls.len(), 5);
        assert!(
            all.relation
                .calls
                .iter()
                .any(|c| c.caller.syntax_id == target)
        );
        assert_eq!(
            all.relation.calls.last().unwrap().caller.role,
            crate::native_records::DeclarationRole::Test
        );
        let sources = documents
            .into_iter()
            .filter(|d| d.path == "src/in.js")
            .collect();
        let scoped = read
            .mcp_native_incoming(&target, Some(pin), None, Some(&sources), &mut || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(scoped.relation.calls.len(), 2);
        assert_eq!(scoped.relation.same_name_declarations, 3);
        assert_eq!(scoped.relation.scope[3], [1, 1, 0, 0, 0]);
        assert!(!scoped.relation.has_more);
        assert!(
            scoped
                .relation
                .calls
                .iter()
                .all(|c| c.call.document.path == "src/in.js")
        );
        let deadline = std::time::Instant::now() + crate::testing::HANG_BACKSTOP;
        let outgoing = read
            .mcp_native_outgoing(
                &caller,
                Some(pin),
                Some(&sources),
                &std::time::Instant::now,
                deadline,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(outgoing.calls.len(), 2);
        let semantic = read
            .mcp_native_call_semantics(
                None,
                &outgoing.owner.selected.declaration.document,
                outgoing.calls.iter().map(|call| &call.selected.call),
                outgoing.calls.iter().flat_map(|call| {
                    call.candidate_documents
                        .iter()
                        .map(|version| &version.document)
                }),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(semantic.calls.len(), outgoing.calls.len());
        for call in &outgoing.calls {
            assert_eq!(call.selected.candidates.len(), 2);
            assert!(call.selected.candidates.iter().all(|hint| {
                hint.declaration.document.path != "src/in.js"
                    && hint.declaration.role == crate::native_records::DeclarationRole::Production
            }));
        }
        assert!(
            read.mcp_native_outgoing(
                &target,
                Some(pin),
                Some(&sources),
                &std::time::Instant::now,
                deadline,
                &mut || Ok(())
            )
            .unwrap()
            .unwrap()
            .calls
            .is_empty()
        );
        let empty = BTreeSet::new();
        let empty = read
            .mcp_native_incoming(&target, Some(pin), None, Some(&empty), &mut || Ok(()))
            .unwrap()
            .unwrap();
        assert!(empty.relation.calls.is_empty());
        assert_eq!(empty.relation.same_name_declarations, 3);
        assert_eq!(empty.relation.scope, [[0; 5]; 5]);
        let error = read
            .mcp_native_incoming(&target, Some(pin), None, None, &mut || {
                anyhow::bail!("deadline_exceeded: cancelled native read")
            })
            .err()
            .unwrap();
        assert!(error.to_string().starts_with("deadline_exceeded:"));
    }

    #[test]
    fn explore_native_hint_policy_finishes_finite_work_without_optional_timeout() {
        let mut files = vec![(
            "owner.js".to_owned(),
            "function Owner() { Target(); }\n".to_owned(),
        )];
        files.extend((0..12).map(|i| {
            (
                format!("target{i:02}.js"),
                "function Target() {}\n".to_owned(),
            )
        }));
        files.push((
            "tests/target.test.js".into(),
            "function Target() {}\n".into(),
        ));
        let files: Vec<_> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let (_state, _workspace, store, pin) = explore_fixture(&files);
        let read = store.evidence_response().unwrap();
        let owner = read
            .mcp_resolve_native("Owner", Some(pin), &mut || Ok(()))
            .unwrap()
            .symbols
            .remove(0)
            .symbol
            .declaration
            .syntax_id;
        let start = std::time::Instant::now();
        let run = || {
            read.mcp_native_outgoing(
                &owner,
                Some(pin),
                None,
                &|| start,
                start + std::time::Duration::from_secs(5),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap()
        };
        let all = run();
        assert_eq!(all.calls[0].selected.candidates.len(), 8);
        assert_eq!(all.calls[0].selected.omitted, Some(4));
        let paths = |facts: McpOutgoingWithLines| {
            facts.calls[0]
                .selected
                .candidates
                .iter()
                .map(|hint| hint.declaration.document.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(run()), paths(all));
        // #1868: the deadline is on the call's clock alone. The real clock is past the first
        // deadline and far from the second. A caller outside the sources checks it separately.
        let empty = BTreeSet::new();
        let at = |clock: std::time::Duration, deadline: std::time::Duration, sources| {
            let now = || start + clock;
            read.mcp_native_outgoing(
                &owner,
                Some(pin),
                sources,
                &now,
                start + deadline,
                &mut || Ok(()),
            )
        };
        let (instant, hour) = (
            std::time::Duration::from_nanos(1),
            std::time::Duration::from_secs(3600),
        );
        for sources in [None, Some(&empty)] {
            assert!(at(std::time::Duration::ZERO, instant, sources).is_ok());
            let error = at(hour * 2, hour, sources).err().unwrap();
            assert!(
                error.to_string().starts_with("deadline_exceeded"),
                "{error}"
            );
        }
    }

    #[test]
    fn explore_native_source_ranges_are_cached_sparse_and_guarded() {
        let prefix = "// prefix\n".repeat(257);
        let text = format!("{prefix}function Target() {{\r\n  return 1;\r\n}}\r\n");
        let (_state, workspace, store, pin) =
            explore_fixture(&[("source.js", &text), ("empty.js", "")]);
        let read = store.evidence_response().unwrap();
        let found = read
            .mcp_resolve_native("Target", Some(pin), &mut || Ok(()))
            .unwrap();
        let target = &found.symbols[0].symbol.declaration;
        let source = read
            .mcp_native_source_lines(
                &target.document,
                Some(&target.range),
                Some(pin),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(source.total_lines(), 3);
        assert_eq!(source.line(0).unwrap().start_line, 258);
        assert_eq!(source.line(0).unwrap().byte_start, prefix.len());
        assert_eq!(source.line(2).unwrap().text, "}\r\n");
        std::fs::write(workspace.path().join("source.js"), "changed on disk").unwrap();
        assert_eq!(source.line(1).unwrap().text, "  return 1;\r\n");
        let whole = read
            .mcp_native_source_lines(&target.document, None, Some(pin), &mut || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(whole.total_lines(), 260);
        assert_eq!(whole.line(256).unwrap().text, "// prefix\n");
        let empty = read
            .mcp_native_documents(Some(pin), &mut || Ok(()))
            .unwrap()
            .into_iter()
            .find(|d| d.path == "empty.js")
            .unwrap();
        assert_eq!(
            read.mcp_native_source_lines(&empty, None, Some(pin), &mut || Ok(()))
                .unwrap()
                .unwrap()
                .total_lines(),
            0
        );
        let mut invalid = source;
        invalid.source.bytes[prefix.len()] = 0xff;
        assert_eq!(
            invalid
                .line(0)
                .err()
                .unwrap()
                .downcast_ref::<SourceRangeRejected>(),
            Some(&SourceRangeRejected::NotUtf8)
        );
        let huge = McpSourceLines {
            document: empty,
            content_hash: String::new(),
            pin,
            source: McpSelectedLines::new(vec![b'x'; 16385]),
            first_line: 1,
            total_lines: 1,
        };
        assert_eq!(
            huge.line(0)
                .err()
                .unwrap()
                .downcast_ref::<SourceRangeRejected>(),
            Some(&SourceRangeRejected::ByteCap)
        );
    }

    #[test]
    fn explore_native_source_excluded_callees_do_not_decode_the_root_blob() {
        use sha2::{Digest, Sha256};
        let text = "function Owner() { Target(); }\n// x\n";
        let (_state, _workspace, store, pin) = explore_fixture(&[("owner.js", text)]);
        let read = store.evidence_response().unwrap();
        let found = read
            .mcp_resolve_native("Owner", Some(pin), &mut || Ok(()))
            .unwrap();
        let owner = found.symbols[0].symbol.declaration.clone();
        read.finish(()).unwrap();
        drop(read);
        let mut bytes = text.as_bytes().to_vec();
        let at = bytes.iter().rposition(|byte| *byte == b'x').unwrap();
        bytes[at] = 0xff;
        // Keep the cached BLOB's ordinary length/hash guards valid to reach UTF-8 decoding.
        store.cache_write().unwrap().execute(
            "UPDATE document_versions SET source_bytes=?1,content_hash=?2 WHERE path='owner.js'",
            params![bytes, hex::encode(Sha256::digest(&bytes))],
        ).unwrap();
        let read = store.evidence_response().unwrap();
        let empty = BTreeSet::new();
        let outgoing = read
            .mcp_native_outgoing(
                &owner.syntax_id,
                Some(pin),
                Some(&empty),
                &std::time::Instant::now,
                std::time::Instant::now() + crate::testing::HANG_BACKSTOP,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert!(outgoing.calls.is_empty());
        assert_eq!(outgoing.owner.selected.declaration.document, owner.document);
        let error = read
            .mcp_native_source_lines(&owner.document, None, Some(pin), &mut || Ok(()))
            .err()
            .unwrap();
        assert_eq!(
            error.downcast_ref::<SourceRangeRejected>(),
            Some(&SourceRangeRejected::NotUtf8)
        );
    }

    #[test]
    fn explore_native_source_lines_preserve_crlf() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(
            workspace.path().join("source.js"),
            "// é\r\nfunction Target() {}\n",
        )
        .unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let document = read
            .mcp_native_documents(Some(pin), &mut || Ok(()))
            .unwrap()
            .remove(0);
        let source = read
            .mcp_native_source_lines(&document, None, Some(pin), &mut || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(source.total_lines(), 2);
        let first = source.line(0).unwrap();
        assert_eq!(first.text, "// é\r\n");
        assert_eq!((first.byte_start, first.byte_end), (0, 7));
        assert_eq!(source.line(1).unwrap().start_line, 2);
        assert!(source.line(2).is_err());
    }

    #[test]
    fn corrupt_ranked_ids_mark_rebuild_in_outgoing_hints_and_incoming_calls() {
        for fault in ["outgoing_hint_sid", "incoming_call_occ"] {
            // Each arm starts with a fresh selected index; a prior corrupt read
            // must not affect admission of the next fixture.
            let state = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(
                workspace.path().join("owner.js"),
                "function Owner() { Target(); }\n",
            )
            .unwrap();
            std::fs::write(workspace.path().join("target.js"), "function Target() {}\n").unwrap();
            let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
            let (pin, _) = crate::index_coordinator::reconcile_workspace(
                &store,
                &IndexOptions::new(workspace.path().to_owned()),
                &Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap();
            let read = store.evidence_response().unwrap();
            let id = |name| {
                read.mcp_find_in(name, 20, Some(pin), None)
                    .unwrap()
                    .symbols
                    .into_iter()
                    .find(|hit| hit.declaration.name.as_deref() == Some(name))
                    .unwrap()
                    .declaration
                    .syntax_id
            };
            let owner = id("Owner");
            let target = id("Target");
            let now = std::time::Instant::now();
            assert_eq!(
                read.mcp_native_outgoing(
                    &owner,
                    Some(pin),
                    None,
                    &|| now,
                    now + std::time::Duration::from_secs(5),
                    &mut || Ok(())
                )
                .unwrap()
                .unwrap()
                .calls[0]
                    .selected
                    .candidates
                    .len(),
                1,
                "{fault}: fixture needs an optional candidate"
            );
            assert_eq!(
                read.mcp_native_incoming(&target, Some(pin), None, None, &mut || Ok(()))
                    .unwrap()
                    .unwrap()
                    .relation
                    .calls
                    .len(),
                1,
                "{fault}: fixture needs a ranked incoming call"
            );
            read.finish(()).unwrap();
            drop(read);

            // Simulate one corrupt stored ID using Store's connection. Turning
            // off foreign keys allows a malformed key in otherwise valid rows.
            {
                let db = store.cache_write().unwrap();
                db.pragma_update(None, "foreign_keys", "OFF").unwrap();
                let (sql, expected) = match fault {
                    "outgoing_hint_sid" => (
                        "UPDATE native_version_declarations SET syntax_id=x'00' WHERE name='Target'",
                        1,
                    ),
                    "incoming_call_occ" => (
                        "UPDATE native_version_calls SET id=x'00' WHERE callee_lookup_key='Target'",
                        1,
                    ),
                    _ => unreachable!(),
                };
                assert_eq!(db.execute(sql, []).unwrap(), expected, "{fault}");
                db.pragma_update(None, "foreign_keys", "ON").unwrap();
            }
            let read = store.evidence_response().unwrap();
            if fault == "outgoing_hint_sid" {
                let outgoing = read
                    .mcp_native_outgoing(
                        &owner,
                        Some(pin),
                        None,
                        &|| now,
                        now + std::time::Duration::from_secs(5),
                        &mut || Ok(()),
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(outgoing.calls.len(), 1);
                assert!(outgoing.calls[0].selected.candidates.is_empty());
                assert_eq!(store.disposition(), RecoveryDisposition::Ready);
                read.finish(()).unwrap();
            } else {
                let error = read
                    .mcp_native_incoming(&target, Some(pin), None, None, &mut || Ok(()))
                    .map_err(|error| read.store.report_index_failure(error))
                    .err()
                    .expect("corrupt incoming call must fail");
                assert!(Store::is_rebuild_failure(&error), "{fault}: {error:#}");
            }
            assert_eq!(store.disposition(), RecoveryDisposition::Rebuild, "{fault}");
        }
    }

    #[test]
    fn required_mcp_faults_rebuild_and_reread_cleanly() {
        for (fault, sql) in [
            (
                "find_scope",
                "UPDATE document_versions SET path='missing.js' WHERE path='owner.js'",
            ),
            (
                "find_row_type",
                "UPDATE native_version_declarations SET start_byte=x'00' WHERE name='Owner'",
            ),
            (
                "language_counts",
                "UPDATE revision_documents SET coverage_state='invalid' WHERE path='owner.js'",
            ),
            (
                "outgoing_range",
                "UPDATE native_version_calls SET callee_end=9999 WHERE callee_lookup_key='Target'",
            ),
            (
                "incoming_callee",
                "UPDATE native_version_calls SET callee_start=NULL,callee_end=NULL WHERE callee_lookup_key='Target'",
            ),
            (
                "source_digest",
                "UPDATE document_versions SET content_hash=printf('%064d',0) WHERE path='owner.js'",
            ),
        ] {
            let state = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(
                workspace.path().join("owner.js"),
                "function Owner() { Target(); }\n",
            )
            .unwrap();
            std::fs::write(workspace.path().join("target.js"), "function Target() {}\n").unwrap();
            let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
            let options = IndexOptions::new(workspace.path().to_owned());
            let (pin, _) = crate::index_coordinator::reconcile_workspace(
                &store,
                &options,
                &Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap();
            let read = store.evidence_response().unwrap();
            let ids = read
                .mcp_find_in("", 20, Some(pin), None)
                .unwrap()
                .symbols
                .into_iter()
                .filter_map(|hit| {
                    hit.declaration
                        .name
                        .map(|name| (name, hit.declaration.syntax_id))
                })
                .collect::<BTreeMap<_, _>>();
            read.finish(()).unwrap();
            drop(read);
            {
                let db = store.cache_write().unwrap();
                db.pragma_update(None, "foreign_keys", "OFF").unwrap();
                db.pragma_update(None, "ignore_check_constraints", "ON")
                    .unwrap();
                assert_eq!(db.execute(sql, []).unwrap(), 1, "{fault}");
                db.pragma_update(None, "ignore_check_constraints", "OFF")
                    .unwrap();
                db.pragma_update(None, "foreign_keys", "ON").unwrap();
            }
            let read = store.evidence_response().unwrap();
            let now = std::time::Instant::now();
            let result = match fault {
                "find_scope" | "find_row_type" => {
                    read.mcp_find_with_lines("Owner", 20, Some(pin)).map(|_| ())
                }
                "language_counts" => read.mcp_language_counts().map(|_| ()),
                "outgoing_range" => read
                    .mcp_native_outgoing(
                        &ids["Owner"],
                        Some(pin),
                        None,
                        &|| now,
                        now + std::time::Duration::from_secs(5),
                        &mut || Ok(()),
                    )
                    .map(|_| ()),
                "incoming_callee" => read
                    .mcp_native_incoming(&ids["Target"], Some(pin), None, None, &mut || Ok(()))
                    .map(|_| ()),
                "source_digest" => read
                    .mcp_source("owner.js", 1, 1, Some(pin), None)
                    .map(|_| ()),
                _ => unreachable!(),
            }
            .map_err(|error| read.store.report_index_failure(error));
            let error = result.expect_err(fault);
            assert!(Store::is_rebuild_failure(&error), "{fault}: {error:#}");
            assert_eq!(store.disposition(), RecoveryDisposition::Rebuild, "{fault}");
            drop(read);
            let (rebuilt, _) = crate::index_coordinator::reconcile_workspace(
                &store,
                &options,
                &Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap_or_else(|error| panic!("{fault}: {error:#}"));
            let read = store.evidence_response().unwrap();
            assert_eq!(
                read.mcp_find_with_lines("Owner", 20, Some(rebuilt))
                    .unwrap()
                    .symbols
                    .len(),
                1,
                "{fault}"
            );
            let owner = &ids["Owner"];
            assert!(
                read.mcp_declaration_with_lines(owner, Some(rebuilt), false)
                    .unwrap()
                    .is_some(),
                "{fault}"
            );
            match fault {
                "incoming_callee" => assert_eq!(
                    read.mcp_native_incoming(
                        &ids["Target"],
                        Some(rebuilt),
                        None,
                        None,
                        &mut || Ok(())
                    )
                    .unwrap()
                    .unwrap()
                    .relation
                    .calls
                    .len(),
                    1
                ),
                "source_digest" => assert_eq!(
                    read.mcp_source("owner.js", 1, 1, Some(rebuilt), None)
                        .unwrap()
                        .unwrap()
                        .text,
                    "function Owner() { Target(); }\n"
                ),
                "outgoing_range" => assert_eq!(
                    read.mcp_native_outgoing(
                        &ids["Owner"],
                        Some(rebuilt),
                        None,
                        &|| now,
                        now + std::time::Duration::from_secs(5),
                        &mut || Ok(())
                    )
                    .unwrap()
                    .unwrap()
                    .calls
                    .len(),
                    1
                ),
                "language_counts" => assert_eq!(read.mcp_language_counts().unwrap()[3][0], 2),
                _ => {}
            }
            read.finish(()).unwrap();
            assert_eq!(store.disposition(), RecoveryDisposition::Ready, "{fault}");
        }
    }

    #[test]
    fn optional_sql_failures_only_defer_typed_corruption() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("a.js"), "function A() {}\n").unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        for code in [
            rusqlite::ffi::SQLITE_BUSY,
            rusqlite::ffi::SQLITE_LOCKED,
            rusqlite::ffi::SQLITE_IOERR,
            rusqlite::ffi::SQLITE_FULL,
            rusqlite::ffi::SQLITE_INTERRUPT,
        ] {
            let read = store.evidence_response().unwrap();
            let error = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
            let returned = read.optional_hint_failure(error.into()).unwrap_err();
            assert!(matches!(returned.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(info, _)) if info.extended_code.get() == code));
            read.finish(()).unwrap();
            assert_eq!(store.disposition(), RecoveryDisposition::Ready);
        }
        let read = store.evidence_response().unwrap();
        let corrupt = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            None,
        );
        read.optional_hint_failure(corrupt.into()).unwrap();
        assert_eq!(store.disposition(), RecoveryDisposition::Ready);
        read.finish(()).unwrap();
        assert_eq!(store.disposition(), RecoveryDisposition::RecreatePending);
    }

    #[test]
    fn request_range_and_selected_slice_encoding_do_not_mark_recovery() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("bad.js"), b"a\nb\n").unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        // Simulate a byte edit after validated publication, retaining a matching
        // whole-BLOB digest so only the requested slice's encoding is invalid.
        let bytes = b"a\n\xff\n";
        {
            use sha2::{Digest, Sha256};
            let db = store.cache_write().unwrap();
            assert_eq!(db.execute(
                "UPDATE document_versions SET source_bytes=?1,byte_length=?2,content_hash=?3 WHERE path='bad.js'",
                params![bytes.as_slice(), bytes.len() as i64, hex::encode(Sha256::digest(bytes))],
            ).unwrap(), 1);
        }
        let read = store.evidence_response().unwrap();
        assert_eq!(
            read.mcp_source("bad.js", 1, 1, Some(pin), None)
                .unwrap()
                .unwrap()
                .text,
            "a\n"
        );
        let error = read
            .mcp_source("bad.js", 2, 2, Some(pin), None)
            .err()
            .unwrap();
        assert!(
            error.to_string().starts_with("unsupported_encoding:"),
            "{error:#}"
        );
        let error = read
            .mcp_source("bad.js", 0, 1, Some(pin), None)
            .err()
            .unwrap();
        assert!(
            error.to_string().starts_with("invalid_request:"),
            "{error:#}"
        );
        assert_eq!(store.disposition(), RecoveryDisposition::Ready);
        read.finish(()).unwrap();
    }

    #[test]
    fn inconsistent_declaration_coverage_marks_rebuild() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("owner.js"), "function Owner() {}\n").unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let owner = read
            .mcp_find_in("Owner", 20, Some(pin), None)
            .unwrap()
            .symbols
            .into_iter()
            .find(|hit| hit.declaration.name.as_deref() == Some("Owner"))
            .unwrap()
            .declaration
            .syntax_id;
        read.finish(()).unwrap();
        drop(read);
        // SQL constraints admit an unselected 'complete' row with no
        // diagnostic, so it decodes; the required declaration read rejects it.
        assert_eq!(
            store
                .cache_write()
                .unwrap()
                .execute(
                    "UPDATE revision_documents SET coverage_selected=0
                     WHERE path='owner.js' AND coverage_state='complete'
                       AND coverage_diagnostic IS NULL",
                    [],
                )
                .unwrap(),
            1
        );
        let read = store.evidence_response().unwrap();
        let error = read
            .mcp_declaration(&owner, Some(pin))
            .map_err(|error| read.store.report_index_failure(error))
            .err()
            .expect("inconsistent coverage must fail");
        assert_eq!(
            format!("{error:#}"),
            "store_unavailable: selected declaration coverage mismatch"
        );
        assert_eq!(store.disposition(), RecoveryDisposition::Rebuild);
    }

    #[test]
    fn stored_roles_hide_inline_rust_test_helpers_from_production_calls() {
        use crate::native_records::DeclarationRole;
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("lib.rs"),
            "fn ProdCaller() { Target(); }\n#[cfg(test)] mod tests { fn Target() {} fn TestCaller() { Target(); } }\n"
        ).unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let find = |name: &str| {
            read.mcp_find_with_lines(name, 20, Some(pin))
                .unwrap()
                .symbols
                .into_iter()
                .find(|row| row.symbol.declaration.name.as_deref() == Some(name))
                .unwrap()
                .symbol
                .declaration
        };
        assert_eq!(find("Target").role, DeclarationRole::Test);
        let base = std::time::Instant::now();
        for (name, role, hints) in [
            ("ProdCaller", DeclarationRole::Production, 0),
            ("TestCaller", DeclarationRole::Test, 1),
        ] {
            let owner = find(name);
            assert_eq!(owner.role, role);
            let outgoing = read
                .mcp_native_outgoing(
                    &owner.syntax_id,
                    Some(pin),
                    None,
                    &|| base,
                    base + std::time::Duration::from_secs(5),
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            assert_eq!(outgoing.calls.len(), 1);
            assert_eq!(outgoing.calls[0].selected.candidates.len(), hints, "{name}");
            assert_eq!(outgoing.calls[0].selected.omitted, Some(0));
        }
        read.finish(()).unwrap();
    }

    #[test]
    fn distinct_document_candidate_is_verified_and_budgeted_in_enriched_outgoing() {
        use sha2::{Digest, Sha256};
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(
            workspace.path().join("owner.js"),
            "function Owner() { Target(); }\n",
        )
        .unwrap();
        let target_bytes = b"function Target() {}\n";
        std::fs::write(workspace.path().join("target.js"), target_bytes).unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let owner = read
            .mcp_find_with_lines("Owner", 20, Some(pin))
            .unwrap()
            .symbols
            .into_iter()
            .find(|symbol| symbol.symbol.declaration.name.as_deref() == Some("Owner"))
            .unwrap();
        let id = owner.symbol.declaration.syntax_id;
        let base = std::time::Instant::now();
        let result = read
            .mcp_native_outgoing(
                &id,
                Some(pin),
                None,
                &|| base,
                base + std::time::Duration::from_secs(5),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(result.calls.len(), 1);
        let call = &result.calls[0];
        assert_eq!(call.selected.omitted, Some(0));
        assert_eq!(
            call.selected.candidates.len(),
            1,
            "fixture must exercise optional candidate metadata"
        );
        assert_eq!(call.candidate_documents.len(), 1);
        let candidate = &call.selected.candidates[0];
        let document = &call.candidate_documents[0];
        assert_eq!(document.document.path, "target.js");
        assert_ne!(document.document, result.owner.source.document.document);
        assert_eq!(document.document, *candidate.declaration.document);
        assert_eq!(
            document.document.source_set_id,
            result.owner.source.document.document.source_set_id
        );
        assert_eq!(document.document.language, "javascript");
        assert_eq!(*document.revision_id, *candidate.declaration.revision_id);
        assert_eq!(
            *document.provenance_id,
            *candidate.declaration.provenance_id
        );
        assert_eq!(document.provenance_id, candidate.provenance.id);
        assert_eq!(
            document.content_hash,
            hex::encode(Sha256::digest(target_bytes))
        );
        assert_eq!(document.content_hash, candidate.provenance.content_hash);
        let target = read
            .mcp_declaration_with_lines(&candidate.declaration.syntax_id, Some(pin), false)
            .unwrap()
            .unwrap();
        assert_eq!(*document, target.source.document);
        read.finish(()).unwrap();
        drop(read);

        // Malformed optional declaration evidence is omitted, not a partial
        // required answer or an unverified candidate document.
        let db = store.cache_write().unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        assert_eq!(
            db.execute(
                "DELETE FROM native_version_headers WHERE syntax_id IN
                (SELECT syntax_id FROM native_version_declarations WHERE name='Target')",
                [],
            )
            .unwrap(),
            1
        );
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        drop(db);
        let read = store.evidence_response().unwrap();
        let after_fault = read
            .mcp_native_outgoing(
                &id,
                Some(pin),
                None,
                &|| base,
                base + std::time::Duration::from_secs(5),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(after_fault.calls.len(), 1);
        assert_eq!(after_fault.calls[0].selected.omitted, Some(0));
        assert!(after_fault.calls[0].selected.candidates.is_empty());
        assert!(after_fault.calls[0].candidate_documents.is_empty());
        assert_eq!(store.disposition(), RecoveryDisposition::Ready);
        read.finish(()).unwrap();
        assert_eq!(store.disposition(), RecoveryDisposition::Rebuild);
        drop(read);
        drop(_owner);
        let (rebuilt, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let repaired_owner = read
            .mcp_find_in("Owner", 20, Some(rebuilt), None)
            .unwrap()
            .symbols
            .into_iter()
            .find(|hit| hit.declaration.name.as_deref() == Some("Owner"))
            .unwrap()
            .declaration
            .syntax_id;
        let repaired = read
            .mcp_native_outgoing(
                &repaired_owner,
                Some(rebuilt),
                None,
                &|| base,
                base + std::time::Duration::from_secs(5),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(repaired.calls[0].selected.candidates.len(), 1);
        read.finish(()).unwrap();
    }

    #[test]
    fn selected_find_declaration_and_outgoing_return_checked_source_lines() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(
            workspace.path().join("a.js"),
            "function Alpha() { Beta(); }\nfunction Beta() {}\n",
        )
        .unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let repeated = read.mcp_find_with_lines("a", 20, Some(pin)).unwrap();
        let alpha = repeated
            .symbols
            .iter()
            .find(|symbol| symbol.symbol.declaration.name.as_deref() == Some("Alpha"))
            .unwrap();
        let beta = repeated
            .symbols
            .iter()
            .find(|symbol| symbol.symbol.declaration.name.as_deref() == Some("Beta"))
            .unwrap();
        assert_eq!(alpha.source.document, beta.source.document);
        let find = read.mcp_find_with_lines("Alpha", 20, Some(pin)).unwrap();
        let symbol = find
            .symbols
            .iter()
            .find(|symbol| symbol.symbol.declaration.name.as_deref() == Some("Alpha"))
            .unwrap();
        let id = symbol.symbol.declaration.syntax_id.clone();
        let lines = symbol.source.lines.unwrap();
        assert_eq!(lines, McpLines { start: 1, end: 1 });
        assert_eq!(
            symbol.source.document.document,
            *symbol.symbol.declaration.document
        );
        assert_eq!(
            *symbol.source.document.revision_id,
            *symbol.symbol.declaration.revision_id
        );
        assert_eq!(
            symbol.source.document.content_hash,
            symbol.symbol.content_hash
        );
        assert_eq!(
            *symbol.source.document.provenance_id,
            *symbol.symbol.declaration.provenance_id
        );
        let fetched = read
            .mcp_source(
                &symbol.source.document.document.path,
                lines.start,
                lines.end,
                Some(pin),
                Some(&symbol.source.document.content_hash),
            )
            .unwrap()
            .unwrap();
        assert!(
            fetched.byte_start <= symbol.symbol.declaration.range.start
                && fetched.byte_end >= symbol.symbol.declaration.range.end
        );
        let declaration = read
            .mcp_declaration_with_lines(&id, Some(pin), false)
            .unwrap()
            .unwrap();
        assert_eq!(declaration.source.document, symbol.source.document);
        assert_eq!(declaration.source.lines, symbol.source.lines);
        let now = || std::time::Instant::now();
        let outgoing = read
            .mcp_native_outgoing(
                &id,
                Some(pin),
                None,
                &now,
                now() + std::time::Duration::from_secs(5),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(outgoing.owner.source.document, symbol.source.document);
        assert!(!outgoing.calls.is_empty());
        for call in &outgoing.calls {
            let lines = call.source.lines.unwrap();
            let fetched = read
                .mcp_source(
                    &call.source.document.document.path,
                    lines.start,
                    lines.end,
                    Some(pin),
                    Some(&call.source.document.content_hash),
                )
                .unwrap()
                .unwrap();
            assert!(
                fetched.byte_start <= call.selected.call.range.start
                    && fetched.byte_end >= call.selected.call.range.end
            );
            assert_eq!(
                *call.source.document.provenance_id,
                *call.selected.call.provenance_id
            );
            for (candidate, document) in call
                .selected
                .candidates
                .iter()
                .zip(&call.candidate_documents)
            {
                assert_eq!(
                    *candidate.declaration.provenance_id,
                    *candidate.provenance.id
                );
                assert_eq!(
                    *document.provenance_id,
                    *candidate.declaration.provenance_id
                );
                assert_eq!(document.document, *candidate.declaration.document);
            }
            assert_eq!(
                call.candidate_documents.len(),
                call.selected.candidates.len()
            );
        }
        read.finish(()).unwrap();
        let mut conflicting_proof = find
            .provenance
            .iter()
            .find(|proof| proof.id == symbol.source.document.provenance_id)
            .unwrap()
            .clone();
        conflicting_proof.id.push_str(":conflict");
        let selected = store.read_revision_for(&read.db, Some(pin), true).unwrap();
        let error = read
            .mcp_document_version(
                &selected,
                &symbol.symbol.declaration,
                &symbol.symbol.content_hash,
                &conflicting_proof,
            )
            .map_err(|error| read.store.report_index_failure(error))
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("selected document proof mismatch"),
            "{error:#}"
        );
        assert_eq!(store.disposition(), RecoveryDisposition::Rebuild);
    }

    #[test]
    fn find_ranks_production_within_match_tiers_before_limit_and_lookahead() {
        use crate::native_records::DeclarationRole::{Production, Test};

        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for (path, text) in [
            (
                "src/service.js",
                "function navigation_at() {}\nfunction rankZ() {}\nfunction zcoreZ() {}\nfunction mixedTail() {}\n",
            ),
            (
                "tests/fixture.js",
                "function navigation_at() {}\nfunction rankA() {}\nfunction acoreA() {}\nfunction mixed() {}\n",
            ),
        ] {
            let path = workspace.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        for (query, expected_name, expected_role) in [
            ("rank", "rankZ", Production),
            ("core", "zcoreZ", Production),
            ("NAVIGATION_AT", "navigation_at", Production),
            // Exact test names still precede production prefixes.
            ("mixed", "mixed", Test),
        ] {
            let found = read.mcp_find_with_lines(query, 1, Some(pin)).unwrap();
            assert_eq!(found.symbols.len(), 1, "{query}");
            assert!(found.has_more, "{query}: the second hit is lookahead");
            let declaration = &found.symbols[0].symbol.declaration;
            assert_eq!(declaration.name.as_deref(), Some(expected_name), "{query}");
            assert_eq!(declaration.role, expected_role, "{query}");
            let all = read.mcp_find_with_lines(query, 20, Some(pin)).unwrap();
            assert_eq!(all.symbols.len(), 2, "{query}");
            assert!(!all.has_more, "{query}");
            assert_eq!(all.symbols[0].symbol.declaration, *declaration, "{query}");
        }
        read.finish(()).unwrap();
    }

    #[test]
    fn interleaved_find_hits_keep_rank_lines_and_document_versions() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        // Name order ranks the prefix hits xa (a.js), xb (b.js), xc (a.js).
        std::fs::write(
            workspace.path().join("a.js"),
            "function xa() {}\n\nfunction xc() {}\n",
        )
        .unwrap();
        std::fs::write(workspace.path().join("b.js"), "\nfunction xb() {}\n").unwrap();
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let found = read.mcp_find_with_lines("x", 20, Some(pin)).unwrap();
        let hits: Vec<_> = found
            .symbols
            .iter()
            .map(|symbol| {
                (
                    symbol.symbol.declaration.name.as_deref().unwrap(),
                    symbol.source.document.document.path.as_str(),
                    symbol.source.lines.unwrap(),
                )
            })
            .collect();
        assert_eq!(
            hits,
            [
                ("xa", "a.js", McpLines { start: 1, end: 1 }),
                ("xb", "b.js", McpLines { start: 2, end: 2 }),
                ("xc", "a.js", McpLines { start: 3, end: 3 }),
            ]
        );
        assert_eq!(
            found.symbols[0].source.document,
            found.symbols[2].source.document
        );
        // Each hit's grouped result equals its independently read declaration.
        for symbol in &found.symbols {
            let declaration = read
                .mcp_declaration_with_lines(&symbol.symbol.declaration.syntax_id, Some(pin), false)
                .unwrap()
                .unwrap();
            assert_eq!(declaration.source.document, symbol.source.document);
            assert_eq!(declaration.source.lines, symbol.source.lines);
        }
        read.finish(()).unwrap();
    }

    #[test]
    fn hints_skip_test_code_for_production_callers_and_rank_by_proximity() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for (path, text) in [
            (
                "src/owner.js",
                "function Owner() { Target(); }\nfunction Target() {}\n",
            ),
            ("src/sibling.js", "function Target() {}\n"),
            ("lib/far.js", "function Target() {}\n"),
            ("src/x.test.js", "function Target() {}\n"),
            ("src/c.integration.test.js", "function Target() {}\n"),
            ("tests/t.js", "function Target() {}\n"),
            ("tests/owner.js", "function TestOwner() { Target(); }\n"),
        ] {
            let path = workspace.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let read = store.evidence_response().unwrap();
        let base = std::time::Instant::now();
        let hints = |name: &str| {
            let owner = read
                .mcp_find_with_lines(name, 20, Some(pin))
                .unwrap()
                .symbols
                .into_iter()
                .find(|symbol| symbol.symbol.declaration.name.as_deref() == Some(name))
                .unwrap();
            let outgoing = read
                .mcp_native_outgoing(
                    &owner.symbol.declaration.syntax_id,
                    Some(pin),
                    None,
                    &|| base,
                    base + std::time::Duration::from_secs(5),
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            let call = &outgoing.calls[0].selected;
            (
                call.candidates
                    .iter()
                    .map(|c| c.declaration.document.path.clone())
                    .collect::<Vec<_>>(),
                call.omitted,
            )
        };
        // Production caller: the same document, the same directory, then elsewhere;
        // test-code matches are not eligible and not counted as omitted.
        assert_eq!(
            hints("Owner"),
            (
                vec![
                    "src/owner.js".into(),
                    "src/sibling.js".into(),
                    "lib/far.js".into()
                ],
                Some(0)
            )
        );
        // Test caller: test code is eligible, nearest first.
        assert_eq!(
            hints("TestOwner"),
            (
                vec![
                    "tests/t.js".into(),
                    "lib/far.js".into(),
                    "src/c.integration.test.js".into(),
                    "src/owner.js".into(),
                    "src/sibling.js".into(),
                    "src/x.test.js".into(),
                ],
                Some(0)
            )
        );
        read.finish(()).unwrap();
    }

    #[test]
    fn malformed_top_ranked_hint_is_skipped_and_the_next_valid_one_shown() {
        // Proximity ranks src/near.js (same directory) above lib/far.js. After
        // the near match is made malformed, rank-first verification (#170)
        // skips it, shows the far match, and does not count the failed one.
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for (path, text) in [
            ("src/owner.js", "function Owner() { Target(); }\n"),
            ("src/near.js", "function Target() {}\n"),
            ("lib/far.js", "function Target() {}\n"),
        ] {
            let path = workspace.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
        let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let base = std::time::Instant::now();
        let hints = || {
            let read = store.evidence_response().unwrap();
            let owner = read
                .mcp_find_with_lines("Owner", 20, Some(pin))
                .unwrap()
                .symbols
                .into_iter()
                .find(|symbol| symbol.symbol.declaration.name.as_deref() == Some("Owner"))
                .unwrap();
            let outgoing = read
                .mcp_native_outgoing(
                    &owner.symbol.declaration.syntax_id,
                    Some(pin),
                    None,
                    &|| base,
                    base + std::time::Duration::from_secs(5),
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            read.finish(()).unwrap();
            let call = &outgoing.calls[0].selected;
            (
                call.candidates
                    .iter()
                    .map(|c| c.declaration.document.path.clone())
                    .collect::<Vec<_>>(),
                call.omitted,
            )
        };
        assert_eq!(
            hints(),
            (vec!["src/near.js".into(), "lib/far.js".into()], Some(0))
        );
        let db = store.cache_write().unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        assert_eq!(
            db.execute(
                "DELETE FROM native_version_headers WHERE syntax_id IN
                (SELECT d.syntax_id FROM native_version_declarations d
                 JOIN document_versions v ON v.vid=d.vid
                 WHERE d.name='Target' AND v.path='src/near.js')",
                [],
            )
            .unwrap(),
            1
        );
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        drop(db);
        assert_eq!(hints(), (vec!["lib/far.js".into()], Some(0)));
    }

    #[test]
    fn test_paths_follow_the_documented_conventions() {
        for path in [
            "tests/a.rs",
            "crate/tests/deep/a.rs",
            "src/test/java/a/B.java",
            "web/__tests__/a.js",
            "spec/a.rb",
            "src/http/tests.rs",
            "src/store/serving_holder_tests.rs",
            "src/a_test.rs",
            "pkg/test_a.py",
            "pkg/a_test.py",
            "pkg/conftest.py",
            "src/a/BTest.java",
            "src/a/BTests.java",
            "web/a.test.js",
            "web/a.spec.ts",
            "web/component.integration.test.ts",
            "web/a.b.spec.js",
        ] {
            assert!(crate::native_evidence::test_path(path), "{path}");
        }
        for path in [
            "src/store.rs",
            "src/testing.rs",
            "src/attest.rs",
            "pkg/testing.py",
            "pkg/contest.py",
            "src/a/Testable.java",
            "web/latest.js",
            "web/a.js",
            "testdata.js",
            "web/test.js",
            "web/a.testing.js",
            "src/a.b.rs",
        ] {
            assert!(!crate::native_evidence::test_path(path), "{path}");
        }
    }
}

#[cfg(test)]
mod source_range_tests {
    use super::{
        McpLines, McpSelectedLines, SOURCE_BYTES, SOURCE_LINES, mcp_lf_range, mcp_lines_for_range,
    };
    use crate::native_records::Range;

    #[test]
    fn selected_item_lines_reciprocate_lf_source_reads() {
        for bytes in [b"a\r\nb\n".as_slice(), b"a\nb", b"a\n", b"ab", b"\n"] {
            for start in 0..=bytes.len() {
                for end in start..=bytes.len() {
                    let range = Range { start, end };
                    let lines = mcp_lines_for_range(bytes, &range).unwrap().unwrap();
                    let (from, to) = mcp_lf_range(bytes, lines.start, lines.end).unwrap();
                    assert!(from <= start && end <= to, "{bytes:?} {range:?} {lines:?}");
                }
            }
        }
        let lines = |bytes: &[u8], start, end| mcp_lines_for_range(bytes, &Range { start, end });
        assert_eq!(
            lines(b"a\r\nb\n", 3, 4).unwrap(),
            Some(McpLines { start: 2, end: 2 })
        );
        assert_eq!(
            lines(b"a\r\nb\n", 1, 3).unwrap(),
            Some(McpLines { start: 1, end: 1 })
        );
        assert_eq!(
            lines(b"a\n", 2, 2).unwrap(),
            Some(McpLines { start: 1, end: 1 })
        );
        assert_eq!(
            lines(b"ab", 2, 2).unwrap(),
            Some(McpLines { start: 1, end: 1 })
        );
        assert_eq!(lines(b"", 0, 0).unwrap(), None);
        assert!(lines(b"a", 0, 2).is_err());
        assert!(lines(b"a", 1, 0).is_err());
        let many = "a\n".repeat(201);
        assert_eq!(
            lines(many.as_bytes(), 0, many.len()).unwrap(),
            Some(McpLines { start: 1, end: 201 })
        );
        assert!(mcp_lf_range(many.as_bytes(), 1, 201).is_err());
    }

    #[test]
    fn lf_inclusive_final_terminator_crlf_empty_and_exact_caps() {
        let bytes = b"a\r\nb\n";
        assert_eq!(mcp_lf_range(bytes, 1, 1).unwrap(), (0, 3));
        assert_eq!(mcp_lf_range(bytes, 2, 2).unwrap(), (3, 5));
        assert_eq!(mcp_lf_range(bytes, 1, 2).unwrap(), (0, 5));
        assert!(mcp_lf_range(bytes, 3, 3).is_err(), "no phantom final line");
        assert!(mcp_lf_range(b"", 1, 1).is_err());
        assert_eq!(mcp_lf_range(b"a", 1, 1).unwrap(), (0, 1));
        assert_eq!(mcp_lf_range(b"\n", 1, 1).unwrap(), (0, 1));
        assert!(mcp_lf_range(b"\n", 2, 2).is_err());
        assert_eq!(mcp_lf_range(&vec![b'a'; 16384], 1, 1).unwrap(), (0, 16384));
        assert!(mcp_lf_range(&vec![b'a'; 16385], 1, 1).is_err());
        let two_hundred = "x\n".repeat(200);
        assert_eq!(
            mcp_lf_range(two_hundred.as_bytes(), 1, 200).unwrap(),
            (0, 400)
        );
        assert!(mcp_lf_range(two_hundred.as_bytes(), 1, 201).is_err());
        assert!(mcp_lf_range(b"x", 2, 1).is_err());
        assert!(mcp_lf_range(b"x", 0, 1).is_err());
    }

    #[test]
    fn declaration_body_uses_exact_byte_cap_and_preserves_lf_lines() {
        let prefix = format!("{}\r\n", "é".repeat((SOURCE_BYTES - 2) / 2));
        let source = format!("earlier\n{prefix}omitted\nlast");
        let select = |start, end| {
            let cached = McpSelectedLines::new(source.as_bytes().to_vec());
            let span = cached.range(&Range { start, end }).unwrap();
            cached.declaration_body(start, span).unwrap()
        };
        // Begin in the middle of a line and keep the entire selected prefix.
        let body = select("earlier\né".len(), source.len());
        assert_eq!(body.text, prefix);
        assert_eq!(body.omitted_lines, 2);
        let last = select(source.len() - 1, source.len());
        assert_eq!(last.text, "last");
        assert_eq!(last.omitted_lines, 0);
    }

    #[test]
    fn declaration_body_uses_exact_line_cap() {
        let prefix = "x\n".repeat(SOURCE_LINES as usize);
        let mut bytes = prefix.as_bytes().to_vec();
        bytes.extend_from_slice(b"extra\n");
        let end = bytes.len();
        let cached = McpSelectedLines::new(bytes);
        let lines = cached.range(&Range { start: 0, end }).unwrap();
        let body = cached.declaration_body(0, lines).unwrap();
        assert_eq!(body.text, prefix);
        assert_eq!(body.omitted_lines, 1);
    }
}

#[cfg(all(test, feature = "test-support"))]
pub(crate) mod find_scope_tests {
    use super::*;
    use crate::model::IndexOptions;
    use std::sync::{Arc, atomic::AtomicBool};

    thread_local! {
        static STATEMENTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "C" fn count_statement(
        _mask: std::ffi::c_uint,
        _context: *mut std::ffi::c_void,
        _statement: *mut std::ffi::c_void,
        _sql: *mut std::ffi::c_void,
    ) -> std::ffi::c_int {
        STATEMENTS.with(|count| count.set(count.get() + 1));
        0
    }

    /// Run `body` and return how many SQL statements the connection started.
    pub(crate) fn statements<T>(db: &Connection, body: impl FnOnce() -> T) -> (T, u64) {
        STATEMENTS.with(|count| count.set(0));
        // SAFETY: the callback only touches thread-local state, and the trace
        // is removed before the connection is used again.
        let handle = unsafe { db.handle() };
        unsafe {
            rusqlite::ffi::sqlite3_trace_v2(
                handle,
                rusqlite::ffi::SQLITE_TRACE_STMT,
                Some(count_statement),
                std::ptr::null_mut(),
            );
        }
        let out = body();
        unsafe { rusqlite::ffi::sqlite3_trace_v2(handle, 0, None, std::ptr::null_mut()) };
        (out, STATEMENTS.with(std::cell::Cell::get))
    }

    /// `per_language` filler documents in each language, plus `a.js` (Alpha).
    fn fixture(per_language: usize) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
        let mut files = vec![("a.js".to_owned(), "function Alpha() {}\n".to_owned())];
        for i in 0..per_language {
            files.extend([
                (format!("f{i}.js"), format!("function F{i}() {{}}\n")),
                (format!("p{i}.py"), format!("def p{i}():\n    pass\n")),
                (format!("r{i}.rs"), format!("fn r{i}() {{}}\n")),
                (
                    format!("J{i}.java"),
                    format!("class J{i} {{ void m{i}() {{}} }}\n"),
                ),
            ]);
        }
        indexed(&files)
    }

    pub(crate) fn indexed(
        files: &[(String, String)],
    ) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        for (path, text) in files {
            std::fs::write(root.join(path), text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), root).unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(root.to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        (state, workspace, store, pin)
    }

    #[test]
    fn scope_statement_count_is_independent_of_document_count() {
        let measure = |per_language| {
            let (_state, _workspace, store, pin) = fixture(per_language);
            let read = store.evidence_response().unwrap();
            let selected = store.read_revision_for(&read.db, None, true).unwrap();
            let (scope, scope_statements) = statements(&read.db, || {
                read.mcp_find_scope(&selected, &mut || Ok(())).unwrap()
            });
            let documents = scope.scopes.len() as u64;
            let (found, find_statements) = statements(&read.db, || {
                read.mcp_find_in("Alpha", 20, Some(pin), None).unwrap()
            });
            assert_eq!(found.symbols.len(), 1);
            read.finish(()).unwrap();
            (documents, scope_statements, find_statements)
        };
        let (small_docs, small_scope, small_find) = measure(2);
        let (large_docs, large_scope, large_find) = measure(10);
        assert!(large_docs >= small_docs * 4, "{small_docs} vs {large_docs}");
        assert_eq!(small_scope, large_scope);
        assert!(small_scope <= 3, "scope statements: {small_scope}");
        assert_eq!(small_find, large_find);
    }

    /// The previous per-document implementation, kept as the oracle.
    fn reference(
        read: &EvidenceResponse,
        selected: &ReadRevision,
    ) -> (
        [[u64; 5]; 5],
        BTreeMap<String, crate::native_records::Coverage>,
    ) {
        use crate::native_records::DocumentKey;
        let keys = read
            .db
            .prepare(
                "SELECT s.id,m.language,m.path FROM revision_documents m
            JOIN native_source_sets s ON 1=1
            WHERE m.revision_id=?1 ORDER BY s.id,m.language,m.path",
            )
            .unwrap()
            .query_map([&selected.key], |row| {
                Ok(DocumentKey {
                    source_set_id: row.get(0)?,
                    language: row.get(1)?,
                    path: row.get(2)?,
                })
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let mut counts = [[0_u64; 5]; 5];
        let mut coverage = BTreeMap::new();
        for key in keys {
            let scope = v8_native_scope_for(&read.db, &key, selected)
                .unwrap()
                .unwrap();
            let row = read_native_coverage_v8(&read.db, &scope).unwrap();
            let language = crate::semantic_records::language_order(&row.language).unwrap();
            if row.selected {
                counts[language][0] += 1;
                counts[language][match row.state.as_str() {
                    "complete" => 1,
                    "partial" => 2,
                    _ => 3,
                }] += 1;
            } else {
                counts[language][4] += 1;
            }
            coverage.insert(scope.version_id.clone(), row);
        }
        (counts, coverage)
    }

    #[test]
    fn grouped_scope_matches_the_per_document_reference() {
        let (_state, _workspace, store, pin) = fixture(2);
        let read = store.evidence_response().unwrap();
        let selected = store.read_revision_for(&read.db, None, true).unwrap();
        let (counts, coverage) = reference(&read, &selected);
        let scope = read.mcp_find_scope(&selected, &mut || Ok(())).unwrap();
        assert_eq!(scope.counts, counts);
        assert!(counts[..4].iter().all(|language| language[0] > 0));
        assert_eq!(counts[4], [0; 5]);
        assert_eq!(
            scope.scopes.keys().collect::<Vec<_>>(),
            coverage.keys().collect::<Vec<_>>()
        );
        for (version, expected) in &coverage {
            let validated = read.mcp_validated_coverage(&scope.scopes[version]).unwrap();
            assert_eq!(&validated, expected);
        }
        let found = read.mcp_find_in("Alpha", 20, Some(pin), None).unwrap();
        assert_eq!(found.scope, counts);
        assert_eq!(found.symbols.len(), 1);
        assert_eq!(found.symbols[0].coverage.document_path, "a.js");
        read.finish(()).unwrap();
    }

    fn set_coverage(store: &Store, path: &str) {
        let writer = store.publication_for_tests().unwrap();
        store
            .mcp_set_coverage_for_tests(&writer, path, false, "failed")
            .unwrap();
    }

    #[test]
    fn coverage_defect_fails_typed_only_for_hydrated_documents() {
        let (_state, _workspace, store, pin) = fixture(1);
        set_coverage(&store, "f0.js");
        let read = store.evidence_response().unwrap();
        let found = read
            .mcp_find_in("Alpha", 20, Some(pin), None)
            .expect("a defect in a document no hit reaches does not fail the call");
        assert_eq!(found.symbols.len(), 1);
        let error = read.mcp_find_in("F0", 20, Some(pin), None).err().unwrap();
        assert!(
            error.downcast_ref::<SelectedIntegrity>().is_some(),
            "{error:#}"
        );
        assert!(format!("{error:#}").contains("inconsistent native coverage tuple"));
        drop(read);
        set_coverage(&store, "a.js");
        let read = store.evidence_response().unwrap();
        let error = read
            .mcp_find_in("Alpha", 20, Some(pin), None)
            .err()
            .unwrap();
        assert!(error.downcast_ref::<SelectedIntegrity>().is_some());
    }

    /// A target, a file that calls it and one that does not, in JavaScript and in TypeScript, and
    /// `others` more files of each.
    fn callers(others: usize) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
        let mut files = vec![
            ("target.js", "export function target() {}\n"),
            (
                "calls.js",
                "import { target } from './target.js';\nfunction one() { target(); }\n",
            ),
            (
                "calls.ts",
                "import { target } from './target.js';\nfunction two() { target(); }\n",
            ),
            ("quiet.js", "function three() {}\n"),
            ("quiet.ts", "function target() {}\n"),
            ("other.py", "def target():\n    pass\n"),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
        .collect::<Vec<_>>();
        for i in 0..others {
            files.push((format!("more{i}.js"), format!("function j{i}() {{}}\n")));
            files.push((format!("more{i}.ts"), format!("function t{i}() {{}}\n")));
        }
        indexed(&files)
    }

    /// The previous scan of a callers' search, file by file, kept as the oracle.
    fn incoming_scope_by_file(
        read: &EvidenceResponse,
        selected: &ReadRevision,
        selected_key: &crate::native_records::DocumentKey,
        sources: Option<&BTreeSet<crate::native_records::DocumentKey>>,
    ) -> Result<[[u64; 5]; 5]> {
        use crate::native_records::DocumentKey;
        let other_language = crate::semantic_records::language_group(&selected_key.language)
            .iter()
            .find(|&&language| language != selected_key.language);
        let mut scope_counts = [[0_u64; 5]; 5];
        let keys = read.db.prepare(
            "SELECT language,path FROM revision_documents m JOIN native_source_sets s ON s.id=?2 WHERE m.revision_id=?1 AND m.language IN (?3,?4) ORDER BY path"
        )?.query_map(params![selected.key, selected_key.source_set_id, selected_key.language, other_language], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (language, path) in keys {
            let Some(language_index) = crate::semantic_records::language_order(&language) else {
                return Err(read.corrupt_evidence("store_unavailable: invalid selected language"));
            };
            let key = DocumentKey {
                source_set_id: selected_key.source_set_id.clone(),
                language,
                path,
            };
            let scope = v8_native_scope_for(&read.db, &key, selected)?
                .ok_or_else(|| read.corrupt_evidence("store_unavailable: incoming scope absent"))?;
            let coverage = read_native_coverage_v8(&read.db, &scope)?;
            if !(coverage.revision_id == scope.native_revision_id
                && coverage.producer_id == scope.producer_id
                && coverage.language == key.language
                && coverage.source_set_id == key.source_set_id
                && coverage.document_path == key.path)
            {
                return Err(
                    read.corrupt_evidence("store_unavailable: incoming coverage identity mismatch")
                );
            }
            let valid = match coverage.state.as_str() {
                "notRequested" => {
                    !coverage.requested && !coverage.selected && coverage.diagnostic.is_none()
                }
                "omitted" | "unsupported" => {
                    coverage.requested && !coverage.selected && coverage.diagnostic.is_some()
                }
                "failed" | "partial" => {
                    coverage.requested && coverage.selected && coverage.diagnostic.is_some()
                }
                "complete" => {
                    coverage.requested && coverage.selected && coverage.diagnostic.is_none()
                }
                _ => false,
            };
            let manifest: (bool, String) = read.db.prepare_cached(
                "SELECT m.coverage_selected,m.coverage_state FROM revision_documents m JOIN document_versions d ON d.vid=m.vid JOIN native_source_sets s ON s.id=?3 WHERE m.revision_id=?1 AND d.id=?2 AND m.language=?4 AND m.path=?5",
            )?.query_row(
                params![selected.key, scope.version_id, key.source_set_id, key.language, key.path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !(valid && manifest.0 == coverage.selected && manifest.1 == coverage.state) {
                return Err(read
                    .corrupt_evidence("store_unavailable: inconsistent incoming coverage tuple"));
            }
            let counts = &mut scope_counts[language_index];
            if sources.is_none_or(|sources| sources.contains(&key)) {
                if coverage.selected {
                    counts[0] += 1;
                    counts[match coverage.state.as_str() {
                        "complete" => 1,
                        "partial" => 2,
                        _ => 3,
                    }] += 1;
                } else {
                    counts[4] += 1;
                }
            }
        }
        Ok(scope_counts)
    }

    /// Changes a published index in a way that publication never would.
    fn damage(store: &Store, sql: &str) {
        let db = store.cache_write().unwrap();
        for (pragma, on) in [("foreign_keys", "OFF"), ("ignore_check_constraints", "ON")] {
            db.pragma_update(None, pragma, on).unwrap();
        }
        assert!(db.execute(sql, []).unwrap() >= 1, "{sql}");
        for (pragma, on) in [("foreign_keys", "ON"), ("ignore_check_constraints", "OFF")] {
            db.pragma_update(None, pragma, on).unwrap();
        }
    }

    /// The target's callers, or the typed corruption that the search ends with.
    fn incoming(read: &EvidenceResponse, pin: IndexPin) -> Result<Option<McpIncomingWithLines>> {
        let selected = read.selected(None)?;
        let target: Vec<u8> = read.db.query_row(
            "SELECT d.syntax_id FROM native_version_declarations d
             JOIN revision_documents m ON m.vid=d.vid
             WHERE m.revision_id=?1 AND m.path='target.js' AND d.name='target'",
            [&selected.key],
            |row| row.get(0),
        )?;
        let target = id_codec::decode_sid(&target)?;
        Ok(read
            .mcp_native_incoming(&target, Some(pin), None, None, &mut || Ok(()))?
            .map(|found| found.relation))
    }

    fn document_key(
        store: &Store,
        language: &str,
        path: &str,
    ) -> crate::native_records::DocumentKey {
        let source_set_id = store
            .cache_write()
            .unwrap()
            .query_row("SELECT id FROM native_source_sets", [], |row| row.get(0))
            .unwrap();
        crate::native_records::DocumentKey {
            source_set_id,
            language: language.to_owned(),
            path: path.to_owned(),
        }
    }

    /// The counts of the scan and of its file-by-file reference, or the error of both.
    fn compare(
        read: &EvidenceResponse,
        selected: &ReadRevision,
        target: &crate::native_records::DocumentKey,
        sources: Option<&BTreeSet<crate::native_records::DocumentKey>>,
        what: &str,
    ) -> std::result::Result<[[u64; 5]; 5], String> {
        let old = incoming_scope_by_file(read, selected, target, sources);
        let new = read.mcp_incoming_scope(selected, target, sources, &mut || Ok(()));
        match (old, new) {
            (Ok(old), Ok(new)) => {
                assert_eq!(new, old, "{what}");
                Ok(new)
            }
            (Err(old), Err(new)) => {
                assert!(new.is::<SelectedIntegrity>(), "{what}: {new:#}");
                assert_eq!(new.to_string(), old.to_string(), "{what}");
                Err(new.to_string())
            }
            (old, new) => panic!("{what}: {old:?} became {new:?}"),
        }
    }

    /// #2065: the pass over all files counts what the previous file-by-file one counted, and
    /// ends with the same error for a defect in any searched file, with a caller or without.
    #[test]
    fn a_callers_scope_matches_the_file_by_file_reference() {
        let document = |state: &str, requested: u8, selected: u8, diagnostic: &str| {
            format!(
                "UPDATE revision_documents SET coverage_state='{state}',coverage_requested={requested},
                 coverage_selected={selected},coverage_diagnostic={diagnostic} WHERE path='PATH'"
            )
        };
        let vid = "vid=(SELECT vid FROM revision_documents WHERE path='PATH')";
        let changes = [
            ("nothing", String::new(), true),
            ("partial", document("partial", 1, 1, "'x'"), true),
            ("failed", document("failed", 1, 1, "'x'"), true),
            ("omitted", document("omitted", 1, 0, "'x'"), true),
            ("unsupported", document("unsupported", 1, 0, "'x'"), true),
            (
                "not requested",
                document("notRequested", 0, 0, "NULL"),
                true,
            ),
            ("unknown state", document("bogus", 1, 1, "NULL"), false),
            ("wrong state", document("failed", 1, 1, "NULL"), false),
            ("wrong selected", document("complete", 1, 0, "NULL"), false),
            ("wrong requested", document("complete", 0, 1, "NULL"), false),
            ("wrong diagnostic", document("complete", 1, 1, "'x'"), false),
            (
                "no version",
                format!("DELETE FROM document_versions WHERE {vid}"),
                false,
            ),
            (
                "version of another file",
                format!("UPDATE document_versions SET path='elsewhere.js' WHERE {vid}"),
                false,
            ),
            (
                "version of another language",
                format!("UPDATE document_versions SET language='rust' WHERE {vid}"),
                false,
            ),
            (
                "no roles",
                format!("DELETE FROM native_version_coverage_roles WHERE {vid}"),
                true,
            ),
            (
                "unknown role kind",
                format!(
                    "UPDATE native_version_coverage_roles SET role_kind='bogus' WHERE role_kind='observed' AND {vid}"
                ),
                false,
            ),
            (
                "role gap",
                format!(
                    "UPDATE native_version_coverage_roles SET ordinal=ordinal+7 WHERE role_kind='supported' AND {vid}"
                ),
                false,
            ),
            (
                "role gap in the middle",
                format!(
                    "UPDATE native_version_coverage_roles SET ordinal=2 WHERE role_kind='supported' AND ordinal=1 AND {vid}"
                ),
                false,
            ),
        ];
        // Python is searched alone, JavaScript and TypeScript together.
        for (path, language) in [
            ("calls.js", "javascript"),
            ("quiet.ts", "typescript"),
            ("other.py", "python"),
        ] {
            for (what, sql, valid) in &changes {
                let (_state, _workspace, store, _) = callers(1);
                let [js, py] = [("javascript", "target.js"), ("python", "other.py")]
                    .map(|(language, path)| document_key(&store, language, path));
                let some = BTreeSet::from([
                    document_key(&store, "typescript", "calls.ts"),
                    document_key(&store, "javascript", "quiet.js"),
                    document_key(&store, language, path),
                ]);
                // The revision is selected before the damage, so the scan must find it itself.
                let selected = store.evidence_response().unwrap().selected(None).unwrap();
                if !sql.is_empty() {
                    damage(&store, &sql.replace("PATH", path));
                }
                let read = store.evidence_response().unwrap();
                for (target, searched) in [(&js, path != "other.py"), (&py, path == "other.py")] {
                    for sources in [None, Some(&some)] {
                        let what = format!("{what} in {path}, target in {}", target.path);
                        let found = compare(&read, &selected, target, sources, &what);
                        assert_eq!(found.is_ok(), *valid || !searched, "{what}: {found:?}");
                        if let (Ok(counts), None) = (&found, sources) {
                            // Column 0 counts the files that 1 to 3 count again.
                            let files: u64 = counts.iter().flat_map(|row| &row[1..]).sum();
                            assert_eq!(files, if target.path == "other.py" { 1 } else { 7 });
                        }
                    }
                }
            }
        }
    }

    /// Two states that the scan does not have to tell apart, because no such index is opened: a
    /// revision of another source set, and one path that is a file in two languages.
    #[test]
    fn an_index_with_a_foreign_revision_or_a_shared_path_is_not_opened() {
        for (sql, expected) in [
            (
                "UPDATE native_revisions SET source_set_id='elsewhere'",
                "missing native pair metadata",
            ),
            (
                "UPDATE revision_documents SET path='calls.js' WHERE path='calls.ts'",
                "duplicate captured source path",
            ),
        ] {
            let (_state, _workspace, store, _) = callers(0);
            damage(&store, sql);
            let error = store.evidence_response().err().expect(sql);
            assert!(format!("{error:#}").contains(expected), "{sql}: {error:#}");
        }
    }

    /// The scan and its reference agree when the index also has the files of older revisions.
    #[test]
    fn a_callers_scope_matches_with_older_revisions() {
        let (_state, _workspace, store, _) = callers(1);
        // Another revision, whose files are damaged: a scan of the current one never reads them.
        damage(
            &store,
            "INSERT INTO revision_documents SELECT 'older',language,path,vid,gid,cid,capture_stat,
             0,1,'complete',NULL,ordinal,class_complete,unclear_module FROM revision_documents",
        );
        let target = document_key(&store, "javascript", "target.js");
        let some = BTreeSet::from([
            document_key(&store, "javascript", "calls.js"),
            document_key(&store, "typescript", "quiet.ts"),
        ]);
        let read = store.evidence_response().unwrap();
        let selected = read.selected(None).unwrap();
        for (sources, files) in [(None, 7), (Some(&some), 2)] {
            let counts = compare(&read, &selected, &target, sources, "older").unwrap();
            assert_eq!(counts.iter().flat_map(|row| &row[1..]).sum::<u64>(), files);
        }

        let (_state, workspace, store, first) = callers(1);
        let edit = |text: &str| {
            std::fs::write(workspace.path().join("quiet.ts"), text).unwrap();
            crate::index_coordinator::reconcile_workspace(
                &store,
                &IndexOptions::new(workspace.path().to_owned()),
                &Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap()
            .0
        };
        let second = edit("function target() {}\nfunction more() {}\n");
        let third = edit("function target() {}\nfunction another() {}\n");
        assert!(first != second && second != third);
        let read = store.evidence_response().unwrap();
        let selected = read.selected(None).unwrap();
        let target = document_key(&store, "javascript", "target.js");
        let some = BTreeSet::from([document_key(&store, "typescript", "quiet.ts")]);
        for sources in [None, Some(&some)] {
            compare(&read, &selected, &target, sources, "after two edits").unwrap();
        }
        // The whole search: all callers, and those of one file.
        let found = incoming(&read, third).unwrap().unwrap();
        assert_eq!(found.calls.len(), 2);
        let only = BTreeSet::from([document_key(&store, "typescript", "calls.ts")]);
        let id = &found.selected.selected.declaration.syntax_id;
        let found = read
            .mcp_native_incoming(id, Some(third), None, Some(&only), &mut || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(found.relation.calls.len(), 1);
        assert_eq!(found.relation.calls[0].coverage.document_path, "calls.ts");
    }

    /// Both statements search the index for the languages and do not sort.
    #[test]
    fn a_callers_scope_reads_only_the_searched_languages() {
        let (_state, _workspace, store, _) = callers(0);
        let read = store.evidence_response().unwrap();
        for sql in [INCOMING_FILES, INCOMING_FILE_ROLES] {
            let plan = read
                .db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(params!["r", "rust", None::<String>], |row| {
                    row.get::<_, String>(3)
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n");
            assert!(plan.contains("(revision_id=? AND language=?)"), "{plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        }
    }

    /// #2065: a damaged file without a caller still ends the search with typed corruption.
    #[test]
    fn a_callers_search_checks_the_files_without_a_caller() {
        for sql in [
            "UPDATE revision_documents SET coverage_selected=0 WHERE path='quiet.js'",
            "UPDATE native_version_coverage_roles SET ordinal=ordinal+7 WHERE role_kind='supported'
             AND vid=(SELECT vid FROM revision_documents WHERE path='quiet.js')",
            "DELETE FROM document_versions WHERE path='quiet.js'",
        ] {
            let (_state, _workspace, store, pin) = callers(0);
            damage(&store, sql);
            let read = store.evidence_response().unwrap();
            let error = incoming(&read, pin).err().expect(sql);
            assert!(error.is::<SelectedIntegrity>(), "{sql}: {error:#}");
        }
    }

    /// The count of same-name declarations covers the files with usable coverage, and only those
    /// of the selected revision: `target.js` and `quiet.ts` declare the name, `other.py` is of
    /// another language.
    #[test]
    fn a_callers_search_counts_the_name_in_usable_files_of_its_revision() {
        let count = |store: &Store, pin| {
            let read = store.evidence_response().unwrap();
            incoming(&read, pin)
                .unwrap()
                .unwrap()
                .same_name_declarations
        };
        let (_state, _workspace, store, pin) = callers(0);
        assert_eq!(count(&store, pin), 2);
        damage(
            &store,
            "INSERT INTO revision_documents SELECT 'another',language,path,vid,gid,cid,capture_stat,
             coverage_requested,coverage_selected,coverage_state,coverage_diagnostic,ordinal,
             class_complete,unclear_module FROM revision_documents WHERE path='quiet.ts'",
        );
        assert_eq!(count(&store, pin), 2);
        damage(
            &store,
            "UPDATE revision_documents SET coverage_state='failed',coverage_diagnostic='x' WHERE path='quiet.ts'",
        );
        assert_eq!(count(&store, pin), 1);

        let (_state, workspace, store, old) = callers(0);
        std::fs::write(
            workspace.path().join("quiet.ts"),
            "function target() {}\nfunction more() {}\n",
        )
        .unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &IndexOptions::new(workspace.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        assert_ne!(pin, old);
        assert_eq!(count(&store, pin), 2);
    }

    /// #2065: a callers' search runs as many statements among many files as among a few, and
    /// asks for its deadline while it reads them.
    #[test]
    fn a_callers_search_runs_no_statement_for_each_file() {
        let measure = |others: usize| {
            let (_state, _workspace, store, pin) = callers(others);
            let read = store.evidence_response().unwrap();
            let (found, ran) = statements(&read.db, || incoming(&read, pin).unwrap().unwrap());
            assert_eq!(found.calls.len(), 2);
            assert_eq!(found.same_name_declarations, 2);
            let selected = read.selected(None).unwrap();
            let document = &found.selected.selected.declaration.document;
            let mut asked = 0;
            read.mcp_incoming_scope(&selected, document, None, &mut || {
                asked += 1;
                Ok(())
            })
            .unwrap();
            // The deadline is asked for with each file, and then with each of their roles.
            let files = 5 + 2 * others;
            let roles: i64 = read
                .db
                .query_row(
                    "SELECT count(*) FROM revision_documents m
                     JOIN native_version_coverage_roles c ON c.vid=m.vid
                     WHERE m.revision_id=?1 AND m.language IN ('javascript','typescript')",
                    [&selected.key],
                    |row| row.get(0),
                )
                .unwrap();
            let roles = usize::try_from(roles).unwrap();
            assert!(roles >= 2 * files, "{roles}");
            assert_eq!(asked, files + roles);
            for last in [2, files + 2] {
                let mut left = last;
                let stopped = read.mcp_incoming_scope(&selected, document, None, &mut || {
                    left -= 1;
                    ensure!(left > 0, "deadline_exceeded: test");
                    Ok(())
                });
                assert!(stopped.unwrap_err().to_string().contains("deadline"));
                assert_eq!(left, 0);
            }
            ran
        };
        assert_eq!(measure(0), measure(20));
    }
}

/// [`REFERENCE_PAYLOADS`] of the documents `d` that the SQL `$documents` gives.
macro_rules! reference_payloads {
    ($documents:literal) => {
        concat!(
            "WITH payloads AS (
            SELECT d.vid,v.id AS version_id,v.content_hash,d.language,d.path,
                n.source_set_id AS source_set,c.payload_id,c.tuple_id,c.producer_id,
                c.revision_id AS reading,b.native_revision_id AS native,o.basis_pin,
                b.published_index_revision AS basis_revision,pd.pending AS source_pending
            FROM ",
            $documents,
            "
            JOIN native_revisions n ON n.id=d.revision_id
            JOIN document_versions v ON v.vid=d.vid
            JOIN json_each(?2) producer ON producer.key=d.language
            LEFT JOIN semantic_projection_origins o ON o.revision_id=d.revision_id AND o.producer_id=producer.value
            LEFT JOIN semantic_projection_documents pd ON pd.revision_id=o.revision_id
                AND pd.producer_id=o.producer_id AND pd.language=d.language AND pd.path=d.path
            JOIN semantic_coverage c ON c.revision_id=coalesce(o.basis_pin,d.revision_id)
                AND c.producer_id=producer.value AND c.language=d.language AND c.path=d.path
            JOIN native_revisions b ON b.id=c.revision_id AND b.source_set_id=n.source_set_id
            JOIN semantic_payloads p ON p.payload_id=c.payload_id
            WHERE d.revision_id=?1 AND c.selected=1
              AND (?4 IS NULL OR d.path IN (SELECT value FROM json_each(?4)))
              AND c.state IN ('complete','partial') AND pd.pending IS NOT 1
              AND ((d.coverage_selected=1 AND p.version_id=v.id)
                OR (o.basis_pin IS NOT NULL AND pd.pending IS NULL))
        )"
        )
    };
}

/// The selected producer payloads a reference read joins: `?1` is the selected revision,
/// `?2` the JSON map of selected producers by language and `?4`, when not null, the JSON
/// array of source paths a display read selects (#1743).
const REFERENCE_PAYLOADS: &str = reference_payloads!("revision_documents d");

/// [`REFERENCE_PAYLOADS`] of only the documents whose evidence, at any revision, has a use of the
/// declaration `?3`: found from its ID, not by reading every document's evidence (#2160). It steps
/// from one payload to the next, because `DISTINCT` would read every use.
const TARGET_PAYLOADS: &str = reference_payloads!(
    "(WITH RECURSIVE named(payload_id) AS (
                SELECT min(payload_id)
                FROM semantic_references INDEXED BY semantic_references_target
                WHERE declared_internal_syntax_id=?3 AND site='use'
                UNION ALL
                SELECT (SELECT min(next.payload_id)
                  FROM semantic_references next INDEXED BY semantic_references_target
                  WHERE next.declared_internal_syntax_id=?3 AND next.site='use'
                    AND next.payload_id>named.payload_id)
                FROM named WHERE named.payload_id IS NOT NULL)
              SELECT DISTINCT used.language,used.path FROM named
              CROSS JOIN semantic_coverage used INDEXED BY semantic_coverage_payload
                ON used.payload_id=named.payload_id) used
            CROSS JOIN revision_documents d ON d.language=used.language AND d.path=used.path"
);

/// #1690: an index-served bound on a directional read's matching rows, before any sort: at
/// most `?6` rows of `filter` (its subjects in `?3`) are visited, with no ORDER BY. `?4` and
/// `?5` are the display path filters, null here.
fn reference_bound_sql(filter: &str) -> String {
    format!(
        "{REFERENCE_PAYLOADS}, matching AS ({filter})
        SELECT count(*) FROM (SELECT 1 FROM matching WHERE ?5 IS NULL LIMIT ?6)"
    )
}

/// One selected producer reference read: `filter` is the `matching` CTE (its subjects in
/// `?3`), `columns` the selected columns and `proofs` any further joins they need. `?5`, when
/// not null, is the JSON array of destination paths a display read selects (#1743), and
/// `?6` the JSON array of the fact rows to keep. The order is the #1690 stream order within
/// each subject: with `segments`, its producer calls before its producer references.
fn reference_sql(filter: &str, columns: &str, proofs: &str, segments: bool) -> String {
    let segment = if segments { "r.is_call DESC," } else { "" };
    // Current rows must reach a current declaration. A projection instead follows
    // the publisher's endpoint disposition for this producer at the same basis, in
    // addition to checking the endpoint's native version (Decision 0021 D4).
    // Keep damaged rows visible to the decoder: as in semantic_projection_for, a
    // current document covered by the projecting producer must have a disposition.
    format!(
        "{REFERENCE_PAYLOADS}, matching AS ({filter})
        SELECT {columns}
        FROM matching m
        JOIN semantic_producer_references r ON r.rowid=m.fact_row
        LEFT JOIN native_version_declarations owner ON owner.vid=m.vid AND owner.syntax_id=r.owner_id
        LEFT JOIN revision_documents td ON td.revision_id=?1 AND td.language=r.target_language AND td.path=r.target_path
        LEFT JOIN native_version_declarations target ON target.vid=td.vid AND target.syntax_id=r.target_id
        LEFT JOIN revision_documents old
          ON old.revision_id=m.basis_pin AND old.language=td.language AND old.path=td.path AND old.vid=td.vid
        LEFT JOIN semantic_projection_documents endpoint
          ON m.basis_pin IS NOT NULL AND endpoint.revision_id=td.revision_id
          AND endpoint.producer_id=m.producer_id AND endpoint.language=td.language AND endpoint.path=td.path
        LEFT JOIN semantic_revision_producers target_producer
          ON m.basis_pin IS NOT NULL AND target_producer.revision_id=td.revision_id AND target_producer.id=m.producer_id
        LEFT JOIN semantic_producer_languages target_language
          ON target_language.id=target_producer.id AND target_language.version=target_producer.version
          AND target_language.language=td.language
        LEFT JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
        LEFT JOIN semantic_basis b ON b.payload_id=p.payload_id AND b.basis_id=p.basis_id
        LEFT JOIN semantic_coverage_freshness f ON f.revision_id=m.reading AND f.tuple_id=m.tuple_id AND f.basis_id=b.basis_id
        {proofs}
        WHERE (?6 IS NULL OR m.fact_row IN (SELECT value FROM json_each(?6)))
          AND (?5 IS NULL OR r.target_path IN (SELECT value FROM json_each(?5)))
          AND ((m.basis_pin IS NOT NULL AND m.source_pending IS NULL)
          OR (target_language.language IS NOT NULL AND endpoint.pending IS NULL)
          OR ((m.basis_pin IS NULL OR (old.vid IS NOT NULL AND endpoint.pending=0))
            AND (target.syntax_id IS NULL OR (f.freshness IS NOT 'stale' AND NOT EXISTS (
                SELECT 1 FROM semantic_references nr
                JOIN native_version_references nv INDEXED BY native_version_references_span
                  ON nv.vid=m.vid AND nv.id=nr.reference_id
                JOIN semantic_provenance np ON np.payload_id=nr.payload_id AND np.ordinal=nr.provenance_ordinal
                JOIN semantic_coverage_freshness nf ON nf.revision_id=m.reading AND nf.tuple_id=m.tuple_id AND nf.basis_id=np.basis_id
                WHERE nr.payload_id=m.payload_id AND nr.site='use' AND nr.resolution='resolved'
                  AND nr.declared_kind='internal' AND nf.freshness<>'stale'
                  AND nv.start_byte=r.start_byte AND nv.end_byte=r.end_byte
                  AND nr.start_byte=r.start_byte AND nr.end_byte=r.end_byte
                  AND nr.declared_internal_language=r.target_language AND nr.declared_internal_path=r.target_path
                  AND nr.declared_internal_syntax_id=r.target_id
            )))))
        ORDER BY m.subject,{segment}m.path,m.language,r.start_byte,r.end_byte,r.target_language,r.target_path,r.target_id"
    )
}
