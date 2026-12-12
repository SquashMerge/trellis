//! Same-artifact comparisons against the production whole-stream walk, before deduplication.
use super::*;
use std::io::Cursor;
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Debug, Default, PartialEq)]
struct Records {
    documents: Vec<(String, String, String, Option<DocumentCap>, usize)>,
    claims: Vec<CapturedClaim>,
    skipped: Vec<Option<Vec<String>>>,
    ended: usize,
}

impl ClaimSink for Records {
    fn begin_document(&mut self, doc: &UnitDocument<'_>) -> Result<(), ScipCaptureError> {
        self.documents.push((
            doc.path.into(),
            doc.language.into(),
            doc.wire_digest.into(),
            doc.cap,
            self.claims.len(),
        ));
        Ok(())
    }

    fn claim(&mut self, claim: CapturedClaim) -> Result<(), ScipCaptureError> {
        self.claims.push(claim);
        Ok(())
    }

    fn end_document(&mut self) -> Result<(), ScipCaptureError> {
        self.ended += 1;
        Ok(())
    }

    fn skipped_document(&mut self, symbols: Option<&[String]>) -> Result<(), ScipCaptureError> {
        self.skipped.push(symbols.map(<[String]>::to_vec));
        Ok(())
    }
}

fn context<'a>(
    hash: &'a str,
    roots: &'a ModuleRoots,
    cargo: &'a CargoTargets,
    assigned: u64,
) -> AuthenticatedArtifact<'a> {
    AuthenticatedArtifact {
        artifact_hash: hash,
        producer_id: "scip-test",
        producer_version: "1.0.0",
        source_set_id: "app",
        source_revision: "r1",
        position_encoding: 1,
        protocol_version: 0,
        text_document_encoding: 1,
        project_root_uri: "file:///synthetic",
        module_roots: roots,
        cargo_targets: cargo,
        assigned_documents: assigned,
    }
}

fn document_source(path: &str) -> Result<DocumentSource<'static>, ScipCaptureError> {
    let documents = tests::vector_documents(tests::FULL);
    let source = documents
        .iter()
        .find(|d| d.relative_path == path)
        .ok_or_else(|| invalid("unlisted document"))?;
    Ok(DocumentSource {
        language: source.language.clone(),
        bytes: Cow::Borrowed(source.source_bytes),
        content_hash: source.content_hash.clone(),
    })
}

struct Comparison {
    records: Records,
    spans: Vec<DocumentSpan>,
    priors: Vec<Option<Vec<String>>>,
}

fn compare(bytes: &[u8], limits: &BatchLimits) -> (Records, Vec<DocumentSpan>) {
    let compared = compare_mask(bytes, limits, &["src/A.js", "src/B.js"]);
    (compared.records, compared.spans)
}

fn compare_mask(bytes: &[u8], limits: &BatchLimits, assigned: &[&str]) -> Comparison {
    let roots = ModuleRoots::default();
    let cargo = CargoTargets::default();
    let hash = sha(bytes);
    let artifact = context(&hash, &roots, &cargo, assigned.len() as u64);
    let mut resolve = |path: &str, _: &str| {
        if !assigned.contains(&path) {
            return Err(ScipCaptureError::Skip);
        }
        document_source(path)
    };
    let flag = Arc::new(AtomicBool::new(false));
    let mut whole = Records::default();
    let mut whole_counters = BatchCounters::default();
    let ranges = decode_document_ranges(
        bytes,
        bytes.len() as u64,
        &artifact,
        &mut resolve,
        &mut whole_counters,
        limits,
        &mut whole,
        &flag,
    )
    .unwrap();
    let mut ranged = Records::default();
    let mut range_counters = BatchCounters::default();
    assert_eq!(
        ranges
            .replay(
                &mut Cursor::new(bytes),
                &mut resolve,
                &mut range_counters,
                &mut ranged,
                &flag,
            )
            .unwrap(),
        ranges.summary()
    );
    assert_eq!(whole, ranged, "pre-dedup document records");
    assert_eq!(whole_counters.wire_fields, range_counters.wire_fields);
    assert_eq!(whole_counters.candidates, range_counters.candidates);
    assert_eq!(range_counters.live_unit_buffers, 0);
    assert_eq!(range_counters.live_unit_buffers_high_water, 1);
    assert_eq!(
        whole_counters.unit_buffer_high_water_bytes,
        range_counters.unit_buffer_high_water_bytes
    );
    let priors = ranges
        .skipped_priors()
        .map(|(_, prior)| prior.map(<[String]>::to_vec))
        .collect();
    let skipped: Vec<_> = ranges
        .skipped_priors()
        .filter(|(span, _)| !assigned.contains(&span.relative_path.as_str()))
        .map(|(_, prior)| prior.map(<[String]>::to_vec))
        .collect();
    assert_eq!(
        whole.skipped, skipped,
        "prospective original owner presence"
    );
    Comparison {
        records: whole,
        spans: ranges.spans().cloned().collect(),
        priors,
    }
}

#[test]
fn compact_join_1663_decode_context() {
    use tests::message;
    let full = hex::decode(tests::FULL).unwrap();
    let (_, first, _) = next_field(&full, 0).unwrap();
    let tool = message(1, b"scip-test");
    let late = [
        vec![0x20, 1],
        message(3, b"file:///synthetic"),
        message(2, &message(2, b"1.0.0")),
    ]
    .concat();
    let external = message(
        3,
        &[message(1, b"external#"), message(4, &message(1, b"other#"))].concat(),
    );
    let bytes = [
        message(1, &message(2, &tool)),
        full[..first.end].to_vec(),
        external.clone(),
        full[first.end..].to_vec(),
        message(1, &late),
        external,
    ]
    .concat();
    let (records, spans) = compare(&bytes, &BatchLimits::PRODUCTION);
    assert_eq!(
        spans.iter().map(|span| span.ordinal).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(spans[1].document_ordinal, 1);
    assert!(
        records
            .claims
            .iter()
            .all(|claim| claim.envelope.raw["symbol"] != "external#")
    );
    let roots = ModuleRoots::default();
    let cargo = CargoTargets::default();
    let hash = sha(&bytes);
    let artifact = context(&hash, &roots, &cargo, 2);
    let flag = Arc::new(AtomicBool::new(false));
    let mut resolve = |path: &str, _: &str| document_source(path);
    let mut counters = BatchCounters::default();
    let mut whole = Records::default();
    let ranges = decode_document_ranges(
        &bytes[..],
        bytes.len() as u64,
        &artifact,
        &mut resolve,
        &mut counters,
        &BatchLimits::PRODUCTION,
        &mut whole,
        &flag,
    )
    .unwrap();
    assert_eq!(ranges.summary().external_symbols, 2);
    assert_eq!(ranges.summary().relationships, 3);
    assert_eq!(ranges.context_spans().len(), 4);
    #[cfg(feature = "test-support")]
    {
        let mut observed = Vec::new();
        let shared = observe_index_fields(
            &bytes,
            &BatchLimits::PRODUCTION,
            &mut |path, digest, offset, length| {
                observed.push((path, digest, offset, length));
                Ok(())
            },
            &flag,
        )
        .unwrap();
        assert_eq!(shared, ranges.shared_wire_digest());
        assert_eq!(
            observed,
            ranges
                .spans()
                .map(|span| (
                    span.relative_path.clone(),
                    span.wire_digest.clone(),
                    span.field_offset,
                    span.field_length,
                ))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            observe_index_fields(
                &bytes,
                &BatchLimits {
                    wire_fields: 0,
                    ..BatchLimits::PRODUCTION
                },
                &mut |_, _, _, _| Ok(()),
                &flag
            )
            .unwrap_err(),
            limit("wire fields")
        );
    }
    let mut guarded = OnlyDocuments {
        input: Cursor::new(&bytes[..]),
        spans: ranges
            .spans()
            .map(|span| span.field_offset..span.field_offset + span.field_length)
            .collect(),
        read: 0,
    };
    ranges
        .replay(
            &mut guarded,
            &mut resolve,
            &mut BatchCounters::default(),
            &mut Records::default(),
            &flag,
        )
        .unwrap();
    assert_eq!(
        guarded.read,
        spans.iter().map(|span| span.field_length).sum::<u64>()
    );
    assert!(
        guarded.read < bytes.len() as u64,
        "shared context was not read again"
    );
    let mut corrupt = bytes.clone();
    corrupt[spans[0].payload_offset as usize] ^= 1;
    assert_eq!(
        ranges
            .decode_document(
                0,
                &mut Cursor::new(corrupt),
                &mut resolve,
                &mut BatchCounters::default(),
                &mut Records::default(),
                &flag
            )
            .unwrap_err(),
        invalid("document range identity")
    );
    flag.store(true, Ordering::Relaxed);
    assert_eq!(
        ranges
            .decode_document(
                0,
                &mut Cursor::new(&bytes),
                &mut resolve,
                &mut BatchCounters::default(),
                &mut Records::default(),
                &flag
            )
            .unwrap_err(),
        ScipCaptureError::Cancelled
    );
    flag.store(false, Ordering::Relaxed);
    for (limits, expected) in [
        (
            BatchLimits {
                external_symbols: 1,
                ..BatchLimits::PRODUCTION
            },
            limit("index entries"),
        ),
        (
            BatchLimits {
                relationships_per_artifact: 2,
                ..BatchLimits::PRODUCTION
            },
            limit("relationships"),
        ),
    ] {
        let input = tests::vector_input(&bytes, tests::vector_documents(tests::FULL));
        assert_eq!(
            decode_authenticated_with(&input, &limits, &flag).unwrap_err(),
            expected
        );
    }
    let bad = [bytes, message(1, &message(2, &message(2, b"wrong")))].concat();
    let input = tests::vector_input(&bad, tests::vector_documents(tests::FULL));
    assert_eq!(
        decode_authenticated(&input, &flag).unwrap_err(),
        invalid("tool binding")
    );
    let (_, _, payload) = next_field(&full, 0).unwrap();
    let duplicate_path = [
        message(
            2,
            &[full[payload].to_vec(), message(1, b"src/A.js")].concat(),
        ),
        full[first.end..].to_vec(),
    ]
    .concat();
    let input = tests::vector_input(&duplicate_path, tests::vector_documents(tests::FULL));
    assert_eq!(
        decode_authenticated(&input, &flag).unwrap_err(),
        limit("repeated field")
    );
}

struct OnlyDocuments<'a> {
    input: Cursor<&'a [u8]>,
    spans: Vec<std::ops::Range<u64>>,
    read: u64,
}

impl Read for OnlyDocuments<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let at = self.input.position();
        if !self
            .spans
            .iter()
            .any(|span| span.contains(&at) && at + buffer.len() as u64 <= span.end)
        {
            return Err(std::io::Error::other(
                "read outside original document fields",
            ));
        }
        let count = self.input.read(buffer)?;
        self.read += count as u64;
        Ok(count)
    }
}

impl Seek for OnlyDocuments<'_> {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.input.seek(position)
    }
}

#[test]
fn compact_join_1663_decode_skip_priors() {
    let bytes = hex::decode(tests::FULL).unwrap();
    let removed = compare_mask(&bytes, &BatchLimits::PRODUCTION, &[]);
    assert!(removed.records.documents.is_empty());
    assert!(removed.records.claims.is_empty());
    assert_eq!(
        removed.records.skipped,
        [Some(vec!["A#".into()]), Some(vec![])]
    );
    assert_eq!(
        removed.priors, removed.records.skipped,
        "every owner of the wholly replaced artifact supplies old presence"
    );
    let partial = compare_mask(&bytes, &BatchLimits::PRODUCTION, &["src/B.js"]);
    assert_eq!(partial.records.skipped, [Some(vec!["A#".into()])]);
    assert_eq!(partial.records.documents.len(), 1);
    for limits in [
        BatchLimits {
            document_occurrences: 0,
            ..BatchLimits::PRODUCTION
        },
        BatchLimits {
            document_symbols: 0,
            ..BatchLimits::PRODUCTION
        },
    ] {
        let capped = compare_mask(&bytes, &limits, &[]);
        assert_eq!(capped.records.skipped, [None, Some(vec![])]);
        assert_eq!(capped.priors, [None, Some(vec![])]);
    }
    let mut index = types::Index::parse_from_bytes(&bytes).unwrap();
    index.documents[0].occurrences[0].range = vec![0, 10, 9];
    let invalid_range = index.write_to_bytes().unwrap();
    let assigned = compare_mask(
        &invalid_range,
        &BatchLimits::PRODUCTION,
        &["src/A.js", "src/B.js"],
    );
    assert_eq!(
        assigned.records.documents[0].3,
        Some(DocumentCap::InvalidRange)
    );
    assert_eq!(
        assigned.priors[0],
        Some(vec!["A#".into()]),
        "assigned-only invalid-range capping is not an identity-only unknown"
    );
    let skipped = compare_mask(&invalid_range, &BatchLimits::PRODUCTION, &[]);
    assert_eq!(assigned.priors, skipped.records.skipped);
    let mut info = types::SymbolInformation::new();
    info.symbol = "information-only#".into();
    index.documents[1].symbols.push(info);
    let information = compare_mask(
        &index.write_to_bytes().unwrap(),
        &BatchLimits::PRODUCTION,
        &[],
    );
    assert_eq!(
        information.records.skipped[1],
        Some(vec!["information-only#".into()])
    );
    let roots = ModuleRoots::default();
    let cargo = CargoTargets::default();
    let hash = sha(&bytes);
    let artifact = context(&hash, &roots, &cargo, 2);
    let placeholder =
        crate::skipped_source::placeholder("javascript", crate::skipped_source::Skip::Oversized);
    let mut resolve = |path: &str, _: &str| {
        let mut source = document_source(path)?;
        if path == "src/A.js" {
            source.bytes = Cow::Owned(placeholder.as_bytes().to_vec());
            source.content_hash = sha(&source.bytes);
        }
        Ok(source)
    };
    let flag = Arc::new(AtomicBool::new(false));
    let mut unread = Records::default();
    let ranges = decode_document_ranges(
        &bytes[..],
        bytes.len() as u64,
        &artifact,
        &mut resolve,
        &mut BatchCounters::default(),
        &BatchLimits::PRODUCTION,
        &mut unread,
        &flag,
    )
    .unwrap();
    assert!(unread.claims.is_empty());
    assert_eq!(
        ranges.skipped_priors().next().unwrap().1,
        Some(["A#".to_owned()].as_slice()),
        "an unread assigned source does not erase its original prospective presence"
    );
    let mut replayed = Records::default();
    ranges
        .replay(
            &mut Cursor::new(&bytes),
            &mut resolve,
            &mut BatchCounters::default(),
            &mut replayed,
            &flag,
        )
        .unwrap();
    assert_eq!(unread, replayed);
}

#[test]
fn compact_join_1663_decode_budget_replay() {
    let bytes = hex::decode(tests::FULL).unwrap();
    let roots = ModuleRoots::default();
    let cargo = CargoTargets::default();
    let hash = sha(&bytes);
    let artifact = context(&hash, &roots, &cargo, 2);
    let flag = Arc::new(AtomicBool::new(false));
    let mut resolve = |path: &str, _: &str| document_source(path);
    let mut whole_counters = BatchCounters {
        wire_fields: 7,
        candidates: 3,
        ..BatchCounters::default()
    };
    let mut whole = Records::default();
    let limits = BatchLimits {
        wire_fields: 43,
        candidates: 8,
        ..BatchLimits::PRODUCTION
    };
    let ranges = decode_document_ranges(
        &bytes[..],
        bytes.len() as u64,
        &artifact,
        &mut resolve,
        &mut whole_counters,
        &limits,
        &mut whole,
        &flag,
    )
    .unwrap();
    let mut replay_counters = BatchCounters {
        wire_fields: 7,
        candidates: 3,
        ..BatchCounters::default()
    };
    ranges
        .replay(
            &mut Cursor::new(&bytes),
            &mut resolve,
            &mut replay_counters,
            &mut Records::default(),
            &flag,
        )
        .unwrap();
    assert_eq!(whole_counters.wire_fields, 43);
    assert_eq!(replay_counters.candidates, whole_counters.candidates);
    assert_eq!(
        ranges
            .replay(
                &mut Cursor::new(&bytes),
                &mut resolve,
                &mut BatchCounters::default(),
                &mut Records::default(),
                &flag
            )
            .unwrap_err(),
        invalid("range accounting checkpoint")
    );
    let mut exceeded = BatchCounters {
        wire_fields: 43,
        ..BatchCounters::default()
    };
    let mut untouched = Cursor::new(&bytes);
    assert_eq!(
        ranges
            .decode_document(
                0,
                &mut untouched,
                &mut resolve,
                &mut exceeded,
                &mut Records::default(),
                &flag
            )
            .unwrap_err(),
        limit("wire fields")
    );
    assert_eq!(
        untouched.position(),
        0,
        "an exhausted ledger reads no document bytes"
    );
    let mut skipped = |_: &str, _: &str| Err(ScipCaptureError::Skip);
    assert_eq!(
        ranges
            .replay(
                &mut Cursor::new(&bytes),
                &mut skipped,
                &mut BatchCounters {
                    wire_fields: 7,
                    candidates: 3,
                    ..BatchCounters::default()
                },
                &mut Records::default(),
                &flag
            )
            .unwrap_err(),
        invalid("missing artifact document")
    );
    for limits in [
        BatchLimits {
            wire_fields: 35,
            ..BatchLimits::PRODUCTION
        },
        BatchLimits {
            candidates: 4,
            ..BatchLimits::PRODUCTION
        },
        BatchLimits {
            relationships_per_artifact: 0,
            ..BatchLimits::PRODUCTION
        },
        BatchLimits {
            unit_expansion_bytes: 1,
            ..BatchLimits::PRODUCTION
        },
        BatchLimits {
            message_depth: 1,
            ..BatchLimits::PRODUCTION
        },
    ] {
        let input = tests::vector_input(&bytes, tests::vector_documents(tests::FULL));
        assert!(matches!(
            decode_authenticated_with(&input, &limits, &flag),
            Err(ScipCaptureError::LimitExceeded(_))
        ));
    }
    // Packed, unpacked and split legacy ranges retain the same canonical facts, but each
    // keeps its own original artifact proof identity and wire-work charges.
    let mut index = types::Index::parse_from_bytes(&bytes).unwrap();
    index.documents[0].occurrences.truncate(1);
    let normal = index.write_to_bytes().unwrap();
    let (expected, _) = compare(&normal, &BatchLimits::PRODUCTION);
    for range in [vec![8, 0, 8, 9, 8, 10], vec![10, 1, 0, 8, 9, 10, 1, 10]] {
        let occurrence = [range, tests::message(2, b"A#"), vec![24, 1]].concat();
        let doc = [
            tests::message(1, b"src/A.js"),
            tests::message(2, &occurrence),
            tests::message(4, b"javascript"),
            vec![0x30, 1],
        ]
        .concat();
        let second = tests::message(2, &index.documents[1].write_to_bytes().unwrap());
        let variant = [tests::message(2, &doc), second].concat();
        let (actual, _) = compare(&variant, &BatchLimits::PRODUCTION);
        assert_eq!(
            actual.claims[0].canonical_bytes,
            expected.claims[0].canonical_bytes
        );
        assert_eq!(actual.claims[0].fact_digest, expected.claims[0].fact_digest);
        assert_ne!(
            actual.claims[0].captured_proof_id,
            expected.claims[0].captured_proof_id
        );
    }
}

#[test]
fn compact_join_1663_decode_collisions() {
    use crate::store::staging::{Stage, StageClaimSink, UNIT_ROLLBACK};
    let bytes = hex::decode(tests::FULL).unwrap();
    let (records, _) = compare(&bytes, &BatchLimits::PRODUCTION);
    let claim = records
        .claims
        .iter()
        .find(|claim| claim.envelope.record_kind == "symbolInformation")
        .unwrap();
    for collision in [
        ScipCaptureError::DigestCollision,
        ScipCaptureError::NonUniqueProof,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut stage = Stage::create(temp.path(), "collision", "1").unwrap();
        let budget = stage.budget(&BatchLimits::PRODUCTION);
        let conn = stage.conn().unwrap();
        conn.execute_batch(
            "INSERT INTO sources VALUES(0,'javascript','src/A.js','hash',18);
             INSERT INTO coverage(source_ord,artifact) VALUES(0,0);
             INSERT INTO artifacts(ordinal,path,languages,sha256,byte_length) VALUES(0,'index.scip','[\"javascript\"]','hash',1);",
        ).unwrap();
        let mut sink = StageClaimSink::new(conn, &budget, 0);
        sink.begin_document(&UnitDocument {
            path: "src/A.js",
            language: "javascript",
            wire_digest: "wire",
            cap: None,
        })
        .unwrap();
        sink.claim(claim.clone()).unwrap();
        sink.claim(claim.clone()).unwrap();
        assert_eq!(
            conn.query_row("SELECT claims FROM info_keys", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT global+total FROM info_symbols", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        let mut injected = claim.clone();
        if collision == ScipCaptureError::DigestCollision {
            injected.canonical_bytes.push(0);
        } else {
            injected.fact_digest = "f".repeat(64);
        }
        assert_eq!(sink.claim(injected).unwrap_err(), collision);
        conn.execute_batch(UNIT_ROLLBACK).unwrap();
    }
}

#[test]
fn compact_join_1663_decode_documents() {
    let bytes = hex::decode(tests::FULL).unwrap();
    let (records, spans) = compare(&bytes, &BatchLimits::PRODUCTION);
    assert_eq!(spans.len(), 2);
    assert_eq!(records.documents.len(), 2);
    assert!(records.claims.len() > 1);
    assert_eq!(spans[0].field_offset, 0);
    assert_eq!(spans[1].ordinal, 1);
    assert_eq!(
        spans[0].field_offset + spans[0].field_length,
        spans[1].field_offset
    );
    for claim in &records.claims {
        assert_eq!(claim.artifact_hash, sha(&bytes));
    }
}
