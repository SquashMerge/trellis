//! The retained raw batch of one pending selection, as typed rows (S14b). Retained admission
//! reads `semantic_raw_*` only through this handle: storage builds it on a snapshot it
//! selected, it borrows that snapshot's connection and never hands it out, and each method is
//! one statement (or one incremental blob read), prepared and cached on that connection.
use super::copy::CopyFilter;
use super::*;
use crate::native_records::DocumentKey;
use std::io::{Read, Seek, SeekFrom};

/// The rows of one selected retained batch in one snapshot of the main index.
#[derive(Clone)]
pub(crate) struct RetainedBatchRows<'a> {
    db: &'a Connection,
    batch_id: i64,
    captured_pin: IndexPin,
    /// A selected delta's base raw batch and its captured pin C (#1416).
    base: Option<(i64, IndexPin)>,
}

/// The batch metadata a parsed descriptor must agree with.
pub(crate) struct BatchMetadata<'r> {
    pub producer_id: &'r str,
    pub producer_version: &'r str,
    pub profile_id: &'r str,
    pub source_set_id: &'r str,
    pub captured_revision: &'r str,
    pub source_manifest_hash: &'r str,
    pub decoder_version: &'r str,
}

/// The capture metadata a descriptor's artifact entry must agree with.
pub(crate) struct CaptureKey<'r> {
    pub ordinal: u32,
    pub languages_json: &'r str,
    pub producer_id: &'r str,
    pub artifact_hash: &'r str,
    pub source_set_id: &'r str,
    pub captured_revision: &'r str,
    pub decoder_version: &'r str,
    pub byte_length: i64,
}

/// One retained document accelerator row.
pub(crate) struct RetainedDocument {
    pub language: String,
    pub path: String,
    pub source_hash: String,
    pub wire_digest: String,
    pub capped: i64,
}

/// One proof's identity, as FULL catch-up stages it from the authenticated binary. The proof
/// ID commits to the fact digest, which is the SHA-256 of the envelope's canonical bytes, so
/// equal identities are equal envelopes (#1248 PR 3).
pub(crate) struct RetainedProof {
    pub proof_id: String,
    pub record_kind: String,
    pub fact_digest: String,
    pub language: String,
    pub path: String,
}

/// One retained proof's identity, borrowed from its row so the caller can reserve its size
/// before it makes owned strings.
pub(crate) struct WitnessProofRow<'r> {
    pub proof_id: &'r str,
    pub record_kind: &'r str,
    pub fact_digest: &'r str,
    pub language: &'r str,
    pub path: &'r str,
}

impl<'a> RetainedBatchRows<'a> {
    /// The retained batch `batch_id` of a selection whose captured pin is `captured_pin`,
    /// both from a pending selection row storage validated in the snapshot of `db`.
    pub(super) fn new(db: &'a Connection, batch_id: i64, captured_pin: IndexPin) -> Self {
        Self {
            db,
            batch_id,
            captured_pin,
            base: None,
        }
    }

    /// The selection is a delta whose base is `base` (#1416).
    pub(super) fn with_base(mut self, base: Option<(i64, IndexPin)>) -> Self {
        self.base = base;
        self
    }

    /// The rows of a selected delta's base batch, at its own captured pin.
    pub(crate) fn base_rows(&self) -> Option<RetainedBatchRows<'a>> {
        self.base
            .map(|(batch_id, captured_pin)| Self::new(self.db, batch_id, captured_pin))
    }

    /// [`Self::new`] over a test's own connection.
    #[cfg(test)]
    pub(crate) fn for_tests(db: &'a Connection, batch_id: i64, captured_pin: IndexPin) -> Self {
        Self::new(db, batch_id, captured_pin)
    }
}

impl RetainedBatchRows<'_> {
    pub(crate) fn batch_id(&self) -> i64 {
        self.batch_id
    }

    /// The captured pin of this batch.
    pub(crate) fn captured_pin(&self) -> IndexPin {
        self.captured_pin
    }

    /// Whether this delta batch inherits `(language, path)` from its base (#1416).
    pub(crate) fn inherited(&self, language: &str, path: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM semantic_raw_inherited WHERE batch_id=?1 AND language=?2 AND path=?3)",
            )?
            .query_row(params![self.batch_id, language, path], |row| row.get(0))?)
    }

    /// The stored descriptor's length, read before its bytes are.
    pub(crate) fn descriptor_length(&self) -> Result<i64> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT length(descriptor_bytes) FROM semantic_raw_batches WHERE batch_id=?1",
            )?
            .query_row([self.batch_id], |row| row.get(0))?)
    }

    /// The stored descriptor bytes and their recorded digest.
    pub(crate) fn descriptor(&self) -> Result<(Vec<u8>, String)> {
        Ok(self.db.prepare_cached("SELECT descriptor_bytes,descriptor_sha256 FROM semantic_raw_batches WHERE batch_id=?1")?.query_row(
            [self.batch_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Whether the batch row records exactly `expected`.
    pub(crate) fn metadata_matches(&self, expected: &BatchMetadata<'_>) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT producer_id=?2 AND producer_version=?3 AND profile_id=?4 AND source_set_id=?5 AND captured_revision=?6 AND source_manifest_hash=?7 AND decoder_version=?8 FROM semantic_raw_batches WHERE batch_id=?1")?.query_row(
            params![self.batch_id, expected.producer_id, expected.producer_version, expected.profile_id,
                expected.source_set_id, expected.captured_revision,
                expected.source_manifest_hash, expected.decoder_version], |row| row.get(0),
        )?)
    }

    /// Whether an original publication of this batch at the captured pin, or a complete
    /// captured witness, exists: existing authority, not an old target binding or freshness
    /// grant.
    pub(crate) fn has_original_authority(
        &self,
        producer_id: &str,
        native_revision_id: &str,
        source_set_id: &str,
    ) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s JOIN native_revisions r ON r.id=s.revision_id WHERE s.batch_id=?1 AND s.producer_id=?2 AND s.captured_pin=?3 AND r.native_revision_id=?4 AND r.source_set_id=?5) OR EXISTS(SELECT 1 FROM semantic_batch_witnesses WHERE batch_id=?1)")?.query_row(
            params![self.batch_id, producer_id,
                format!("pin:v1:{}:{}", self.captured_pin.index_generation, self.captured_pin.index_revision),
                native_revision_id, source_set_id], |row| row.get(0),
        )?)
    }

    /// The next document accelerator key of the capture at `ordinal`, after `after`.
    pub(crate) fn capture_document_key_after(
        &self,
        ordinal: u32,
        after: (&str, &str),
    ) -> Result<Option<(String, String)>> {
        Ok(self.db.prepare_cached("SELECT d.language,d.path FROM semantic_raw_captures c JOIN semantic_raw_documents d ON d.capture_id=c.capture_id WHERE c.batch_id=?1 AND c.ordinal=?2 AND (d.language,d.path)>(?3,?4) ORDER BY d.language,d.path LIMIT 1")?.query_row(
            params![self.batch_id, ordinal, after.0, after.1], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?)
    }

    /// The recorded exclusion reason of one source document.
    pub(crate) fn exclusion(&self, language: &str, path: &str) -> Result<Option<String>> {
        Ok(self.db.prepare_cached("SELECT reason FROM semantic_raw_exclusions WHERE batch_id=?1 AND language=?2 AND path=?3")?.query_row(
            params![self.batch_id, language, path], |row| row.get(0),
        ).optional()?)
    }

    /// Up to two `(capture ordinal, source hash)` assignments of one source document.
    pub(crate) fn assignments(&self, language: &str, path: &str) -> Result<Vec<(u32, String)>> {
        Ok(self.db.prepare_cached(
            "SELECT c.ordinal,d.source_hash FROM semantic_raw_documents d JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.batch_id=?1 AND d.language=?2 AND d.path=?3 LIMIT 2",
        )?.query_map(params![self.batch_id, language, path], |row| Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The next `(proof id, language, path)` of the capture at `ordinal`, after `after`.
    pub(crate) fn capture_proof_document_after(
        &self,
        ordinal: u32,
        after: &str,
    ) -> Result<Option<(String, String, String)>> {
        Ok(self.db.prepare_cached("SELECT lower(hex(p.proof_id)),d.language,d.path FROM semantic_raw_captures c JOIN semantic_raw_proofs p ON p.capture_id=c.capture_id JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE c.batch_id=?1 AND c.ordinal=?2 AND p.proof_id>?3 ORDER BY p.proof_id LIMIT 1")?.query_row(
            params![self.batch_id, ordinal, id_codec::digest_cursor(after)?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?)
    }

    /// The next excluded `(language, path)` after `after`.
    pub(crate) fn exclusion_after(&self, after: (&str, &str)) -> Result<Option<(String, String)>> {
        Ok(self.db.prepare_cached("SELECT language,path FROM semantic_raw_exclusions WHERE batch_id=?1 AND (language,path)>(?2,?3) ORDER BY language,path LIMIT 1")?.query_row(
            params![self.batch_id, after.0, after.1],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?)
    }

    /// The capture that records exactly `key`.
    pub(crate) fn capture_id(&self, key: &CaptureKey<'_>) -> Result<Option<i64>> {
        Ok(self.db.prepare_cached("SELECT capture_id FROM semantic_raw_captures WHERE batch_id=?1 AND ordinal=?2 AND languages=?3 AND producer_id=?4 AND artifact_hash=?5 AND source_set_id=?6 AND captured_revision=?7 AND decoder_version=?8 AND length(binary_bytes)=?9")?.query_row(
            params![self.batch_id, key.ordinal, key.languages_json, key.producer_id, key.artifact_hash,
                key.source_set_id, key.captured_revision, key.decoder_version, key.byte_length], |row| row.get(0),
        ).optional()?)
    }

    /// How many captures the batch has, counted up to `limit`.
    pub(crate) fn capture_count(&self, limit: i64) -> Result<i64> {
        Ok(self.db.prepare_cached("SELECT COUNT(*) FROM (SELECT ordinal FROM semantic_raw_captures WHERE batch_id=?1 ORDER BY ordinal LIMIT ?2)")?.query_row( params![self.batch_id, limit], |row| row.get(0))?)
    }

    /// Reads the capture's stored binary from `offset` into `buffer`; `0` at its end.
    pub(crate) fn read_capture(
        &self,
        capture_id: i64,
        offset: u64,
        buffer: &mut [u8],
    ) -> Result<usize> {
        let mut blob = self.db.blob_open(
            rusqlite::MAIN_DB,
            "semantic_raw_captures",
            "binary_bytes",
            capture_id,
            true,
        )?;
        blob.seek(SeekFrom::Start(offset))?;
        Ok(blob.read(buffer)?)
    }

    /// Up to `limit` proof identities of one document of the capture, `(language, path)`,
    /// after `after` (record kind, fact digest), in the order of the
    /// `(document, record kind, fact digest)` index, which serves them without reading
    /// any other document's proofs. `each` sees a row's borrowed fields before anything is
    /// copied out of it.
    pub(crate) fn document_proofs(
        &self,
        capture_id: i64,
        document: (&str, &str),
        after: (&str, &str),
        limit: i64,
        each: &mut dyn FnMut(WitnessProofRow<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut statement = self.db.prepare_cached(
            "SELECT lower(hex(proof_id)),record_kind,lower(hex(fact_digest)) FROM semantic_raw_proofs WHERE document_id=(SELECT document_id FROM semantic_raw_proof_documents WHERE capture_id=?1 AND language=?2 AND path=?3) AND (record_kind,fact_digest)>(?4,?5) ORDER BY record_kind,fact_digest LIMIT ?6",
        )?;
        let mut rows = statement.query(params![
            capture_id,
            document.0,
            document.1,
            after.0,
            id_codec::digest_cursor(after.1)?,
            limit
        ])?;
        while let Some(row) = rows.next()? {
            each(WitnessProofRow {
                proof_id: row.get_ref(0)?.as_str()?,
                record_kind: row.get_ref(1)?.as_str()?,
                fact_digest: row.get_ref(2)?.as_str()?,
                language: document.0,
                path: document.1,
            })?;
        }
        Ok(())
    }

    /// How many of the capture's proof IDs follow `after`, up to `limit`, and the last of them,
    /// read from the capture's proof-ID index alone.
    pub(crate) fn proof_ids_after(
        &self,
        capture_id: i64,
        after: &str,
        limit: i64,
    ) -> Result<(i64, Option<String>)> {
        Ok(self.db.prepare_cached("SELECT count(*),CASE WHEN max(proof_id) IS NULL THEN NULL ELSE lower(hex(max(proof_id))) END FROM (SELECT proof_id FROM semantic_raw_proofs WHERE capture_id=?1 AND proof_id>?2 ORDER BY proof_id LIMIT ?3)")?.query_row(
            params![capture_id, id_codec::digest_cursor(after)?, limit], |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Up to `limit` proof identities of the capture after `after`, in proof order: the walk
    /// witnessed S did before #1245, kept as its tests' reference. `each` sees a row's
    /// borrowed fields before anything is copied out of it.
    #[cfg(test)]
    pub(crate) fn witness_proofs(
        &self,
        capture_id: i64,
        after: &str,
        limit: i64,
        each: &mut dyn FnMut(WitnessProofRow<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut statement = self.db.prepare_cached(
            "SELECT lower(hex(p.proof_id)),p.record_kind,lower(hex(p.fact_digest)),d.language,d.path FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE p.capture_id=?1 AND p.proof_id>?2 ORDER BY p.proof_id LIMIT ?3",
        )?;
        let mut rows =
            statement.query(params![capture_id, id_codec::digest_cursor(after)?, limit])?;
        while let Some(row) = rows.next()? {
            each(WitnessProofRow {
                proof_id: row.get_ref(0)?.as_str()?,
                record_kind: row.get_ref(1)?.as_str()?,
                fact_digest: row.get_ref(2)?.as_str()?,
                language: row.get_ref(3)?.as_str()?,
                path: row.get_ref(4)?.as_str()?,
            })?;
        }
        Ok(())
    }

    /// The capture's next proof ID after `after`.
    pub(crate) fn proof_id_after(&self, capture_id: i64, after: &str) -> Result<Option<String>> {
        Ok(self.db.prepare_cached("SELECT lower(hex(proof_id)) FROM semantic_raw_proofs WHERE capture_id=?1 AND proof_id>?2 ORDER BY proof_id LIMIT 1")?.query_row(
            params![capture_id, id_codec::digest_cursor(after)?], |row| row.get(0),
        ).optional()?)
    }

    /// The capture's next document accelerator key after `after`.
    pub(crate) fn document_key_after(
        &self,
        capture_id: i64,
        after: (&str, &str),
    ) -> Result<Option<(String, String)>> {
        Ok(self.db.prepare_cached("SELECT language,path FROM semantic_raw_documents WHERE capture_id=?1 AND (language,path)>(?2,?3) ORDER BY language,path LIMIT 1")?.query_row(
            params![capture_id, after.0, after.1], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?)
    }

    /// The capture's next document accelerator row after `after`.
    pub(crate) fn document_after(
        &self,
        capture_id: i64,
        after: (&str, &str),
    ) -> Result<Option<RetainedDocument>> {
        Ok(self.db.prepare_cached("SELECT rowid,language,path,source_hash,wire_digest,capped FROM semantic_raw_documents WHERE capture_id=?1 AND (language,path)>(?2,?3) ORDER BY language,path LIMIT 1")?.query_row(
            params![capture_id, after.0, after.1], |row| Ok(RetainedDocument {
                language: row.get(1)?,
                path: row.get(2)?,
                source_hash: row.get(3)?,
                wire_digest: row.get(4)?,
                capped: row.get(5)?,
            }),
        ).optional()?)
    }

    /// Whether the capture's accelerator row of `document` records exactly it; `None` when
    /// the capture has no such row.
    pub(crate) fn document_matches(
        &self,
        capture_id: i64,
        document: &RetainedDocument,
    ) -> Result<Option<bool>> {
        Ok(self.db.prepare_cached("SELECT source_hash=?4 AND wire_digest=?5 AND capped=?6 FROM semantic_raw_documents WHERE capture_id=?1 AND language=?2 AND path=?3")?.query_row(
            params![capture_id, document.language, document.path, document.source_hash, document.wire_digest, document.capped], |row| row.get(0)).optional()?)
    }

    /// Whether the capture's row of `proof` records exactly it; `None` when the capture has
    /// no such row.
    pub(crate) fn proof_matches(
        &self,
        capture_id: i64,
        proof: &RetainedProof,
    ) -> Result<Option<bool>> {
        Ok(self.db.prepare_cached("SELECT p.record_kind=?3 AND p.fact_digest=?4 AND d.language=?5 AND d.path=?6 FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE p.capture_id=?1 AND p.proof_id=?2")?.query_row(
            params![capture_id, id_codec::digest(&proof.proof_id)?, proof.record_kind, id_codec::digest(&proof.fact_digest)?, proof.language, proof.path], |row| row.get(0)).optional()?)
    }

    /// Whether S copies `document` under `filter`, read in this snapshot.
    pub(crate) fn copies(&self, filter: &CopyFilter, document: &DocumentKey) -> Result<bool> {
        filter.copies(self.db, document)
    }
}

#[cfg(feature = "test-support")]
impl Store {
    /// Existing-only proof access. Unlike activation this cannot initialize, recover or
    /// recreate the preserved index. The ordinary pinned reader still admits each snapshot.
    pub(crate) fn compact_proof_readonly(
        roots: topology::TopologyRoots,
        identity: topology::WorkspaceIdentity,
    ) -> Result<Self> {
        let _guard = roots.index_use_existing(&identity)?;
        ensure!(roots.index_db(&identity).is_file(), "proof index missing");
        Self::unopened(roots, identity)
    }

    pub(crate) fn with_compact_proof<T>(
        &self,
        pin: IndexPin,
        producer: &str,
        read: impl FnOnce(&NativeReader<'_>, &RetainedBatchRows<'_>) -> Result<T>,
    ) -> Result<T> {
        self.native_at(pin, |db, selected| {
            let (batch_id, captured): (i64, String) = db.query_row(
                "SELECT batch_id,captured_pin FROM semantic_revision_raw_selections WHERE revision_id=?1 AND producer_id=?2",
                params![selected.key, producer],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let revision: i64 = db.query_row(
                "SELECT published_index_revision FROM native_revisions WHERE id=?1",
                [&captured],
                |row| row.get(0),
            )?;
            let captured_pin = IndexPin {
                index_generation: pin.index_generation,
                index_revision: u64::try_from(revision)?,
            };
            let reader = NativeReader {
                store: self,
                db,
                selected,
            };
            read(&reader, &RetainedBatchRows::new(db, batch_id, captured_pin))
        })
    }
}

#[cfg(feature = "test-support")]
impl RetainedBatchRows<'_> {
    pub(crate) fn compact_capture_rows(&self) -> Result<Vec<(u32, i64, String, u64)>> {
        let limit = crate::semantic_batch::BatchLimits::PRODUCTION.artifacts as i64;
        let rows = self.db.prepare_cached(
            "SELECT ordinal,capture_id,artifact_hash,length(binary_bytes) FROM semantic_raw_captures WHERE batch_id=?1 ORDER BY ordinal LIMIT ?2",
        )?.query_map(params![self.batch_id, limit + 1], |row| {
            Ok((row.get::<_, u32>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(rows.len() as i64 <= limit, "proof capture limit");
        rows.into_iter()
            .map(|(ordinal, id, sha, length)| Ok((ordinal, id, sha, u64::try_from(length)?)))
            .collect()
    }

    /// Streams published document/proof/shared-key ownership, not unselected raw prewrites.
    pub(crate) fn compact_inventory(
        &self,
        capture: i64,
        mut each: impl FnMut(&str, serde_json::Value) -> Result<()>,
    ) -> Result<()> {
        use serde_json::json;
        let mut statement = self.db.prepare_cached(
            "SELECT language,path,source_hash,wire_digest,capped FROM semantic_raw_documents WHERE capture_id=?1 ORDER BY language,path",
        )?;
        let mut rows = statement.query([capture])?;
        while let Some(row) = rows.next()? {
            each(
                "documents",
                json!({
                    "language": row.get::<_, String>(0)?,
                    "path": row.get::<_, String>(1)?,
                    "sourceHash": row.get::<_, String>(2)?,
                    "wireDigest": row.get::<_, String>(3)?,
                    "capped": row.get::<_, i64>(4)?,
                }),
            )?;
        }
        let mut statement = self.db.prepare_cached(
            "SELECT language,path FROM semantic_raw_proof_documents WHERE capture_id=?1 ORDER BY language,path",
        )?;
        let mut rows = statement.query([capture])?;
        while let Some(row) = rows.next()? {
            each(
                "owners",
                json!({
                    "language": row.get::<_, String>(0)?,
                    "path": row.get::<_, String>(1)?,
                }),
            )?;
        }
        let mut statement = self.db.prepare_cached(
            "SELECT lower(hex(p.proof_id)),p.record_kind,lower(hex(p.fact_digest)),d.language,d.path FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE p.capture_id=?1 ORDER BY p.proof_id",
        )?;
        let mut rows = statement.query([capture])?;
        while let Some(row) = rows.next()? {
            each(
                "proofs",
                json!({
                    "proofId": row.get::<_, String>(0)?,
                    "kind": row.get::<_, String>(1)?,
                    "factDigest": row.get::<_, String>(2)?,
                    "language": row.get::<_, String>(3)?,
                    "path": row.get::<_, String>(4)?,
                }),
            )?;
        }
        let mut statement = self.db.prepare_cached(
            "SELECT symbol,scope,language,path,fact_digest FROM semantic_raw_shared_keys WHERE capture_id=?1 ORDER BY symbol,scope,language,path,fact_digest",
        )?;
        let mut rows = statement.query([capture])?;
        while let Some(row) = rows.next()? {
            each(
                "sharing",
                json!({
                    "symbol": row.get::<_, String>(0)?,
                    "scope": row.get::<_, String>(1)?,
                    "language": row.get::<_, String>(2)?,
                    "path": row.get::<_, String>(3)?,
                    "factDigest": row.get::<_, String>(4)?,
                }),
            )?;
        }
        Ok(())
    }
}
