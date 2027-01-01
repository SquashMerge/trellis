//! Immutable native-N / validated semantic-basis-P selection and atomic catch-up.
use super::*;
pub(super) mod context;
mod continuation;
mod copy;
mod local_targets;
#[cfg(feature = "test-support")]
pub(in crate::store) mod oracle;
pub(crate) mod retained_batch;
#[cfg(test)]
mod retained_batch_tests;
#[cfg(test)]
mod tests;
pub(crate) mod unit_read;
#[cfg(test)]
mod unit_read_tests;
pub(crate) mod witness;
mod witness_preparation;
pub(crate) use continuation::HeldIndexRead;
pub(crate) use copy::CopyFilter;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingSemanticSelection {
    pub producer_id: String,
    pub batch_id: i64,
    pub captured_pin: IndexPin,
    pub basis_pin: IndexPin,
    /// A selected delta's base raw batch and its captured pin C (#1416).
    pub base: Option<(i64, IndexPin)>,
}

#[cfg(all(test, feature = "test-support"))]
mod architecture_fingerprint_tests {
    use super::*;

    // Only the inventory columns are needed: this tests the stable join, not import validation.
    fn inventory() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE semantic_producers(id,version,executable_hash,kind,position_encoding,identity_kind);
             CREATE TABLE semantic_revision_producers(revision_id,id,version,context_mode,context_trust,context_input_hash);
             CREATE TABLE semantic_producer_languages(id,version,language,ordinal);
             CREATE TABLE semantic_requested_producers(revision_id,id,version,executable_hash);
             CREATE TABLE semantic_requested_producer_languages(revision_id,id,language,ordinal);
             CREATE TABLE semantic_raw_batches(batch_id,producer_id,producer_version,profile_id,source_set_id,captured_revision,source_manifest_hash,descriptor_sha256,decoder_version);
             CREATE TABLE semantic_revision_raw_selections(revision_id,producer_id,batch_id,captured_pin);
             INSERT INTO semantic_producers VALUES('p','v1','exe','semantic','utf8','executable'),('q','v1','exe','semantic','utf8','executable');
             INSERT INTO semantic_revision_producers VALUES('P','p','v1','fullCaptured',NULL,NULL),('P','q','v1','fullCaptured',NULL,NULL);
             INSERT INTO semantic_producer_languages VALUES('p','v1','rust',0),('p','v1','typescript',1),('q','v1','rust',0);
             INSERT INTO semantic_requested_producers VALUES('P','p','v1','exe'),('P','q','v1','exe');
             INSERT INTO semantic_requested_producer_languages VALUES('P','p','rust',0),('P','p','typescript',1),('P','q','rust',0);
             INSERT INTO semantic_raw_batches VALUES(7,'p','v1','profile','source','captured','manifest','descriptor','decoder');
             INSERT INTO semantic_revision_raw_selections VALUES('P','p',7,'capture-pin');"
        ).unwrap();
        db
    }

    #[test]
    fn architecture_incremental_all_producer_identity_components() {
        let db = inventory();
        let baseline = architecture_inventory_fingerprints(&db, "P").unwrap();
        for sql in [
            "UPDATE semantic_producers SET id='new' WHERE id='q'; UPDATE semantic_revision_producers SET id='new' WHERE id='q'; UPDATE semantic_producer_languages SET id='new' WHERE id='q'",
            "UPDATE semantic_producers SET version='v2' WHERE id='q'; UPDATE semantic_revision_producers SET version='v2' WHERE id='q'; UPDATE semantic_producer_languages SET version='v2' WHERE id='q'",
            "UPDATE semantic_producers SET executable_hash='other' WHERE id='q'",
            "UPDATE semantic_producers SET kind='other' WHERE id='q'",
            "UPDATE semantic_producers SET position_encoding='utf16' WHERE id='q'",
            "UPDATE semantic_producers SET identity_kind='generatorSource' WHERE id='q'",
            "UPDATE semantic_revision_producers SET context_mode='controlledProfile',context_trust='restricted',context_input_hash='hash' WHERE id='q'",
            "UPDATE semantic_revision_producers SET context_trust='' WHERE id='q'",
            "UPDATE semantic_revision_producers SET context_input_hash='' WHERE id='q'",
            "UPDATE semantic_producer_languages SET language='python' WHERE id='q'",
            "UPDATE semantic_producer_languages SET ordinal=1-ordinal WHERE id='p'",
            "DELETE FROM semantic_revision_producers WHERE id='q'",
            "UPDATE semantic_requested_producers SET id='new' WHERE id='q'",
            "UPDATE semantic_requested_producers SET version='v2' WHERE id='q'",
            "UPDATE semantic_requested_producers SET executable_hash='other' WHERE id='q'",
            "UPDATE semantic_requested_producer_languages SET language='python' WHERE id='q'",
            "UPDATE semantic_requested_producer_languages SET ordinal=1-ordinal WHERE id='p'",
            "DELETE FROM semantic_requested_producers WHERE id='q'",
            "DELETE FROM semantic_requested_producer_languages WHERE id='q'",
        ] {
            db.execute_batch("SAVEPOINT changed").unwrap();
            db.execute_batch(sql).unwrap();
            let changed = architecture_inventory_fingerprints(&db, "P").unwrap();
            assert_ne!(baseline.0, changed.0, "{sql}");
            assert_eq!(baseline.1, changed.1, "{sql}");
            db.execute_batch("ROLLBACK TO changed; RELEASE changed")
                .unwrap();
        }
        // Numeric ordinals are ordering keys, not identity beyond the ordered language list.
        db.execute_batch("UPDATE semantic_producer_languages SET ordinal=ordinal+10; UPDATE semantic_requested_producer_languages SET ordinal=ordinal+10").unwrap();
        assert_eq!(
            baseline,
            architecture_inventory_fingerprints(&db, "P").unwrap()
        );
    }

    #[test]
    fn architecture_incremental_selection_import_vs_copied_pin() {
        let db = inventory();
        let baseline = architecture_inventory_fingerprints(&db, "P").unwrap();
        for sql in [
            "UPDATE semantic_revision_raw_selections SET captured_pin='other'",
            "UPDATE semantic_revision_raw_selections SET producer_id='other'; UPDATE semantic_raw_batches SET producer_id='other'",
            "UPDATE semantic_raw_batches SET producer_version='v2'",
            "UPDATE semantic_raw_batches SET profile_id='other'",
            "UPDATE semantic_raw_batches SET source_set_id='other'",
            "UPDATE semantic_raw_batches SET captured_revision='other'",
            "UPDATE semantic_raw_batches SET source_manifest_hash='other'",
            "UPDATE semantic_raw_batches SET descriptor_sha256='other'",
            "UPDATE semantic_raw_batches SET decoder_version='other'",
            "DELETE FROM semantic_revision_raw_selections",
        ] {
            db.execute_batch("SAVEPOINT changed").unwrap();
            db.execute_batch(sql).unwrap();
            let changed = architecture_inventory_fingerprints(&db, "P").unwrap();
            assert_eq!(baseline.0, changed.0, "{sql}");
            assert_ne!(baseline.1, changed.1, "{sql}");
            db.execute_batch("ROLLBACK TO changed; RELEASE changed")
                .unwrap();
        }
        for selecting in ["N", "S"] {
            db.execute("INSERT INTO semantic_revision_producers SELECT ?1,id,version,context_mode,context_trust,context_input_hash FROM semantic_revision_producers WHERE revision_id='P'", [selecting]).unwrap();
            db.execute("INSERT INTO semantic_requested_producers SELECT ?1,id,version,executable_hash FROM semantic_requested_producers WHERE revision_id='P'", [selecting]).unwrap();
            db.execute("INSERT INTO semantic_requested_producer_languages SELECT ?1,id,language,ordinal FROM semantic_requested_producer_languages WHERE revision_id='P'", [selecting]).unwrap();
            db.execute("INSERT INTO semantic_revision_raw_selections SELECT ?1,producer_id,batch_id,captured_pin FROM semantic_revision_raw_selections WHERE revision_id='P'", [selecting]).unwrap();
            assert_eq!(
                baseline,
                architecture_inventory_fingerprints(&db, selecting).unwrap()
            );
        }
        db.execute_batch("UPDATE semantic_raw_batches SET batch_id=99; UPDATE semantic_revision_raw_selections SET batch_id=99").unwrap();
        assert_eq!(
            baseline,
            architecture_inventory_fingerprints(&db, "S").unwrap(),
            "stable re-import is not a new selection"
        );
        db.execute_batch("DELETE FROM semantic_raw_batches")
            .unwrap();
        let error = architecture_inventory_fingerprints(&db, "S").unwrap_err();
        assert!(error.downcast_ref::<SelectedIntegrity>().is_some());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingSemanticTarget {
    pub pin: IndexPin,
    pub native_revision_id: String,
    pub root_id: String,
    pub selections: Vec<PendingSemanticSelection>,
}

pub(crate) struct PreparedSemantic {
    pub producer: crate::semantic_records::Producer,
    pub output: PreparedOutput,
    /// A below-capture batch whose staged capture witness this S publishes.
    pub capture_witness: Option<i64>,
    /// The FULL rejoin the pre-commit oracle computed, kept for the post-commit head oracle.
    #[cfg(feature = "test-support")]
    pub oracle_full: Option<FullRejoin>,
}

#[cfg(feature = "test-support")]
pub(crate) type FullRejoin = (
    crate::semantic_import::RejoinResult,
    crate::semantic_records::ProducerReferenceEvidence,
);

pub(crate) enum PreparedOutput {
    Joined {
        admitted: Box<crate::store::batch_input::AdmittedBatch>,
        joined: crate::store::batch_input::JoinedBatch,
    },
    Unavailable {
        diagnostic: String,
    },
}

/// The diagnostic prefix of every coverage tuple an unavailable S publishes as `failed`.
/// Such a tuple records that S could not rejoin the retained selection, not the producer's
/// evidence, so a later S never copies it (#826): it re-joins the document instead.
pub(crate) const UNAVAILABLE_DIAGNOSTIC: &str = "selected raw capture unavailable";

fn parse_pin(key: &str) -> Result<IndexPin> {
    let rest = key
        .strip_prefix("pin:v1:")
        .context("invalid semantic projection pin")?;
    let (generation, revision) = rest
        .rsplit_once(':')
        .context("invalid semantic projection pin")?;
    let pin = IndexPin {
        index_generation: generation.parse().context(SelectedIntegrity(
            "incompatible_index: invalid projection generation".into(),
        ))?,
        index_revision: revision.parse().context(SelectedIntegrity(
            "incompatible_index: invalid projection revision".into(),
        ))?,
    };
    selected_ensure!(
        pin.index_revision > 0 && semantic_pin_key(pin) == key,
        "incompatible_index: invalid projection pin"
    );
    Ok(pin)
}

pub(super) fn clear(db: &Connection) -> Result<()> {
    db.execute_batch("DELETE FROM semantic_pending_target; DELETE FROM semantic_pending_selections; DELETE FROM semantic_catchup_commits; DELETE FROM semantic_projection_documents; DELETE FROM semantic_projection_origins; DELETE FROM semantic_projection_dependencies; DELETE FROM semantic_projection_dependency_targets; DELETE FROM semantic_projection_lookup_dependencies; DELETE FROM semantic_projection_contexts;")?;
    Ok(())
}

/// Flat origins always point to a validated publication, not a preceding overlay.
pub(super) fn write_pending(
    db: &Connection,
    prior: IndexPin,
    pin: IndexPin,
    root_id: &str,
    config: &[serde_json::Value],
    dependencies: &[serde_json::Value],
    cancel: &CancelFlag,
) -> Result<()> {
    write_pending_within(
        db,
        prior,
        pin,
        root_id,
        config,
        dependencies,
        cancel,
        semantic_payload::TERM_LOOKUP_BOUND,
    )
}

/// [`write_pending`] with its dependency-term lookup bound given.
#[allow(clippy::too_many_arguments)]
fn write_pending_within(
    db: &Connection,
    prior: IndexPin,
    pin: IndexPin,
    root_id: &str,
    config: &[serde_json::Value],
    dependencies: &[serde_json::Value],
    cancel: &CancelFlag,
    lookup_bound: usize,
) -> Result<()> {
    let old = semantic_pin_key(prior);
    let key = semantic_pin_key(pin);
    let missing_requested: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM semantic_requested_producer_languages l
            LEFT JOIN semantic_requested_producers p
              ON p.revision_id=l.revision_id AND p.id=l.id
            WHERE l.revision_id=?1 AND p.id IS NULL
        )",
        [&old],
        |row| row.get(0),
    )?;
    selected_ensure!(
        !missing_requested,
        "incompatible_index: selected requested producer descriptor missing"
    );
    context::validate_profiles(db, &old)?;
    for sql in [
        "INSERT INTO semantic_revision_producers SELECT ?1,id,version,context_mode,context_trust,context_input_hash FROM semantic_revision_producers WHERE revision_id=?2",
        "INSERT INTO semantic_requested_producers SELECT ?1,id,version,executable_hash FROM semantic_requested_producers WHERE revision_id=?2",
        "INSERT INTO semantic_requested_producer_languages SELECT ?1,id,language,ordinal FROM semantic_requested_producer_languages WHERE revision_id=?2",
        "INSERT INTO semantic_revision_raw_selections SELECT ?1,producer_id,batch_id,captured_pin,base_batch_id,base_captured_pin,deltas_on_base FROM semantic_revision_raw_selections WHERE revision_id=?2",
        "INSERT INTO semantic_import_reports SELECT ?1,producer_id,report_json FROM semantic_import_reports WHERE revision_id=?2",
    ] {
        db.execute(sql, params![key, old])?;
    }
    let same_native: bool = db.query_row("SELECT p.native_revision_id=n.native_revision_id AND p.source_set_id=n.source_set_id FROM native_revisions p CROSS JOIN native_revisions n WHERE p.id=?1 AND n.id=?2",params![old,key],|r|r.get(0))?;
    if same_native {
        context::validate(db, &old)?;
        // Same-native copies retain exact destination authority, including #657.
        copy_semantic_manifest(db, &old, &key, true, None)?;
        copy_projection_except(db, &old, &key, "")?;
        context::validate(db, &key)?;
        return Ok(());
    }
    db.execute("INSERT INTO semantic_projection_origins SELECT ?1,p.id,COALESCE(o.basis_pin,?2) FROM semantic_revision_producers p LEFT JOIN semantic_projection_origins o ON o.revision_id=p.revision_id AND o.producer_id=p.id WHERE p.revision_id=?2", params![key, old])?;
    // Missing tuples at a validated basis are corruption, never intentional pending.
    let missing: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM semantic_projection_origins o JOIN revision_documents d ON d.revision_id=o.basis_pin JOIN semantic_revision_producers p ON p.revision_id=o.basis_pin AND p.id=o.producer_id JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version AND l.language=d.language LEFT JOIN semantic_coverage c ON c.revision_id=o.basis_pin AND c.producer_id=o.producer_id AND c.language=d.language AND c.path=d.path WHERE o.revision_id=?1 AND c.tuple_id IS NULL)", [&key], |row| row.get(0))?;
    selected_ensure!(
        !missing,
        "incompatible_index: projection basis tuple missing"
    );
    db.execute("INSERT INTO semantic_projection_documents
        SELECT ?1,o.producer_id,n.language,n.path,
          CASE WHEN p.vid IS NULL OR p.vid<>n.vid OR b.source_set_id<>h.source_set_id THEN 1 ELSE 0 END
        FROM semantic_projection_origins o
        JOIN semantic_revision_producers sp ON sp.revision_id=o.basis_pin AND sp.id=o.producer_id
        JOIN semantic_producer_languages l ON l.id=sp.id AND l.version=sp.version
        JOIN revision_documents n ON n.revision_id=?1 AND n.language=l.language
        JOIN native_revisions h ON h.id=n.revision_id
        JOIN native_revisions b ON b.id=o.basis_pin
        LEFT JOIN revision_documents p ON p.revision_id=o.basis_pin AND p.language=n.language AND p.path=n.path
        WHERE o.revision_id=?1", [&key])?;
    // Changed documents drive the indexed reverse lookup. A pending target's outgoing
    // evidence does not invalidate callers unless their own recorded endpoints changed.
    db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS native_first_changed(basis_pin TEXT NOT NULL,language TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(basis_pin,language,path)); DELETE FROM native_first_changed;")?;
    db.execute("INSERT OR IGNORE INTO native_first_changed
        SELECT o.basis_pin,p.language,p.path FROM semantic_projection_origins o
        JOIN revision_documents p ON p.revision_id=o.basis_pin
        LEFT JOIN revision_documents n ON n.revision_id=?1 AND n.language=p.language AND n.path=p.path
        WHERE o.revision_id=?1 AND (n.vid IS NULL OR n.vid<>p.vid)", [&key])?;
    // A changed dependency makes a dependent pending only when its dependency term differs at
    // the new revision from the one the basis payload recorded, or when the check is over its
    // bound (Decision 0021 D4); a NULL term is pending on any change.
    let mut dependents = db.prepare("SELECT c.producer_id,c.language,c.path,e.payload_id,e.language,e.path,e.term,s.captured_pin
        FROM native_first_changed x
        CROSS JOIN semantic_projection_dependencies e INDEXED BY semantic_projection_reverse ON e.language=x.language AND e.path=x.path
        JOIN semantic_coverage c ON c.payload_id=e.payload_id AND c.revision_id=x.basis_pin
        JOIN semantic_projection_origins o ON o.revision_id=?1 AND o.producer_id=c.producer_id AND o.basis_pin=x.basis_pin
        LEFT JOIN semantic_revision_raw_selections s ON s.revision_id=?1 AND s.producer_id=c.producer_id")?;
    let mut targets = db.prepare("SELECT syntax_id,flags FROM semantic_projection_dependency_targets WHERE payload_id=?1 AND language=?2 AND path=?3")?;
    let mut mark = db.prepare("UPDATE semantic_projection_documents SET pending=1 WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4")?;
    let mut marked = BTreeSet::new();
    let mut budget = lookup_bound;
    let mut rows = dependents.query([&key])?;
    while let Some(row) = rows.next()? {
        let tuple: (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        if marked.contains(&tuple) {
            continue;
        }
        let (payload, language, path): (i64, String, String) =
            (row.get(3)?, row.get(4)?, row.get(5)?);
        let (stored, captured): (Option<String>, Option<String>) = (row.get(6)?, row.get(7)?);
        let pending = match (stored, captured) {
            (Some(stored), Some(captured)) => {
                let targets: Vec<(Vec<u8>, semantic_payload::TargetFlags)> = targets
                    .query_map(params![payload, language, path], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                if targets.len() >= budget {
                    budget = 0;
                    true
                } else {
                    budget -= targets.len() + 1;
                    semantic_payload::dependency_term(
                        db, &key, &captured, &language, &path, &targets,
                    )? != stored
                }
            }
            _ => true,
        };
        if pending {
            mark.execute(params![key, tuple.0, tuple.1, tuple.2])?;
            marked.insert(tuple);
        }
    }
    drop(rows);
    db.execute_batch("DELETE FROM native_first_changed")?;
    // A JavaScript file that is now beside a TypeScript one takes away the proof of JavaScript
    // calls into that one (#2005). With the file in the capture they had none.
    db.execute(&format!("UPDATE semantic_projection_documents SET pending=1
        WHERE revision_id=?1 AND language='javascript' AND (producer_id,path) IN (
            SELECT o.producer_id,c.path FROM revision_documents n
            CROSS JOIN semantic_projection_dependencies e INDEXED BY semantic_projection_reverse
              ON e.language='typescript'
              AND e.path IN {}
            CROSS JOIN semantic_projection_origins o ON o.revision_id=?1
            CROSS JOIN semantic_coverage c ON c.payload_id=e.payload_id AND c.revision_id=o.basis_pin
              AND c.producer_id=o.producer_id AND c.language='javascript'
            WHERE n.revision_id=?1 AND n.language='javascript' AND EXISTS(
              SELECT 1 FROM semantic_call_bindings b WHERE b.payload_id=e.payload_id
              AND b.declared_internal_language=e.language AND b.declared_internal_path=e.path
              AND b.dispatch IN ('direct','constructor')))",
        crate::semantic_records::typescript_twins_sql("n.path")), [&key])?;
    context::mark_pending(db, &key, config, dependencies, cancel)?;
    db.execute("INSERT INTO semantic_pending_selections SELECT s.revision_id,s.producer_id,s.batch_id,s.captured_pin,o.basis_pin,s.base_batch_id,s.base_captured_pin FROM semantic_revision_raw_selections s JOIN semantic_projection_origins o ON o.revision_id=s.revision_id AND o.producer_id=s.producer_id WHERE s.revision_id=?1", [&key])?;
    db.execute("DELETE FROM semantic_pending_target", [])?;
    // No selected raw input means there is no derived work to resume.
    db.execute("INSERT INTO semantic_pending_target SELECT 1,r.id,r.native_revision_id,?2 FROM native_revisions r WHERE r.id=?1 AND EXISTS(SELECT 1 FROM semantic_revision_raw_selections WHERE revision_id=r.id)", params![key, root_id])?;
    Ok(())
}

fn pending_target(db: &Connection) -> Result<Option<PendingSemanticTarget>> {
    // Every S step re-reads the marker; its statements stay prepared.
    let marker: Option<(String,String,String)> = db.prepare_cached("SELECT revision_id,native_revision_id,root_id FROM semantic_pending_target WHERE singleton=1")?.query_row([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let Some((key, native_revision_id, root_id)) = marker else {
        let missing: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM semantic_pending_selections s JOIN index_metadata m ON m.singleton=1 AND s.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision)",[],|r|r.get(0))?;
        selected_ensure!(
            !missing,
            "incompatible_index: selected semantic target marker missing"
        );
        return Ok(None);
    };
    let pin = parse_pin(&key)?;
    let head: (String,i64,String) = db.prepare_cached("SELECT m.index_generation,m.index_revision,r.native_revision_id FROM index_metadata m JOIN native_revisions r ON r.id=?1 WHERE m.singleton=1")?.query_row([&key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    selected_ensure!(
        head.0 == pin.index_generation.to_string()
            && head.1 == pin.index_revision as i64
            && head.2 == native_revision_id,
        "incompatible_index: pending semantic target differs from head"
    );
    let mut statement = db.prepare_cached("SELECT producer_id,batch_id,captured_pin,basis_pin,base_batch_id,base_captured_pin FROM semantic_pending_selections WHERE revision_id=?1 ORDER BY producer_id")?;
    type Row = (String, i64, String, String, Option<i64>, Option<String>);
    let rows = statement.query_map([&key], |r| -> rusqlite::Result<Row> {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })?;
    let mut selections = Vec::new();
    for row in rows {
        let (producer_id, batch_id, captured, basis, base_batch, base_pin) = row?;
        let base = match (base_batch, base_pin) {
            (Some(batch), Some(pin)) => Some((batch, parse_pin(&pin)?)),
            _ => None,
        };
        selections.push(PendingSemanticSelection {
            producer_id,
            batch_id,
            captured_pin: parse_pin(&captured)?,
            basis_pin: parse_pin(&basis)?,
            base,
        });
    }
    let malformed: bool = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM semantic_pending_selections s LEFT JOIN semantic_revision_raw_selections r ON r.revision_id=s.revision_id AND r.producer_id=s.producer_id LEFT JOIN semantic_projection_origins o ON o.revision_id=s.revision_id AND o.producer_id=s.producer_id WHERE s.revision_id=?1 AND (r.batch_id IS NOT s.batch_id OR r.captured_pin IS NOT s.captured_pin OR r.base_batch_id IS NOT s.base_batch_id OR r.base_captured_pin IS NOT s.base_captured_pin OR o.basis_pin IS NOT s.basis_pin))")?.query_row([&key], |r|r.get(0))?;
    selected_ensure!(
        !malformed,
        "incompatible_index: pending raw selection differs"
    );
    let count: i64 = db
        .prepare_cached(
            "SELECT count(*) FROM semantic_revision_raw_selections r
         JOIN semantic_projection_origins o ON o.revision_id=r.revision_id
            AND o.producer_id=r.producer_id WHERE r.revision_id=?1",
        )?
        .query_row([&key], |r| r.get(0))?;
    selected_ensure!(
        !selections.is_empty() && count == selections.len() as i64,
        "incompatible_index: pending semantic selection missing"
    );
    Ok(Some(PendingSemanticTarget {
        pin,
        native_revision_id,
        root_id,
        selections,
    }))
}

pub(crate) fn semantic_projection_for(
    db: &Connection,
    pin: IndexPin,
    producer: &str,
    language: &str,
    path: &str,
) -> Result<Option<SemanticProjection>> {
    let key = semantic_pin_key(pin);
    let row: Option<(String,String,bool)> = db.prepare_cached("SELECT o.basis_pin,b.native_revision_id,d.pending FROM semantic_projection_origins o JOIN native_revisions b ON b.id=o.basis_pin JOIN semantic_projection_documents d ON d.revision_id=o.revision_id AND d.producer_id=o.producer_id WHERE o.revision_id=?1 AND o.producer_id=?2 AND d.language=?3 AND d.path=?4")?.query_row(params![key,producer,language,path],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    if row.is_none() {
        let required: bool = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM semantic_projection_origins o JOIN semantic_revision_producers p ON p.revision_id=o.revision_id AND p.id=o.producer_id JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version AND l.language=?3 JOIN revision_documents d ON d.revision_id=o.revision_id AND d.language=?3 AND d.path=?4 WHERE o.revision_id=?1 AND o.producer_id=?2)")?.query_row(params![key,producer,language,path],|r|r.get(0))?;
        selected_ensure!(
            !required,
            "incompatible_index: projection document disposition missing"
        );
    }
    let retained: bool = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM semantic_revision_raw_selections WHERE revision_id=?1 AND producer_id=?2)")?.query_row(params![key, producer],
        |r| r.get(0),
    )?;
    row.map(|(basis, native, pending)| {
        let payload: Option<Option<i64>> = db.prepare_cached("SELECT payload_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4")?.query_row(params![basis,producer,language,path], |r|r.get(0)).optional()?;
        if let Some(payload) = payload {
            context::validate_tuple(db, &basis, producer, payload)?;
        }
        Ok(SemanticProjection {
            current_pin: pin,
            semantic_basis_pin: parse_pin(&basis)?,
            basis_native_revision_id: native,
            semantic_status: if pending && retained {
                SemanticStatus::CatchingUp
            } else if pending {
                SemanticStatus::NeedsReimport
            } else {
                SemanticStatus::OlderBasis
            },
        })
    })
    .transpose()
}

/// Stable inventories: selecting revision and batch surrogates are deliberately not inputs.
pub(crate) fn architecture_inventory_fingerprints(
    db: &Connection,
    revision: &str,
) -> Result<([u8; 32], [u8; 32])> {
    use crate::architecture_identity::Fingerprint;
    fn rows(
        db: &Connection,
        revision: &str,
        sql: &str,
        nullable: &[usize],
        hash: &mut Fingerprint,
    ) -> Result<()> {
        let mut statement = db.prepare_cached(sql)?;
        let columns = statement.column_count();
        let mut cursor = statement.query([revision])?;
        let mut count = 0;
        while let Some(row) = cursor.next()? {
            hash.integer(columns as i64);
            for column in 0..columns {
                match row.get_ref(column)? {
                    rusqlite::types::ValueRef::Null => {
                        selected_ensure!(
                            nullable.contains(&column),
                            "incompatible_index: missing architecture inventory identity"
                        );
                        hash.optional::<i64>(None, Fingerprint::integer)
                    }
                    rusqlite::types::ValueRef::Integer(value) => {
                        if nullable.contains(&column) {
                            hash.optional(Some(value), Fingerprint::integer);
                        } else {
                            hash.integer(value);
                        }
                    }
                    rusqlite::types::ValueRef::Text(value) => {
                        let value = std::str::from_utf8(value).map_err(|_| {
                            SelectedIntegrity("invalid architecture inventory text".into())
                        })?;
                        if nullable.contains(&column) {
                            hash.optional(Some(value), Fingerprint::text);
                        } else {
                            hash.text(value);
                        }
                    }
                    _ => {
                        return Err(SelectedIntegrity(
                            "invalid architecture inventory value".into(),
                        )
                        .into());
                    }
                }
            }
            count += 1;
        }
        hash.integer(count);
        Ok(())
    }
    let mut producers = Fingerprint::new("architecture:producers:v1");
    for (ordinal, sql) in [
        "SELECT p.id,p.version,p.context_mode,p.context_trust,p.context_input_hash,i.executable_hash,i.kind,i.position_encoding,i.identity_kind FROM semantic_revision_producers p LEFT JOIN semantic_producers i ON i.id=p.id AND i.version=p.version WHERE p.revision_id=?1 ORDER BY p.id",
        "SELECT p.id,l.language FROM semantic_revision_producers p JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version WHERE p.revision_id=?1 ORDER BY p.id,l.ordinal",
        "SELECT id,version,executable_hash FROM semantic_requested_producers WHERE revision_id=?1 ORDER BY id",
        "SELECT id,language FROM semantic_requested_producer_languages WHERE revision_id=?1 ORDER BY id,ordinal",
    ].into_iter().enumerate() {
        rows(db, revision, sql, if ordinal == 0 { &[3,4] } else { &[] }, &mut producers)?;
    }
    let mut selections = Fingerprint::new("architecture:raw-selections:v1");
    rows(
        db,
        revision,
        "SELECT s.producer_id,s.captured_pin,b.producer_id,b.producer_version,b.profile_id,b.source_set_id,b.captured_revision,b.source_manifest_hash,b.descriptor_sha256,b.decoder_version FROM semantic_revision_raw_selections s LEFT JOIN semantic_raw_batches b ON b.batch_id=s.batch_id AND b.producer_id=s.producer_id WHERE s.revision_id=?1 ORDER BY s.producer_id",
        &[],
        &mut selections,
    )?;
    Ok((producers.finish(), selections.finish()))
}

pub(crate) fn projection_tuple(
    db: &Connection,
    pin: IndexPin,
    producer: &str,
    language: &str,
    path: &str,
) -> Result<Option<(String, i64, SemanticProjection)>> {
    let Some(projection) = semantic_projection_for(db, pin, producer, language, path)? else {
        return Ok(None);
    };
    if projection.semantic_status.is_pending() {
        return Ok(None);
    }
    let basis = semantic_pin_key(projection.semantic_basis_pin);
    let tuple: Option<i64> = db.query_row("SELECT tuple_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",params![basis,producer,language,path],|r|r.get(0)).optional()?;
    let tuple = tuple.context(SelectedIntegrity(
        "incompatible_index: eligible projection tuple missing".into(),
    ))?;
    Ok(Some((basis, tuple, projection)))
}

/// `None` when the endpoint is eligible older-basis evidence; otherwise its boundary.
pub(crate) fn endpoint_boundary(
    db: &Connection,
    pin: IndexPin,
    producer: &str,
    language: &str,
    path: &str,
    basis_pin: IndexPin,
) -> Result<Option<crate::model::BoundaryReason>> {
    use crate::model::BoundaryReason;
    Ok(
        match semantic_projection_for(db, pin, producer, language, path)? {
            Some(p)
                if p.semantic_basis_pin == basis_pin
                    && p.semantic_status == SemanticStatus::OlderBasis =>
            {
                None
            }
            Some(p) if p.semantic_status.is_pending() => {
                Some(BoundaryReason::pending(p.semantic_status))
            }
            _ => Some(BoundaryReason::CatchingUp),
        },
    )
}

impl Store {
    /// The storage half of `Store::complete_pending_semantic_for_tests` (the unit loop is in
    /// `index_coordinator/semantic_fixture.rs`): `published` is the S commit of `target` over
    /// `expected`, and no target is outstanding.
    #[cfg(feature = "test-support")]
    pub(crate) fn ensure_semantic_fixture_committed_for_tests(
        &self,
        published: IndexPin,
        expected: IndexPin,
        target: &PendingSemanticTarget,
    ) -> Result<()> {
        self.with_evidence(|db| {
            let committed: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM semantic_catchup_commits k JOIN native_revisions s ON s.id=k.revision_id WHERE k.revision_id=?1 AND k.target_revision_id=?2 AND s.native_revision_id=?3)",
                params![semantic_pin_key(published), semantic_pin_key(expected), target.native_revision_id],
                |row| row.get(0),
            )?;
            ensure!(committed && pending_target(db)?.is_none(), "semantic fixture publication did not clear its exact target");
            Ok(())
        })
    }

    /// Whether the published head still has an outstanding semantic catch-up target.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn semantic_catch_up_pending_for_tests(&self) -> Result<bool> {
        Ok(self.pending_semantic_target()?.is_some())
    }

    pub(crate) fn pending_semantic_target(&self) -> Result<Option<PendingSemanticTarget>> {
        self.with_evidence(|db| pending_target_of(db, &self.identity.root_key))
    }
}

/// The pending semantic target recorded in `db`'s snapshot, checked against `root`.
pub(super) fn pending_target_of(
    db: &Connection,
    root: &str,
) -> Result<Option<PendingSemanticTarget>> {
    let target = pending_target(db)?;
    if let Some(target) = &target {
        selected_ensure!(
            target.root_id == root,
            "incompatible_index: pending semantic root differs"
        );
    }
    Ok(target)
}

impl Store {
    pub fn semantic_projection_at(
        &self,
        pin: IndexPin,
        producer: &str,
        language: &str,
        path: &str,
    ) -> Result<Option<SemanticProjection>> {
        self.native_at(pin, |db, _| {
            semantic_projection_for(db, pin, producer, language, path)
        })
    }
}

/// Preserve untouched producer overlays across a semantic-only publication. A successful
/// import replaces only its producer slot, not a competing producer's pending target.
pub(super) fn copy_projection_except(
    db: &Connection,
    old: &str,
    new: &str,
    except: &str,
) -> Result<()> {
    db.execute("INSERT INTO semantic_projection_origins SELECT ?1,producer_id,basis_pin FROM semantic_projection_origins WHERE revision_id=?2 AND producer_id<>?3",params![new,old,except])?;
    db.execute("INSERT INTO semantic_projection_documents SELECT ?1,producer_id,language,path,pending FROM semantic_projection_documents WHERE revision_id=?2 AND producer_id<>?3",params![new,old,except])?;
    db.execute("INSERT INTO semantic_pending_selections SELECT ?1,producer_id,batch_id,captured_pin,basis_pin,base_batch_id,base_captured_pin FROM semantic_pending_selections WHERE revision_id=?2 AND producer_id<>?3",params![new,old,except])?;
    db.execute(
        "UPDATE semantic_pending_target SET revision_id=?1 WHERE revision_id=?2",
        params![new, old],
    )?;
    db.execute("DELETE FROM semantic_pending_target WHERE revision_id=?1 AND NOT EXISTS(SELECT 1 FROM semantic_pending_selections WHERE revision_id=?1)",[new])?;
    Ok(())
}

impl Store {
    /// Publish every selected producer together. Stages contain only validated output;
    /// raw selections and the original import reports keep their identities.
    pub(crate) fn publish_pending_semantic(
        &self,
        target: &PendingSemanticTarget,
        prepared: &mut [PreparedSemantic],
        session: &topology::WriterSession,
        cancel: &CancelFlag,
    ) -> Result<Option<IndexPin>> {
        self.verify_writer_session(session)?;
        let leader = session.writer_guard()?;
        leader.verify()?;
        self.identity.verify()?;
        check_cancel(cancel)?;
        let Some(_permit) = self.maintenance_try_enter() else {
            return Ok(None);
        };
        Self::semantic_phase_diagnostic("commit", "start");
        let selected_ids = target
            .selections
            .iter()
            .map(|s| s.producer_id.as_str())
            .collect::<BTreeSet<_>>();
        let prepared_ids = prepared
            .iter()
            .map(|p| p.producer.id.as_str())
            .collect::<BTreeSet<_>>();
        ensure!(
            selected_ids == prepared_ids && prepared.len() == selected_ids.len(),
            "incompatible_index: semantic catch-up producers differ"
        );
        // Verify each private stage before the main write transaction starts.
        for output in prepared.iter_mut() {
            let PreparedOutput::Joined { admitted, joined } = &mut output.output else {
                continue;
            };
            let selection = target
                .selections
                .iter()
                .find(|s| s.producer_id == output.producer.id)
                .context("missing pending producer")?;
            ensure!(
                joined.destination_pin() == target.pin
                    && joined.destination_revision_id() == target.native_revision_id
                    && joined.captured_pin() == selection.captured_pin
                    && admitted.producer().producer() == output.producer,
                "incompatible_index: semantic stage target differs"
            );
            let parts = admitted.join_parts()?;
            let (attempt, descriptor): (i64, String) = parts.conn.query_row(
                "SELECT s.attempt,h.descriptor_sha256 FROM join_state s CROSS JOIN header h",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            ensure!(
                attempt == joined.attempt() && descriptor == joined.descriptor_sha256(),
                "joined batch superseded by a later join attempt"
            );
        }
        // Declared before the connection and its transaction, so it drops after both (#1245).
        let _intent = self.write_intent();
        let db = self.cache_write()?;
        storage_result(db.pragma_update(None, "cache_size", -PUBLICATION_CACHE_KIB))?;
        // Declared before the transaction so it drops after it: on an error or
        // unwind the mark stays set until the rollback has released the lock.
        let mut blocked = ReadersBlockedWatch::new(&self.publication_gate, 0);
        let tx = storage_result(Transaction::new_unchecked(
            &db,
            TransactionBehavior::Immediate,
        ))?;
        let current = self.recovery_baseline_preflight(&tx)?;
        if current.pin != Some(target.pin) || pending_target(&tx)?.as_ref() != Some(target) {
            return Ok(None);
        }
        selected_ensure!(
            target.root_id == self.identity.root_key,
            "incompatible_index: semantic target root differs"
        );
        let next = IndexPin {
            index_generation: target.pin.index_generation,
            index_revision: target
                .pin
                .index_revision
                .checked_add(1)
                .filter(|n| *n <= 9_007_199_254_740_991)
                .context("revision overflow")?,
        };
        let old = semantic_pin_key(target.pin);
        let key = semantic_pin_key(next);
        tx.execute("INSERT INTO native_revisions SELECT ?1,source_set_id,toolchain_hash,config_hash,dependency_hash,native_revision_id,source_inventory,dependency_observations,retained_toolchain,retained_config,retained_dependencies,reconcile_options,class_warnings,class_truncated,graph_stats,graph_diagnostics,?2 FROM native_revisions WHERE id=?3",params![key,next.index_revision as i64,old])?;
        tx.execute("INSERT INTO revision_documents SELECT ?1,language,path,vid,gid,cid,capture_stat,coverage_requested,coverage_selected,coverage_state,coverage_diagnostic,ordinal,class_complete,unclear_module FROM revision_documents WHERE revision_id=?2",params![key,old])?;
        tx.execute("INSERT INTO revision_capture_inputs SELECT ?1,input_key,payload FROM revision_capture_inputs WHERE revision_id=?2",params![key,old])?;
        let (producer_sha, binding_sha) = revision_producer_binding(&tx, &key)?;
        tx.execute(
            "INSERT INTO revision_producer_bindings VALUES(?1,?2,?3)",
            params![key, producer_sha, binding_sha],
        )?;
        for sql in [
            "INSERT INTO semantic_revision_producers SELECT ?1,id,version,context_mode,context_trust,context_input_hash FROM semantic_revision_producers WHERE revision_id=?2",
            "INSERT INTO semantic_requested_producers SELECT ?1,id,version,executable_hash FROM semantic_requested_producers WHERE revision_id=?2",
            "INSERT INTO semantic_requested_producer_languages SELECT ?1,id,language,ordinal FROM semantic_requested_producer_languages WHERE revision_id=?2",
            "INSERT INTO semantic_revision_raw_selections SELECT ?1,producer_id,batch_id,captured_pin,base_batch_id,base_captured_pin,deltas_on_base FROM semantic_revision_raw_selections WHERE revision_id=?2",
            "INSERT INTO semantic_import_reports SELECT ?1,producer_id,report_json FROM semantic_import_reports WHERE revision_id=?2",
        ] {
            tx.execute(sql, params![key, old])?;
        }
        copy_semantic_manifest(&tx, &old, &key, true, None)?;
        blocked.check(&tx);
        #[cfg(feature = "test-support")]
        let mut observer = self.semantic_publication_observer.lock().unwrap().take();
        #[cfg(feature = "test-support")]
        if let Some(observer) = observer.as_mut() {
            observer(crate::store::SemanticPublicationStage::BeforeSemantic, &tx);
        }
        // Read once, for the documents a witnessed stage copies from its basis (#669 H1).
        let mut destination = None;
        for output in prepared.iter_mut() {
            check_cancel(cancel)?;
            match &mut output.output {
                PreparedOutput::Joined { admitted, .. } => {
                    let parts = admitted.join_parts()?;
                    if let Some(batch) = output.capture_witness {
                        super::captured_witness::publish_staged(&tx, parts.conn, batch)?;
                    }
                    let mut copied: std::collections::VecDeque<_> =
                        copy::copied_documents(parts.conn, &parts.descriptor.source_set.id)?.into();
                    #[cfg(feature = "test-support")]
                    copied
                        .iter()
                        .for_each(crate::semantic_import::note_published_copy);
                    if !copied.is_empty() && destination.is_none() {
                        destination = Some(copy::CopyDestination::read(&tx, target)?);
                    }
                    let producer = &output.producer;
                    let selection = target
                        .selections
                        .iter()
                        .find(|selection| selection.producer_id == producer.id)
                        .context("selected semantic batch missing")?;
                    let scope = match destination.as_ref() {
                        Some(destination) if !copied.is_empty() => Some(
                            destination.producer_scope(&tx, selection.captured_pin, producer)?,
                        ),
                        _ => None,
                    };
                    let inputs = self.payload_key_inputs();
                    let captured_key = semantic_pin_key(selection.captured_pin);
                    let base_key = selection
                        .base
                        .map(|(batch, pin)| (batch, semantic_pin_key(pin)));
                    // Copied and staged documents are written in canonical key order, as one
                    // settlement of every document would have written them. Corruption read or
                    // written while publishing is reported, so it schedules a re-index as a
                    // read would; the publication transaction is not committed.
                    let mut write = |next: CommitDocument<'_>| {
                        check_cancel(cancel)?;
                        match next {
                            CommitDocument::Staged(document, references) => {
                                let [coverage] = document.coverage.as_slice() else {
                                    anyhow::bail!(
                                        "retained settlement requires one coverage tuple"
                                    );
                                };
                                let settlement: String = parts.conn.prepare_cached(
                                    "SELECT record FROM out_settlements WHERE language=?1 AND path=?2",
                                )?.query_row(
                                    params![semantic_variant(&coverage.language)?, coverage.document_path],
                                    |row| row.get(0),
                                ).context("missing retained settlement tally")?;
                                let batch = PayloadBatch {
                                    batch: selection.batch_id,
                                    captured_pin: &captured_key,
                                    base: base_key
                                        .as_ref()
                                        .map(|(batch, pin)| (*batch, pin.as_str())),
                                };
                                let plan = prewrite_coverage(
                                    &tx,
                                    &key,
                                    coverage,
                                    document,
                                    references,
                                    Some(batch),
                                    &inputs,
                                    Some(&settlement),
                                )?;
                                write_coverage_manifest(&tx, &key, &plan)?;
                            }
                            // A copied document names its basis row's payload: its manifest
                            // row and freshness are all S writes for it, and the payload's
                            // rows are never read or written.
                            CommitDocument::Copied(document) => {
                                let (_, basis_tuple) = copy::copy_source(
                                    &tx,
                                    target,
                                    &producer.id,
                                    selection.batch_id,
                                    inputs.join_inputs(),
                                    document,
                                )?
                                .context(SelectedIntegrity(
                                    "incompatible_index: copied document lost its basis".into(),
                                ))?;
                                let payload: Option<i64> = tx.query_row(
                                    "SELECT payload_id FROM semantic_coverage WHERE tuple_id=?1",
                                    [basis_tuple],
                                    |row| row.get(0),
                                )?;
                                let freshness = match payload {
                                    Some(payload) => copy::reuse_freshness(
                                        &tx,
                                        payload,
                                        producer,
                                        scope.as_ref().context("copy producer scope")?,
                                    )?,
                                    None => BTreeMap::new(),
                                };
                                copy::publish_copy(&tx, &key, basis_tuple, &freshness)?;
                            }
                        }
                        blocked.check(&tx);
                        #[cfg(feature = "test-support")]
                        if let Some(observer) = observer.as_mut() {
                            observer(crate::store::SemanticPublicationStage::AfterDocument, &tx);
                        }
                        anyhow::Ok(())
                    };
                    crate::store::staging::publication::read_documents_with_references(
                        parts.conn,
                        "",
                        producer,
                        &mut |document, references| {
                            if let [coverage] = document.coverage.as_slice() {
                                let staged = (
                                    semantic_variant(&coverage.language)?,
                                    coverage.document_path.clone(),
                                );
                                while copied.front().is_some_and(|doc| {
                                    (doc.language.as_str(), doc.path.as_str())
                                        < (staged.0.as_str(), staged.1.as_str())
                                }) {
                                    let doc = copied.pop_front().expect("front checked");
                                    write(CommitDocument::Copied(&doc))?;
                                }
                            }
                            write(CommitDocument::Staged(&document, &references))
                        },
                    )
                    .map_err(|error| self.report_index_failure(error))?;
                    while let Some(doc) = copied.pop_front() {
                        write(CommitDocument::Copied(&doc))
                            .map_err(|error| self.report_index_failure(error))?;
                    }
                    context::publish(
                        self,
                        &tx,
                        &key,
                        &output.producer.id,
                        parts.descriptor,
                        cancel,
                    )?;
                }
                PreparedOutput::Unavailable { diagnostic } => {
                    tx.execute("INSERT INTO semantic_coverage(revision_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic)
                        SELECT ?1,p.id,p.version,d.language,d.path,COALESCE(c.requested,0),COALESCE(c.requested,0),CASE WHEN c.requested=1 THEN 'failed' ELSE 'notRequested' END,CASE WHEN c.requested=1 THEN ?4 ELSE NULL END
                        FROM revision_documents d JOIN semantic_revision_producers p ON p.revision_id=?1 AND p.id=?3 JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version AND l.language=d.language
                        LEFT JOIN semantic_projection_origins o ON o.revision_id=?2 AND o.producer_id=p.id
                        LEFT JOIN semantic_coverage c ON c.revision_id=o.basis_pin AND c.producer_id=p.id AND c.language=d.language AND c.path=d.path WHERE d.revision_id=?1",params![key,old,output.producer.id,diagnostic.as_str()])?;
                }
            }
        }
        // Producers without retained raw input keep their explicit P view, not missing tuples.
        tx.execute("INSERT INTO semantic_projection_origins SELECT ?1,o.producer_id,o.basis_pin FROM semantic_projection_origins o WHERE o.revision_id=?2 AND NOT EXISTS(SELECT 1 FROM semantic_pending_selections s WHERE s.revision_id=?2 AND s.producer_id=o.producer_id)",params![key,old])?;
        tx.execute("INSERT INTO semantic_projection_documents SELECT ?1,d.producer_id,d.language,d.path,d.pending FROM semantic_projection_documents d JOIN semantic_projection_origins o ON o.revision_id=?1 AND o.producer_id=d.producer_id WHERE d.revision_id=?2",params![key,old])?;
        context::validate(&tx, &key)?;
        semantic_retention::copy(&tx, &old, &key, None)?;
        // A producer S re-admitted no longer needs a re-import.
        for output in prepared.iter() {
            if matches!(output.output, PreparedOutput::Joined { .. }) {
                tx.execute(
                    "DELETE FROM semantic_reimport WHERE revision_id=?1 AND producer=?2",
                    params![key, output.producer.id],
                )?;
            }
        }
        search::publish_head(&tx, &key)?;
        let published_at = self.retention_time()?;
        stamp_predecessor(&tx, &old, published_at.as_secs() as i64)?;
        tx.execute(
            "INSERT INTO semantic_catchup_commits VALUES(?1,?2)",
            params![key, old],
        )?;
        let updated = tx.execute("UPDATE index_metadata SET index_revision=?1,indexed_at=?2 WHERE singleton=1 AND index_generation=?3 AND index_revision=?4",params![next.index_revision as i64,published_at.as_millis().to_string(),target.pin.index_generation.to_string(),target.pin.index_revision as i64])?;
        ensure!(updated == 1, "revision conflict: semantic target changed");
        let cleared = tx.execute("DELETE FROM semantic_pending_target WHERE revision_id=?1 AND native_revision_id=?2 AND root_id=?3",params![old,target.native_revision_id,target.root_id])?;
        ensure!(cleared == 1, "revision conflict: semantic target changed");
        leader.verify()?;
        self.identity.verify()?;
        check_cancel(cancel)?;
        blocked.check(&tx);
        Self::semantic_commit_cache_diagnostic(&tx);
        let committed = storage_result(tx.commit());
        // COMMIT (or its rollback) released the lock: wake waiting readers.
        drop(blocked);
        Self::semantic_phase_diagnostic("commit", "end");
        match committed {
            Ok(()) => Ok(Some(next)),
            Err(error) => {
                drop(db);
                // The transaction may have committed despite an I/O reporting failure.
                let durable = self.cache()?;
                let recorded: bool = durable.query_row("SELECT EXISTS(SELECT 1 FROM semantic_catchup_commits WHERE revision_id=?1 AND target_revision_id=?2)",params![key,old],|r|r.get(0))?;
                if recorded { Ok(Some(next)) } else { Err(error) }
            }
        }
    }
}

/// A document S publishes at commit: settled and staged, or copied from its basis row.
enum CommitDocument<'a> {
    Staged(
        &'a crate::semantic_records::SemanticPublication,
        &'a crate::semantic_records::ProducerReferenceEvidence,
    ),
    Copied(&'a crate::native_records::DocumentKey),
}

/// A bounded one-document overlay read. The tuple and every target retain P authority.
pub(crate) fn projected_semantic_document(
    db: &Connection,
    pin: IndexPin,
    producer: &str,
    language: &str,
    path: &str,
) -> Result<
    Option<(
        SemanticProjection,
        Option<crate::semantic_records::SemanticSnapshot>,
    )>,
> {
    let Some(projection) = semantic_projection_for(db, pin, producer, language, path)? else {
        return Ok(None);
    };
    if projection.semantic_status.is_pending() {
        return Ok(Some((projection, None)));
    }
    let (_, tuple, _) = projection_tuple(db, pin, producer, language, path)?
        .context("missing eligible projection")?;
    let rows = read_semantic_tuple(
        db,
        &semantic_pin_key(projection.semantic_basis_pin),
        Some(tuple),
        None,
        true,
    )?;
    Ok(Some((projection, Some(rows))))
}

impl Store {
    /// Check selected semantic integrity without materializing an unlabelled mixed-basis tree.
    pub(crate) fn validate_semantic_read_at(&self, pin: IndexPin) -> Result<()> {
        self.native_at(pin, |db, selected| {
            context::validate(db, &selected.key)?;
            if let Some(target) = pending_target(db)? {
                selected_ensure!(
                    target.root_id == self.identity.root_key,
                    "incompatible_index: pending semantic root differs"
                );
            }
            let mut statement = db.prepare(
                "SELECT p.id,d.language,d.path FROM semantic_revision_producers p
                 JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version
                 JOIN revision_documents d ON d.revision_id=p.revision_id AND d.language=l.language
                 WHERE p.revision_id=?1 ORDER BY p.id,d.language,d.path",
            )?;
            let mut rows = statement.query([&selected.key])?;
            while let Some(row) = rows.next()? {
                let producer: String = row.get(0)?;
                let language: String = row.get(1)?;
                let path: String = row.get(2)?;
                if projected_semantic_document(db, pin, &producer, &language, &path)?.is_some() {
                    continue;
                }
                let tuple: Option<i64> = db
                    .query_row(
                        "SELECT tuple_id FROM semantic_coverage
                     WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
                        params![selected.key, producer, language, path],
                        |row| row.get(0),
                    )
                    .optional()?;
                let tuple = tuple.context(SelectedIntegrity(
                    "incompatible_index: selected semantic tuple missing".into(),
                ))?;
                read_semantic_tuple(db, &selected.key, Some(tuple), None, true)?;
            }
            Ok(())
        })
    }

    pub fn projected_semantic_document_at(
        &self,
        pin: IndexPin,
        producer: &str,
        document: &crate::native_records::DocumentKey,
    ) -> Result<
        Option<(
            SemanticProjection,
            Option<crate::semantic_records::SemanticSnapshot>,
        )>,
    > {
        self.native_at(pin, |db, _| {
            projected_semantic_document(db, pin, producer, &document.language, &document.path)
        })
    }
}
