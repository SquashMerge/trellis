//! Storage reads a delta batch's admission needs (#1416): its base raw batch, the base of a
//! producer's selection, the base's dispositions and its stored artifacts.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

/// Receives one raw disposition: `(language, path, artifact ordinal, exclusion reason)`.
pub(crate) type DispositionVisitor<'a> =
    dyn FnMut(&str, &str, Option<i64>, Option<&str>) -> Result<()> + 'a;

/// A full raw batch a delta names as its base.
pub(crate) struct DeltaBaseRow {
    pub batch_id: i64,
    /// The base's own base: `None` for a full batch, which is the only kind a delta may name.
    pub base_batch_id: Option<i64>,
    pub descriptor_bytes: Vec<u8>,
}

/// The base of `producer`'s selection at revision `key`: the selected batch itself when it is
/// full, or the base of a selected delta. `None` when nothing is selected.
pub(crate) fn selection_base(db: &Connection, key: &str, producer: &str) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached(
            "SELECT coalesce(base_batch_id,batch_id) FROM semantic_revision_raw_selections \
             WHERE revision_id=?1 AND producer_id=?2",
        )?
        .query_row(params![key, producer], |row| row.get(0))
        .optional()?)
}

/// What a delta publication writes beside its selection: the base it names, the base's
/// captured pin and how many deltas have now published on that base (#1416 reconciliation).
/// The count continues the head selection's when that selection has the same base, and
/// starts at 1 otherwise.
pub(crate) fn delta_selection(
    db: &Connection,
    head: &str,
    producer: &str,
    base_batch_id: i64,
) -> Result<(String, i64)> {
    let pin: String = db
        .prepare_cached(
            "SELECT captured_pin FROM semantic_revision_raw_selections \
             WHERE revision_id=?1 AND producer_id=?2 AND batch_id=?3 AND base_batch_id IS NULL \
             UNION ALL SELECT base_captured_pin FROM semantic_revision_raw_selections \
             WHERE revision_id=?1 AND producer_id=?2 AND base_batch_id=?3",
        )?
        .query_row(params![head, producer, base_batch_id], |row| row.get(0))
        .optional()?
        .context("stale_basis: base batch changed")?;
    let previous: i64 = db
        .prepare_cached(
            "SELECT deltas_on_base FROM semantic_revision_raw_selections \
             WHERE revision_id=?1 AND producer_id=?2 AND base_batch_id=?3",
        )?
        .query_row(params![head, producer, base_batch_id], |row| row.get(0))
        .optional()?
        .unwrap_or(0);
    Ok((pin, previous + 1))
}

impl Store {
    /// The raw batch of `producer` stored under `(descriptor_sha256, captured_revision)`.
    pub(crate) fn delta_base_row(
        &self,
        producer: &str,
        descriptor_sha256: &str,
        captured_revision: &str,
    ) -> Result<Option<DeltaBaseRow>> {
        self.with_evidence(|db| {
            Ok(db
                .prepare_cached(
                    "SELECT batch_id,base_batch_id,descriptor_bytes FROM semantic_raw_batches \
                     WHERE producer_id=?1 AND descriptor_sha256=?2 AND captured_revision=?3",
                )?
                .query_row(
                    params![producer, descriptor_sha256, captured_revision],
                    |row| {
                        Ok(DeltaBaseRow {
                            batch_id: row.get(0)?,
                            base_batch_id: row.get(1)?,
                            descriptor_bytes: row.get(2)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    /// The base of `producer`'s selection at the head (see [`selection_base`]).
    pub(crate) fn head_selection_base(&self, producer: &str) -> Result<Option<i64>> {
        self.with_evidence(|db| {
            let key = semantic_pin_key(self.read_revision(db, None)?.pin);
            selection_base(db, &key, producer)
        })
    }

    /// The `(descriptor_sha256, captured_revision)` of the base of `producer`'s selection at
    /// the head, which a delta names (#1416).
    pub fn head_selection_base_identity(&self, producer: &str) -> Result<Option<(String, String)>> {
        self.with_evidence(|db| {
            let key = semantic_pin_key(self.read_revision(db, None)?.pin);
            let Some(base) = selection_base(db, &key, producer)? else {
                return Ok(None);
            };
            Ok(Some(db.query_row(
                "SELECT descriptor_sha256,captured_revision FROM semantic_raw_batches WHERE batch_id=?1",
                [base],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?))
        })
    }

    /// Calls `each` with every disposition of raw batch `batch_id`: a covered document's
    /// `(language, path, Some(artifact ordinal), None)` and an excluded one's
    /// `(language, path, None, Some(reason))`.
    pub(crate) fn raw_batch_dispositions(
        &self,
        batch_id: i64,
        each: &mut DispositionVisitor<'_>,
    ) -> Result<()> {
        self.with_evidence(|db| {
            let mut covered = db.prepare(
                "SELECT d.language,d.path,c.ordinal FROM semantic_raw_documents d \
                 JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.batch_id=?1",
            )?;
            let mut rows = covered.query([batch_id])?;
            while let Some(row) = rows.next()? {
                each(
                    row.get_ref(0)?.as_str()?,
                    row.get_ref(1)?.as_str()?,
                    Some(row.get(2)?),
                    None,
                )?;
            }
            let mut excluded = db.prepare(
                "SELECT language,path,reason FROM semantic_raw_exclusions WHERE batch_id=?1",
            )?;
            let mut rows = excluded.query([batch_id])?;
            while let Some(row) = rows.next()? {
                each(
                    row.get_ref(0)?.as_str()?,
                    row.get_ref(1)?.as_str()?,
                    None,
                    Some(row.get_ref(2)?.as_str()?),
                )?;
            }
            Ok(())
        })
    }

    /// Calls `each` with every `(language, path, artifact ordinal)` of raw batch `batch_id`'s
    /// proof inventory: the documents its stored proofs name, by capture. A covered document
    /// whose accelerator row is missing is recovered from this, as retained FULL recovers it.
    pub(crate) fn raw_batch_proof_documents(
        &self,
        batch_id: i64,
        each: &mut dyn FnMut(&str, &str, i64) -> Result<()>,
    ) -> Result<()> {
        self.with_evidence(|db| {
            let mut statement = db.prepare(
                "SELECT d.language,d.path,c.ordinal FROM semantic_raw_proof_documents d \
                 JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.batch_id=?1",
            )?;
            let mut rows = statement.query([batch_id])?;
            while let Some(row) = rows.next()? {
                each(
                    row.get_ref(0)?.as_str()?,
                    row.get_ref(1)?.as_str()?,
                    row.get(2)?,
                )?;
            }
            Ok(())
        })
    }

    /// Copies the stored original artifact `ordinal` of raw batch `batch_id` to `dest`,
    /// returning its length and SHA-256.
    /// Reads the stored original artifact `ordinal` of raw batch `batch_id` into memory, with
    /// its SHA-256, for a read the caller has bounded by the artifact's length.
    pub(crate) fn read_raw_capture(
        &self,
        batch_id: i64,
        ordinal: u32,
    ) -> Result<(Vec<u8>, String)> {
        self.with_evidence(|db| {
            let capture: i64 = db
                .query_row(
                    "SELECT capture_id FROM semantic_raw_captures WHERE batch_id=?1 AND ordinal=?2",
                    params![batch_id, ordinal],
                    |row| row.get(0),
                )
                .optional()?
                .context("delta base artifact missing")?;
            let mut blob = db.blob_open(
                rusqlite::MAIN_DB,
                "semantic_raw_captures",
                "binary_bytes",
                capture,
                true,
            )?;
            let mut bytes = Vec::new();
            blob.read_to_end(&mut bytes)?;
            let sha = hex::encode(Sha256::digest(&bytes));
            Ok((bytes, sha))
        })
    }

    /// The expansion sidecar stored with artifact `ordinal` of raw batch `batch_id` (#1690 B3),
    /// with its stored SHA-256, or `None` when the capture has none.
    pub(crate) fn read_raw_capture_expansions(
        &self,
        batch_id: i64,
        ordinal: u32,
    ) -> Result<Option<(Vec<u8>, String)>> {
        self.with_evidence(|db| {
            let row: Option<(Option<Vec<u8>>, Option<String>)> = db
                .query_row(
                    "SELECT expansions_bytes,expansions_sha256 FROM semantic_raw_captures WHERE batch_id=?1 AND ordinal=?2",
                    params![batch_id, ordinal],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            match row.context("delta base artifact missing")? {
                (Some(bytes), Some(sha256)) => Ok(Some((bytes, sha256))),
                _ => Ok(None),
            }
        })
    }

    pub(crate) fn copy_raw_capture(
        &self,
        batch_id: i64,
        ordinal: u32,
        dest: &Path,
    ) -> Result<(u64, String)> {
        self.with_evidence(|db| {
            let capture: i64 = db
                .query_row(
                    "SELECT capture_id FROM semantic_raw_captures WHERE batch_id=?1 AND ordinal=?2",
                    params![batch_id, ordinal],
                    |row| row.get(0),
                )
                .optional()?
                .context("delta base artifact missing")?;
            let mut blob = db.blob_open(
                rusqlite::MAIN_DB,
                "semantic_raw_captures",
                "binary_bytes",
                capture,
                true,
            )?;
            let mut file = std::fs::File::create_new(dest)?;
            let mut hasher = Sha256::new();
            let mut buffer = vec![0u8; 1 << 20];
            let mut length = 0u64;
            loop {
                let count = blob.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                file.write_all(&buffer[..count])?;
                hasher.update(&buffer[..count]);
                length += count as u64;
            }
            Ok((length, hex::encode(hasher.finalize())))
        })
    }
}

/// What a test reads about a producer's selection (#1416): its batch's descriptor, a delta's
/// base descriptor and inherited documents, and the deltas published on that base.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone)]
pub struct SelectedBatchForTests {
    pub descriptor: crate::batch_descriptor::Descriptor,
    pub base: Option<crate::batch_descriptor::Descriptor>,
    pub inherited: BTreeSet<(String, String)>,
    pub deltas_on_base: i64,
    pub batch_id: i64,
    pub base_batch_id: Option<i64>,
    /// Each covered document's artifact hash, as FULL resolves it: its retained per-artifact
    /// document row, else the one capture whose stored proofs name it. For a delta,
    /// `base_assignments` holds the base's.
    pub assignments: BTreeMap<(String, String), String>,
    pub base_assignments: BTreeMap<(String, String), String>,
    /// The batch's (and a delta's base's) excluded documents.
    pub exclusions: BTreeSet<(String, String)>,
    pub base_exclusions: BTreeSet<(String, String)>,
}

#[cfg(feature = "test-support")]
impl Store {
    /// `producer`'s selection at `pin`, for tests.
    pub fn selected_batch_for_tests(
        &self,
        pin: IndexPin,
        producer: &str,
    ) -> Result<Option<SelectedBatchForTests>> {
        use crate::batch_descriptor::Descriptor;
        self.native_at(pin, |db, selected| {
            let row: Option<(i64, Option<i64>, i64)> = db
                .query_row(
                    "SELECT batch_id,base_batch_id,deltas_on_base FROM semantic_revision_raw_selections WHERE revision_id=?1 AND producer_id=?2",
                    params![selected.key, producer],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((batch_id, base_batch_id, deltas_on_base)) = row else {
                return Ok(None);
            };
            let descriptor = |batch: i64| -> Result<Descriptor> {
                let bytes: Vec<u8> = db.query_row(
                    "SELECT descriptor_bytes FROM semantic_raw_batches WHERE batch_id=?1",
                    [batch],
                    |row| row.get(0),
                )?;
                Ok(Descriptor::parse(&bytes)?)
            };
            let mut inherited = BTreeSet::new();
            let mut statement = db.prepare(
                "SELECT language,path FROM semantic_raw_inherited WHERE batch_id=?1",
            )?;
            let mut rows = statement.query([batch_id])?;
            while let Some(row) = rows.next()? {
                inherited.insert((row.get(0)?, row.get(1)?));
            }
            let assignments = |batch: i64| -> Result<BTreeMap<(String, String), String>> {
                let mut statement = db.prepare(
                    "SELECT d.language,d.path,c.artifact_hash FROM semantic_raw_documents d \
                     JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.batch_id=?1",
                )?;
                let mut rows = statement.query([batch])?;
                let mut out = BTreeMap::new();
                while let Some(row) = rows.next()? {
                    out.insert((row.get(0)?, row.get(1)?), row.get(2)?);
                }
                // A document without its accelerator row: the captures its stored proofs
                // name, kept only when they are exactly one.
                let mut statement = db.prepare(
                    "SELECT d.language,d.path,min(c.artifact_hash),count(DISTINCT c.capture_id) \
                     FROM semantic_raw_proof_documents d \
                     JOIN semantic_raw_captures c ON c.capture_id=d.capture_id \
                     WHERE c.batch_id=?1 GROUP BY d.language,d.path",
                )?;
                let mut rows = statement.query([batch])?;
                while let Some(row) = rows.next()? {
                    let key: (String, String) = (row.get(0)?, row.get(1)?);
                    if row.get::<_, i64>(3)? == 1 && !out.contains_key(&key) {
                        out.insert(key, row.get(2)?);
                    }
                }
                Ok(out)
            };
            let exclusions = |batch: i64| -> Result<BTreeSet<(String, String)>> {
                let mut statement = db
                    .prepare("SELECT language,path FROM semantic_raw_exclusions WHERE batch_id=?1")?;
                let mut rows = statement.query([batch])?;
                let mut out = BTreeSet::new();
                while let Some(row) = rows.next()? {
                    out.insert((row.get(0)?, row.get(1)?));
                }
                Ok(out)
            };
            Ok(Some(SelectedBatchForTests {
                descriptor: descriptor(batch_id)?,
                base: base_batch_id.map(descriptor).transpose()?,
                inherited,
                deltas_on_base,
                batch_id,
                base_batch_id,
                assignments: assignments(batch_id)?,
                base_assignments: base_batch_id
                    .map(assignments)
                    .transpose()?
                    .unwrap_or_default(),
                exclusions: exclusions(batch_id)?,
                base_exclusions: base_batch_id
                    .map(exclusions)
                    .transpose()?
                    .unwrap_or_default(),
            }))
        })
    }

    /// The raw batches the index holds, for GC tests.
    pub fn raw_batch_ids_for_tests(&self) -> Result<BTreeSet<i64>> {
        self.with_evidence(|db| {
            let mut statement = db.prepare("SELECT batch_id FROM semantic_raw_batches")?;
            let ids = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(ids)
        })
    }
}

/// One stored basis of a payload a delta may copy, with what freshness compares (#1656).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct CopyBasis {
    pub basis_id: i64,
    pub language: String,
    pub producer_version: String,
    pub producer_hash: String,
    pub toolchain_hash: String,
    pub config_hash: String,
    pub dependency_hash: String,
}

/// An inherited document whose head tuple a delta may copy instead of settling it again
/// (#1656): the head serves the tuple, which names a keyed payload of the base batch, written
/// by the running build's join inputs at the document's current version, and every document
/// its rows name is also inherited. The join decides the rest.
#[derive(Clone, Debug)]
pub(crate) struct CopyCandidate {
    pub language: String,
    pub path: String,
    pub tuple_id: i64,
    pub payload_id: i64,
    /// The payload's settlement record, which the join's report and eligibility read.
    pub record: String,
    pub bases: Vec<CopyBasis>,
}

impl Store {
    /// Streams the copy candidates among a delta's inherited documents, which `next` yields one
    /// at a time and `inherited` tests, at `destination` for `producer` over base batch
    /// `base_batch`, to `emit`, until it returns false (#1656). Nothing is collected;
    /// cancellation is checked per document.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn delta_copy_candidates(
        &self,
        destination: IndexPin,
        producer: &str,
        base_batch: i64,
        next: &mut dyn FnMut() -> Result<Option<(String, String)>>,
        inherited: &mut dyn FnMut(&str, &str) -> Result<bool>,
        emit: &mut dyn FnMut(CopyCandidate) -> Result<bool>,
        cancel: &CancelFlag,
    ) -> Result<()> {
        let join_inputs = self.payload_key_inputs().join_inputs().to_owned();
        self.with_evidence(|db| {
            let key = semantic_pin_key(destination);
            let origin: Option<String> = db
                .prepare_cached(
                    "SELECT basis_pin FROM semantic_projection_origins WHERE revision_id=?1 AND producer_id=?2",
                )?
                .query_row(params![key, producer], |row| row.get(0))
                .optional()?;
            let basis = origin.clone().unwrap_or_else(|| key.clone());
            while let Some((language, path)) = next()? {
                check_cancel(cancel)?;
                let (language, path) = (&language, &path);
                if origin.is_some() {
                    let pending: Option<bool> = db
                        .prepare_cached(
                            "SELECT pending FROM semantic_projection_documents WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
                        )?
                        .query_row(params![key, producer, language, path], |row| row.get(0))
                        .optional()?;
                    if pending != Some(false) {
                        continue;
                    }
                }
                // The tuple and its payload, as S's copy rule takes them (copy_source): no
                // omitted association, no unavailable S's failure, no restored shared key.
                let row: Option<(i64, i64, String, String)> = db
                    .prepare_cached(
                        "SELECT c.tuple_id,p.payload_id,p.tally,p.version_id FROM semantic_coverage c \
                         JOIN semantic_payloads p ON p.payload_id=c.payload_id \
                         WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.path=?4 \
                         AND p.payload_key IS NOT NULL AND p.batch_id=?5 AND p.join_inputs=?6 \
                         AND p.tally IS NOT NULL \
                         AND NOT EXISTS(SELECT 1 FROM revision_documents d \
                             JOIN native_version_capability_gaps g ON g.vid=d.vid AND g.kind='reference' \
                             WHERE d.revision_id=?8 AND d.language=c.language AND d.path=c.path) \
                         AND NOT EXISTS(SELECT 1 FROM semantic_reference_regions r WHERE r.payload_id=p.payload_id) \
                         AND NOT EXISTS(SELECT 1 FROM semantic_producer_references r WHERE r.payload_id=p.payload_id) \
                         AND NOT COALESCE(c.state='failed' AND substr(c.diagnostic,1,length(?7)+1)=?7||':',0) \
                         AND NOT EXISTS(SELECT 1 FROM semantic_coverage_reasons r WHERE (r.payload_id=c.payload_id OR r.tuple_id=c.tuple_id) AND r.omitted=1) \
                         AND NOT EXISTS(SELECT 1 FROM semantic_raw_captures rc JOIN semantic_raw_shared_keys k ON k.capture_id=rc.capture_id \
                             AND k.language=c.language AND k.path=c.path JOIN semantic_symbols s ON s.payload_id=c.payload_id AND s.key_symbol=k.symbol \
                             WHERE rc.batch_id=?5)",
                    )?
                    .query_row(
                        params![
                            basis,
                            producer,
                            language,
                            path,
                            base_batch,
                            join_inputs,
                            super::native_first::UNAVAILABLE_DIAGNOSTIC,
                            key,
                        ],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?;
                let Some((tuple_id, payload_id, record, version)) = row else {
                    continue;
                };
                if document_version_id(db, &key, language, path)?.as_deref() != Some(&version) {
                    continue;
                }
                let mut dependencies = db.prepare_cached(
                    "SELECT language,path FROM semantic_projection_dependencies WHERE payload_id=?1",
                )?;
                let mut dependent = false;
                let mut rows = dependencies.query([payload_id])?;
                while let Some(row) = rows.next()? {
                    let dependency: (String, String) = (row.get(0)?, row.get(1)?);
                    if (&dependency.0, &dependency.1) != (language, path)
                        && !inherited(&dependency.0, &dependency.1)?
                    {
                        dependent = true;
                        break;
                    }
                }
                if dependent {
                    continue;
                }
                let bases = db
                    .prepare_cached(
                        "SELECT basis_id,language,producer_version,producer_hash,toolchain_hash,config_hash,dependency_hash FROM semantic_basis WHERE payload_id=?1 ORDER BY basis_id",
                    )?
                    .query_map([payload_id], |row| {
                        Ok(CopyBasis {
                            basis_id: row.get(0)?,
                            language: row.get(1)?,
                            producer_version: row.get(2)?,
                            producer_hash: row.get(3)?,
                            toolchain_hash: row.get(4)?,
                            config_hash: row.get(5)?,
                            dependency_hash: row.get(6)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                if !emit(CopyCandidate {
                    language: language.clone(),
                    path: path.clone(),
                    tuple_id,
                    payload_id,
                    record,
                    bases,
                })? {
                    break;
                }
            }
            Ok(())
        })
    }

    #[cfg(feature = "test-support")]
    pub fn inherited_reference_copy_candidate_for_tests(
        &self,
        destination: IndexPin,
        producer: &str,
        base_batch: i64,
        document: &crate::native_records::DocumentKey,
        cancel: &CancelFlag,
    ) -> Result<bool> {
        let mut document = Some((document.language.clone(), document.path.clone()));
        let mut copiable = false;
        self.delta_copy_candidates(
            destination,
            producer,
            base_batch,
            &mut || Ok(document.take()),
            &mut |_, _| Ok(true),
            &mut |_| {
                copiable = true;
                Ok(false)
            },
            cancel,
        )?;
        Ok(copiable)
    }
}

impl Store {
    /// Whether base batch `base_batch` admitted a document the delta does not inherit under a
    /// document or range cap: its base copy's claims were not read (#1656).
    pub(crate) fn delta_base_unread(
        &self,
        base_batch: i64,
        inherited: &mut dyn FnMut(&str, &str) -> Result<bool>,
    ) -> Result<bool> {
        self.with_evidence(|db| {
            let mut statement = db.prepare(
                "SELECT d.language,d.path FROM semantic_raw_documents d JOIN semantic_raw_captures c \
                 ON c.capture_id=d.capture_id WHERE c.batch_id=?1 AND d.capped<>0",
            )?;
            let mut rows = statement.query([base_batch])?;
            while let Some(row) = rows.next()? {
                if !inherited(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?)? {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }
}
