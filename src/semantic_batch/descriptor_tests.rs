use super::{
    BatchLimits,
    descriptor::{
        ArtifactEntry, CoverageRow, Descriptor, Disposition, ExclusionReason, Page, PageEntry,
        PageKind, RowOrder, SourceManifestHasher, SourceRow, basis_artifact_ordinal,
        check_page_bytes, parse_page,
    },
};
use crate::{
    native_evidence as native,
    native_ids::{canonical, digest},
    scip_admission::{PinnedProducer, pinned_producer_by_id},
    scip_raw::{self, Completion, ScipCaptureError},
};
use serde_json::{Value, json};

fn hex(c: char) -> String {
    c.to_string().repeat(64)
}

fn descriptor_json() -> Value {
    let producer = pinned_producer_by_id("trellis-synthetic-scip").unwrap();
    json!({
        "formatVersion": 1,
        "trustOrigin": "syntheticProfile",
        "profileId": "trellis-synthetic-scip-v1",
        "decoderVersion": scip_raw::DECODER_VERSION,
        "producer": {
            "name": producer.name, "version": producer.version, "identityKind": "generatorSource",
            "executableHash": producer.executable_hash, "positionEncoding": 1,
            "languages": producer.languages,
        },
        "sourceSet": {"id": "set", "rootId": "root", "languages": ["java", "javascript"], "dependencies": []},
        "sourceRevision": "revision", "sourceManifestHash": hex('a'),
        "components": {"toolchainHash": hex('b'), "configHash": hex('c'), "dependencyHash": hex('d')},
        "metadata": {"protocolVersion": 0, "projectRoot": "file:///work", "textDocumentEncoding": 1},
        "completion": "complete",
        "totals": {"sourceDocuments": 3, "coveredDocuments": 3, "excludedDocuments": 0, "inheritedDocuments": 0, "pageBytes": 300, "artifactBytes": 30},
        "pages": [
            {"kind": "source", "ordinal": 0, "relativePath": "p/s0.json", "byteLength": 100, "sha256": hex('1'), "rowCount": 2},
            {"kind": "source", "ordinal": 1, "relativePath": "p/s1.json", "byteLength": 100, "sha256": hex('2'), "rowCount": 1},
            {"kind": "coverage", "ordinal": 0, "relativePath": "p/c0.json", "byteLength": 100, "sha256": hex('3'), "rowCount": 3},
        ],
        "artifacts": [
            {"ordinal": 0, "relativePath": "a/0.scip", "byteLength": 10, "sha256": hex('4'), "languages": ["java"]},
            {"ordinal": 1, "relativePath": "a/1.scip", "byteLength": 20, "sha256": hex('5'), "languages": ["javascript"]},
        ],
        "generation": null,
        "delta": null,
    })
}

fn descriptor_bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

type Change = fn(&mut Descriptor);

fn limits() -> BatchLimits {
    BatchLimits::PRODUCTION
}

fn admission_detail(error: ScipCaptureError) -> String {
    match error {
        ScipCaptureError::InvalidAdmission(detail) => detail,
        other => panic!("expected an admission error, got {other:?}"),
    }
}

#[test]
fn incremental_source_manifest_hash_equals_canonical_array_hash() {
    let rows = [
        ("java", "java/A.java", hex('1')),
        ("rust", "rust/lib.rs", hex('2')),
        ("javascript", "js/a.js", hex('3')),
    ];
    let documents: Vec<_> = rows
        .iter()
        .map(|(language, path, hash)| native::Document {
            key: native::DocumentKey {
                source_set_id: "set".into(),
                language: (*language).into(),
                path: (*path).into(),
            },
            revision_id: "revision".into(),
            content_hash: hash.clone(),
            byte_length: 1,
        })
        .collect();
    let revision = native::Revision {
        id: "revision".into(),
        source_set_id: "set".into(),
        documents,
        toolchain_hash: hex('b'),
        config_hash: hex('c'),
        dependency_hash: hex('d'),
    };
    let mut hasher = SourceManifestHasher::new("set");
    for (language, path, hash) in &rows {
        hasher.push(language, path, hash);
    }
    let incremental = hasher.finish();
    let array: Vec<Value> = rows
        .iter()
        .map(|(language, path, hash)| {
            json!({"document": {"sourceSetId": "set", "language": language, "path": path}, "contentHash": hash})
        })
        .collect();
    assert_eq!(incremental, digest(b"", &canonical(&json!(array))));
    assert_eq!(incremental, scip_raw::sha(&canonical(&json!(array))));
    assert_eq!(
        incremental,
        crate::semantic_import::manifest_hash(&revision)
    );
    assert_eq!(
        SourceManifestHasher::new("set").finish(),
        scip_raw::sha(b"[]")
    );
}

#[test]
fn descriptor_grammar_rejects_unknown_keys_and_versions() {
    let valid = descriptor_json();
    let bytes = descriptor_bytes(&valid);
    let parsed = Descriptor::parse_admitted(&bytes, &scip_raw::sha(&bytes), &limits()).unwrap();
    assert_eq!(parsed.completion, Completion::Complete);
    assert_eq!(parsed, Descriptor::parse(&bytes).unwrap());
    assert_eq!(
        serde_json::from_slice::<Value>(&serde_json::to_vec(&parsed).unwrap()).unwrap(),
        valid
    );

    for pointer in [
        "",
        "/producer",
        "/sourceSet",
        "/components",
        "/metadata",
        "/totals",
        "/pages/0",
        "/artifacts/0",
    ] {
        let mut changed = valid.clone();
        let target = if pointer.is_empty() {
            &mut changed
        } else {
            changed.pointer_mut(pointer).unwrap()
        };
        target["extra"] = json!(1);
        assert!(
            Descriptor::parse(&descriptor_bytes(&changed)).is_err(),
            "unknown key at {pointer:?} was accepted"
        );
    }
    for key in ["completion", "totals", "pages", "artifacts", "metadata"] {
        let mut changed = valid.clone();
        changed.as_object_mut().unwrap().remove(key);
        assert!(Descriptor::parse(&descriptor_bytes(&changed)).is_err());
    }
    let mut removed = valid.clone();
    removed["sourceSet"]
        .as_object_mut()
        .unwrap()
        .remove("dependencies");
    assert!(Descriptor::parse(&descriptor_bytes(&removed)).is_err());
    let mut kind = valid.clone();
    kind["producer"]["identityKind"] = json!("signed");
    assert!(Descriptor::parse(&descriptor_bytes(&kind)).is_err());
    let mut completion = valid.clone();
    completion["completion"] = json!("mostly");
    assert!(Descriptor::parse(&descriptor_bytes(&completion)).is_err());

    let mut version = valid.clone();
    version["formatVersion"] = json!(2);
    let bytes = descriptor_bytes(&version);
    assert_eq!(
        admission_detail(
            Descriptor::parse_admitted(&bytes, &scip_raw::sha(&bytes), &limits()).unwrap_err()
        ),
        "descriptor format version"
    );
    let mut decoder = valid.clone();
    decoder["decoderVersion"] = json!("scip-0.10.0/CapturedScipFactV1/1");
    let bytes = descriptor_bytes(&decoder);
    assert_eq!(
        admission_detail(
            Descriptor::parse_admitted(&bytes, &scip_raw::sha(&bytes), &limits()).unwrap_err()
        ),
        "descriptor decoder version"
    );
    let bytes = descriptor_bytes(&valid);
    assert_eq!(
        admission_detail(Descriptor::parse_admitted(&bytes, &hex('0'), &limits()).unwrap_err()),
        "descriptor digest"
    );
    let oversized = vec![b' '; 1024 * 1024 + 1];
    assert!(matches!(
        Descriptor::parse_admitted(&oversized, &scip_raw::sha(&oversized), &limits()),
        Err(ScipCaptureError::LimitExceeded(name)) if name == "descriptor bytes"
    ));
}

#[test]
fn descriptor_checks_pin_the_producer_and_total_the_entries() {
    let descriptor = Descriptor::parse(&descriptor_bytes(&descriptor_json())).unwrap();
    assert_eq!(
        descriptor.check_producer().unwrap().trust_origin,
        "syntheticProfile"
    );
    descriptor.check_pages(&limits()).unwrap();
    descriptor.check_artifacts(&limits()).unwrap();

    let mut crossed = descriptor.clone();
    crossed.trust_origin = "referenceProfile".into();
    assert!(crossed.check_producer().is_err());
    let mut hash = descriptor.clone();
    hash.producer.executable_hash = hex('0');
    assert_eq!(
        admission_detail(hash.check_producer().unwrap_err()),
        "producer profile pin"
    );

    let page_cases: [(&str, Change); 5] = [
        ("page totals", |d| d.totals.page_bytes += 1),
        ("page totals", |d| d.totals.source_documents += 1),
        ("page ordinals", |d| d.pages[1].ordinal = 5),
        ("page order", |d| d.pages.swap(1, 2)),
        ("coverage completion", |d| {
            d.completion = Completion::Partial
        }),
    ];
    for (detail, change) in page_cases {
        let mut changed = descriptor.clone();
        change(&mut changed);
        assert_eq!(
            admission_detail(changed.check_pages(&limits()).unwrap_err()),
            detail
        );
    }
    let mut too_many = descriptor.clone();
    too_many.pages[0].row_count = 1_001;
    assert!(matches!(
        too_many.check_pages(&limits()),
        Err(ScipCaptureError::LimitExceeded(name)) if name == "page rows"
    ));

    let artifact_cases: [(&str, Change); 4] = [
        ("artifact language", |d| {
            d.artifacts[0].languages = vec!["go".into()]
        }),
        ("artifact totals", |d| d.totals.artifact_bytes = 1),
        ("duplicate artifact", |d| {
            d.artifacts[1].sha256 = d.artifacts[0].sha256.clone()
        }),
        ("artifact ordinals", |d| d.artifacts[1].ordinal = 3),
    ];
    for (detail, change) in artifact_cases {
        let mut changed = descriptor.clone();
        change(&mut changed);
        assert_eq!(
            admission_detail(changed.check_artifacts(&limits()).unwrap_err()),
            detail
        );
    }
    let mut none = descriptor.clone();
    none.artifacts.clear();
    assert_eq!(
        admission_detail(none.check_artifacts(&limits()).unwrap_err()),
        "artifact count"
    );
}

fn artifact_languages_error(languages: &[&str]) -> Option<String> {
    let mut descriptor = Descriptor::parse(&descriptor_bytes(&descriptor_json())).unwrap();
    descriptor.artifacts[1].languages = languages.iter().map(|l| (*l).into()).collect();
    descriptor
        .check_artifacts(&limits())
        .err()
        .map(admission_detail)
}

#[test]
fn artifact_languages_accept_an_ordered_subset_of_the_pin() {
    assert_eq!(artifact_languages_error(&["javascript"]), None);
    assert_eq!(artifact_languages_error(&["java", "javascript"]), None);
}

#[test]
fn artifact_languages_reject_an_empty_list() {
    assert_eq!(
        artifact_languages_error(&[]).as_deref(),
        Some("artifact language")
    );
}

#[test]
fn artifact_languages_reject_a_duplicate() {
    assert_eq!(
        artifact_languages_error(&["javascript", "javascript"]).as_deref(),
        Some("artifact language")
    );
}

#[test]
fn artifact_languages_reject_contract_disorder() {
    assert_eq!(
        artifact_languages_error(&["javascript", "java"]).as_deref(),
        Some("artifact language")
    );
}

#[test]
fn artifact_languages_reject_a_language_outside_the_pin() {
    assert_eq!(
        artifact_languages_error(&["javascript", "typescript"]).as_deref(),
        Some("artifact language")
    );
}

#[test]
fn artifact_entry_serializes_languages_json() {
    let entry = ArtifactEntry {
        languages: vec!["javascript".into(), "typescript".into()],
        ..artifact(0, "javascript")
    };
    assert_eq!(entry.languages_json(), r#"["javascript","typescript"]"#);
}

fn page_entry(bytes: &[u8]) -> PageEntry {
    PageEntry {
        kind: PageKind::Source,
        ordinal: 0,
        relative_path: "p.json".into(),
        byte_length: bytes.len() as u64,
        sha256: scip_raw::sha(bytes),
        row_count: 1,
    }
}

#[test]
fn page_grammar_rejects_unknown_keys_and_row_shapes() {
    let valid = json!({
        "formatVersion": 1, "kind": "source", "ordinal": 0,
        "rows": [{"byteLength": 12, "contentHash": hex('a'), "language": "java", "relativePath": "java/A.java"}],
    });
    let bytes = serde_json::to_vec(&valid).unwrap();
    let page: Page<SourceRow> = parse_page(&bytes).unwrap();
    let entry = page_entry(&bytes);
    check_page_bytes(&entry, &bytes).unwrap();
    page.check_entry(&entry).unwrap();
    page.rows[0].check(&["java".into()]).unwrap();
    assert!(page.rows[0].check(&["rust".into()]).is_err());

    let mut unknown = valid.clone();
    unknown["extra"] = json!(true);
    assert!(parse_page::<SourceRow>(&serde_json::to_vec(&unknown).unwrap()).is_err());
    let mut row_key = valid.clone();
    row_key["rows"][0]["extra"] = json!(true);
    assert!(parse_page::<SourceRow>(&serde_json::to_vec(&row_key).unwrap()).is_err());
    let mut missing = valid.clone();
    missing["rows"][0]
        .as_object_mut()
        .unwrap()
        .remove("byteLength");
    assert!(parse_page::<SourceRow>(&serde_json::to_vec(&missing).unwrap()).is_err());
    let mut kind = valid.clone();
    kind["kind"] = json!("symbols");
    assert!(parse_page::<SourceRow>(&serde_json::to_vec(&kind).unwrap()).is_err());

    let mut reordered = page.clone();
    reordered.ordinal = 1;
    assert_eq!(
        admission_detail(reordered.check_entry(&entry).unwrap_err()),
        "reordered page"
    );
    let mut counted = entry.clone();
    counted.row_count = 2;
    assert_eq!(
        admission_detail(page.check_entry(&counted).unwrap_err()),
        "page rows"
    );
    let mut short = entry.clone();
    short.byte_length += 1;
    assert_eq!(
        admission_detail(check_page_bytes(&short, &bytes).unwrap_err()),
        "page length"
    );
    let mut digest = entry.clone();
    digest.sha256 = hex('0');
    assert_eq!(
        admission_detail(check_page_bytes(&digest, &bytes).unwrap_err()),
        "page digest"
    );
}

#[test]
fn rows_must_strictly_increase_across_pages() {
    let mut source = RowOrder::source();
    source.push("java", "a").unwrap();
    source.push("java", "b").unwrap();
    source.push("rust", "a").unwrap();
    assert_eq!(
        admission_detail(source.push("rust", "a").unwrap_err()),
        "duplicate source path"
    );
    assert_eq!(
        admission_detail(source.push("java", "z").unwrap_err()),
        "unsorted source rows"
    );
    assert!(RowOrder::coverage().push("cobol", "a").is_err());
    let mut coverage = RowOrder::coverage();
    coverage.push("python", "a").unwrap();
    assert_eq!(
        admission_detail(coverage.push("python", "a").unwrap_err()),
        "duplicate coverage row"
    );
}

#[test]
fn typescript_rows_follow_javascript() {
    let mut source = RowOrder::source();
    source.push("javascript", "b.js").unwrap();
    source.push("typescript", "a.ts").unwrap();
    let mut reversed = RowOrder::source();
    reversed.push("typescript", "a.ts").unwrap();
    assert_eq!(
        admission_detail(reversed.push("javascript", "b.js").unwrap_err()),
        "unsorted source rows"
    );
}

#[test]
fn coverage_row_requires_exactly_one_disposition() {
    let row = |artifact: Value, exclusion: Value, inherited: bool| {
        serde_json::from_value::<CoverageRow>(json!({
            "artifact": artifact, "exclusion": exclusion, "inherited": inherited,
            "language": "java", "relativePath": "a",
        }))
        .unwrap()
    };
    assert_eq!(
        row(json!(1), Value::Null, false).disposition().unwrap(),
        Disposition::Covered { artifact: 1 }
    );
    assert_eq!(
        row(Value::Null, json!("unsupported"), false)
            .disposition()
            .unwrap(),
        Disposition::Excluded(ExclusionReason::Unsupported)
    );
    assert_eq!(
        row(Value::Null, Value::Null, true).disposition().unwrap(),
        Disposition::Inherited
    );
    for (artifact, exclusion, inherited) in [
        (json!(0), json!("failed"), false),
        (Value::Null, Value::Null, false),
        (json!(0), Value::Null, true),
        (Value::Null, json!("failed"), true),
    ] {
        assert_eq!(
            admission_detail(
                row(artifact, exclusion, inherited)
                    .disposition()
                    .unwrap_err()
            ),
            "coverage disposition"
        );
    }
    assert!(
        serde_json::from_value::<CoverageRow>(
            json!({"artifact": 0, "inherited": false, "language": "java", "relativePath": "a"})
        )
        .is_err(),
        "a null disposition key may not be omitted"
    );
    assert!(
        serde_json::from_value::<CoverageRow>(
            json!({"artifact": 0, "exclusion": null, "language": "java", "relativePath": "a"})
        )
        .is_err(),
        "the inherited key is required (#1416)"
    );
    assert!(
        serde_json::from_value::<CoverageRow>(
            json!({"artifact": null, "exclusion": "skipped", "inherited": false, "language": "java", "relativePath": "a"})
        )
        .is_err()
    );
}

fn artifact(ordinal: u32, language: &str) -> ArtifactEntry {
    ArtifactEntry {
        ordinal,
        relative_path: format!("a/{ordinal}.scip"),
        byte_length: 1,
        sha256: hex('f'),
        languages: vec![language.into()],
    }
}

#[test]
fn basis_artifact_rule_assigns_covered_and_excluded_documents() {
    let artifacts = [
        artifact(0, "java"),
        artifact(1, "javascript"),
        artifact(2, "javascript"),
    ];
    assert_eq!(basis_artifact_ordinal(&artifacts, "javascript", Some(2)), 2);
    assert_eq!(basis_artifact_ordinal(&artifacts, "java", Some(0)), 0);
    assert_eq!(basis_artifact_ordinal(&artifacts, "javascript", None), 1);
    assert_eq!(basis_artifact_ordinal(&artifacts, "rust", None), 0);
    let mixed = [
        artifact(0, "java"),
        ArtifactEntry {
            languages: vec!["javascript".into(), "typescript".into()],
            ..artifact(1, "javascript")
        },
    ];
    assert_eq!(basis_artifact_ordinal(&mixed, "typescript", None), 1);
}

const RUN_ID: &str = "0123456789abcdef0123456789abcdef";

fn generation_json(origin: &str) -> Value {
    json!({
        "origin": origin,
        "generationId": RUN_ID,
        "trustProfile": if origin == "ownerPickup" { Value::Null } else { json!("restricted") },
        "runtime": [],
        "observed": ["source", "config", "dependencyManifests"],
        "asserted": ["producerVersion", "producerExecutable", "runtime", "externalInputs"],
    })
}

fn with_generation(generation: Value) -> Value {
    let mut value = descriptor_json();
    value["generation"] = generation;
    value
}

/// Owner ruling 2026-10-30 (#21): `generation` is required and nullable, like every other
/// descriptor key; an absent key is a closed-descriptor failure.
#[test]
fn generation_is_required_and_nullable() {
    let mut value = descriptor_json();
    let parsed = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
    assert_eq!(parsed.generation, None);
    let written: Value = serde_json::to_value(&parsed).unwrap();
    assert_eq!(written["generation"], Value::Null);
    value.as_object_mut().unwrap().remove("generation");
    let error = Descriptor::parse(&descriptor_bytes(&value)).unwrap_err();
    assert_eq!(admission_detail(error), "closed descriptor");
}

/// #1416: `delta` is required and nullable; a delta names a well-formed base and is a run's,
/// and only a delta has inherited rows.
#[test]
fn delta_is_required_nullable_and_closed() {
    let mut value = descriptor_json();
    let parsed = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
    assert_eq!(parsed.delta, None);
    parsed.check_delta().unwrap();
    value.as_object_mut().unwrap().remove("delta");
    assert_eq!(
        admission_detail(Descriptor::parse(&descriptor_bytes(&value)).unwrap_err()),
        "closed descriptor"
    );
    let base = json!({"baseDescriptorSha256": hex('e'), "baseSourceRevision": "base-revision"});
    let mut delta = with_generation(generation_json("trellisRun"));
    delta["delta"] = base.clone();
    let parsed = Descriptor::parse(&descriptor_bytes(&delta)).unwrap();
    parsed.check_delta().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&serde_json::to_vec(&parsed).unwrap()).unwrap(),
        delta
    );
    let mut extra = delta.clone();
    extra["delta"]["open"] = json!(true);
    assert!(Descriptor::parse(&descriptor_bytes(&extra)).is_err());
    let rejected = |value: Value| {
        admission_detail(
            Descriptor::parse(&descriptor_bytes(&value))
                .unwrap()
                .check_delta()
                .unwrap_err(),
        )
    };
    for origin in [Value::Null, generation_json("ownerPickup")] {
        let mut other = with_generation(origin);
        other["delta"] = base.clone();
        assert_eq!(rejected(other), "delta base");
    }
    let mut digest = delta.clone();
    digest["delta"]["baseDescriptorSha256"] = json!("E".repeat(64));
    assert_eq!(rejected(digest), "delta base");
    let mut inherited = descriptor_json();
    inherited["totals"]["inheritedDocuments"] = json!(1);
    inherited["totals"]["coveredDocuments"] = json!(2);
    assert_eq!(rejected(inherited), "delta base");
}

#[test]
fn generation_grammar_is_closed() {
    let valid = with_generation(generation_json("trellisRun"));
    let parsed = Descriptor::parse(&descriptor_bytes(&valid)).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&serde_json::to_vec(&parsed).unwrap()).unwrap(),
        valid
    );
    for key in [
        "origin",
        "generationId",
        "trustProfile",
        "runtime",
        "observed",
        "asserted",
    ] {
        let mut changed = valid.clone();
        changed["generation"].as_object_mut().unwrap().remove(key);
        assert!(
            Descriptor::parse(&descriptor_bytes(&changed)).is_err(),
            "missing {key} was accepted"
        );
    }
    let mut extra = valid.clone();
    extra["generation"]["extra"] = json!(1);
    assert!(Descriptor::parse(&descriptor_bytes(&extra)).is_err());
    for (pointer, bad) in [
        ("/generation/origin", json!("external")),
        ("/generation/trustProfile", json!("ambient")),
        ("/generation/observed", json!(["source", "network"])),
        ("/generation/runtime", json!([{"name": "node"}])),
        (
            "/generation/runtime",
            json!([{"name": "node", "sha256": hex('a'), "extra": 1}]),
        ),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(pointer).unwrap() = bad;
        assert!(
            Descriptor::parse(&descriptor_bytes(&changed)).is_err(),
            "{pointer} accepted a value outside the grammar"
        );
    }
}

#[test]
fn origin_rule_binds_job_to_generation() {
    use super::descriptor::ImportOrigin;
    let external = Descriptor::parse(&descriptor_bytes(&descriptor_json())).unwrap();
    let run = Descriptor::parse(&descriptor_bytes(&with_generation(generation_json(
        "trellisRun",
    ))))
    .unwrap();
    let pickup = Descriptor::parse(&descriptor_bytes(&with_generation(generation_json(
        "ownerPickup",
    ))))
    .unwrap();
    assert!(external.check_origin(ImportOrigin::External, None).is_ok());
    assert!(
        run.check_origin(ImportOrigin::TrellisRun, Some(RUN_ID))
            .is_ok()
    );
    assert!(
        pickup
            .check_origin(ImportOrigin::OwnerPickup, Some(RUN_ID))
            .is_ok()
    );
    let refused = [
        run.check_origin(ImportOrigin::External, None),
        external.check_origin(ImportOrigin::TrellisRun, Some(RUN_ID)),
        run.check_origin(ImportOrigin::OwnerPickup, Some(RUN_ID)),
        run.check_origin(ImportOrigin::TrellisRun, Some(&"f".repeat(32))),
        run.check_origin(ImportOrigin::TrellisRun, None),
        external.check_origin(ImportOrigin::External, Some(RUN_ID)),
    ];
    for result in refused {
        assert_eq!(admission_detail(result.unwrap_err()), "generation origin");
    }
}

/// #1979: `singleProject` is optional on a run, never anything but `true`, and refused on a
/// pickup, which doesn't know.
#[test]
fn a_run_may_say_that_it_is_of_one_project() {
    let with_value = |origin: &str, single: Value| {
        let mut generation = generation_json(origin);
        generation["singleProject"] = single;
        with_generation(generation)
    };
    for origin in ["trellisRun", "ownerPickup"] {
        for single in [json!(false), Value::Null, json!(1)] {
            let value = with_value(origin, single);
            let refused = Descriptor::parse(&descriptor_bytes(&value)).unwrap_err();
            assert_eq!(admission_detail(refused), "closed descriptor", "{value}");
        }
    }
    let with = |origin: &str| with_value(origin, json!(true));
    let value = with("trellisRun");
    let run = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
    assert_eq!(serde_json::to_value(&run).unwrap(), value);
    assert!(run.single_project());
    run.context_profile().unwrap();
    let plain = with_generation(generation_json("trellisRun"));
    let plain = Descriptor::parse(&descriptor_bytes(&plain)).unwrap();
    assert!(!plain.single_project());
    let pickup = Descriptor::parse(&descriptor_bytes(&with("ownerPickup"))).unwrap();
    assert_eq!(
        admission_detail(pickup.context_profile().unwrap_err()),
        "generation single project"
    );
}

/// #1840: `residentFallback` is optional on a run, one of a closed list, never `null`, and
/// refused on a pickup.
#[test]
fn a_resident_fallback_is_a_named_cause_on_a_run() {
    use crate::batch_descriptor::ResidentFallback;
    let with = |origin: &str, value: Value| {
        let mut generation = generation_json(origin);
        generation["residentFallback"] = value;
        with_generation(generation)
    };
    for (name, cause, words) in [
        (
            "memoryLimit",
            ResidentFallback::MemoryLimit,
            "stopped (memory limit)",
        ),
        (
            "startFailed",
            ResidentFallback::StartFailed,
            "did not start",
        ),
        (
            "useFailed",
            ResidentFallback::UseFailed,
            "failed during the run",
        ),
        (
            "backoff",
            ResidentFallback::Backoff,
            "was waiting to restart after a failure",
        ),
        (
            "gated",
            ResidentFallback::Gated,
            "was held back (battery or load)",
        ),
        (
            "noDriver",
            ResidentFallback::NoDriver,
            "has no usable driver",
        ),
        (
            "unavailable",
            ResidentFallback::Unavailable,
            "was not available",
        ),
    ] {
        let value = with("trellisRun", json!(name));
        let parsed = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        assert_eq!(parsed.generation.unwrap().resident_fallback, Some(cause));
        assert_eq!(
            cause.reason(),
            format!(
                "calls and references written by macros may be missing: rust-analyzer's resident server {words}"
            )
        );
    }
    for bad in [Value::Null, json!("other"), json!(true)] {
        for origin in ["trellisRun", "ownerPickup"] {
            let value = with(origin, bad.clone());
            assert!(
                Descriptor::parse(&descriptor_bytes(&value)).is_err(),
                "{origin} {bad}"
            );
        }
    }
    let pickup = with("ownerPickup", json!("memoryLimit"));
    assert_eq!(
        admission_detail(
            Descriptor::parse(&descriptor_bytes(&pickup))
                .unwrap()
                .context_profile()
                .unwrap_err()
        ),
        "generation resident fallback"
    );
}

#[test]
fn context_profile_uses_only_supported_real_run_authority() {
    use super::descriptor::ImportOrigin;
    use crate::producer::{ProducerName, TrustProfile, profiles};
    let run = |name: &str, trust: &str| {
        let pin = pinned_producer_by_id(name).unwrap();
        let mut value = with_generation(generation_json("trellisRun"));
        value["trustOrigin"] = json!(pin.trust_origin);
        value["profileId"] = json!(pin.profile_id);
        value["producer"] = json!({
            "name":pin.name,"version":pin.version,"identityKind":pin.identity_kind.as_str(),
            "executableHash":pin.executable_hash,"positionEncoding":pin.position_encoding,"languages":pin.languages,
        });
        value["generation"]["trustProfile"] = json!(trust);
        Descriptor::parse(&descriptor_bytes(&value)).unwrap()
    };
    for (name, producer) in [
        ("scip-java", ProducerName::ScipJava),
        ("scip-typescript", ProducerName::ScipTypescript),
        ("pyrefly", ProducerName::Pyrefly),
        ("rust-analyzer", ProducerName::RustAnalyzer),
    ] {
        let descriptor = run(name, "trusted");
        assert_eq!(
            descriptor.context_profile().unwrap(),
            Some(profiles::Row {
                target: profiles::Target::Real(producer),
                trust: TrustProfile::Trusted,
            })
        );
        assert!(
            descriptor
                .check_origin(ImportOrigin::TrellisRun, Some(RUN_ID))
                .is_ok()
        );
    }
    let restricted = run("pyrefly", "restricted");
    assert_eq!(
        restricted.context_profile().unwrap().unwrap().trust,
        TrustProfile::Restricted
    );
    let unsupported = run("rust-analyzer", "restricted");
    assert!(matches!(
        unsupported.check_origin(ImportOrigin::TrellisRun, Some(RUN_ID)),
        Err(ScipCaptureError::InvalidAdmission(_))
    ));
    let mut invalid_pin = restricted;
    invalid_pin.producer.executable_hash = hex('0');
    assert!(matches!(
        invalid_pin.context_profile(),
        Err(ScipCaptureError::InvalidAdmission(_))
    ));
}

#[test]
fn context_profile_keeps_supplied_pickup_and_stub_full_captured() {
    use super::descriptor::ImportOrigin;
    let external = Descriptor::parse(&descriptor_bytes(&descriptor_json())).unwrap();
    assert_eq!(external.context_profile().unwrap(), None);
    let pickup = Descriptor::parse(&descriptor_bytes(&with_generation(generation_json(
        "ownerPickup",
    ))))
    .unwrap();
    assert_eq!(pickup.context_profile().unwrap(), None);
    assert!(
        pickup
            .check_origin(ImportOrigin::OwnerPickup, Some(RUN_ID))
            .is_ok()
    );
    let mut invalid_pickup = pickup;
    invalid_pickup.generation.as_mut().unwrap().trust_profile =
        Some(super::descriptor::GenerationTrust::Restricted);
    assert!(matches!(
        invalid_pickup.check_origin(ImportOrigin::OwnerPickup, Some(RUN_ID)),
        Err(ScipCaptureError::InvalidAdmission(_))
    ));
    let mut stub = Descriptor::parse(&descriptor_bytes(&with_generation(generation_json(
        "trellisRun",
    ))))
    .unwrap();
    assert_eq!(stub.context_profile().unwrap(), None);
    stub.generation.as_mut().unwrap().trust_profile = None;
    assert!(matches!(
        stub.check_origin(ImportOrigin::TrellisRun, Some(RUN_ID)),
        Err(ScipCaptureError::InvalidAdmission(_))
    ));
}

#[test]
fn reuse_accepts_every_admitted_project_root() {
    use super::{StageInput, descriptor::GenerationOrigin};
    let workspace = std::path::Path::new("/work/my repo");
    let workspace_uri = "file:///work/my%20repo";
    let root_key = "ab".repeat(32);
    let run_dir = std::path::PathBuf::from(format!("/cache/producers/{root_key}/runs/{RUN_ID}"));
    let pickup_dir =
        std::path::PathBuf::from(format!("/cache/producers/{root_key}/pickups/{RUN_ID}"));
    // A run binds to its worktree, or to the workspace when it ran in the checkout (#1528).
    let cases = [
        (GenerationOrigin::OwnerPickup, pickup_dir, "ownerPickup", 2),
        (GenerationOrigin::TrellisRun, run_dir, "trellisRun", 4),
    ];
    for (origin, dir, name, spellings) in cases {
        let input = StageInput::generated(workspace, origin, RUN_ID, &dir).unwrap();
        assert_eq!(input.project_roots.len(), spellings);
        for admitted in &input.project_roots {
            let mut value = with_generation(generation_json(name));
            value["metadata"]["projectRoot"] = json!(admitted);
            let descriptor = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
            let allowed = descriptor.reuse_project_roots(workspace_uri, &root_key);
            assert!(
                allowed.contains(admitted),
                "{name}: reuse refuses admitted spelling {admitted}"
            );
        }
    }
    let external = StageInput::external(workspace).unwrap();
    assert_eq!(external.project_roots, [workspace_uri]);
    let mut plain = descriptor_json();
    plain["metadata"]["projectRoot"] = json!(workspace_uri);
    let plain = Descriptor::parse(&descriptor_bytes(&plain)).unwrap();
    assert_eq!(
        plain.reuse_project_roots(workspace_uri, &root_key),
        [workspace_uri]
    );
}

/// A run's root is its own worktree or (#1528) the workspace itself; nothing else.
#[test]
fn reuse_refuses_run_roots_outside_the_run_directory() {
    let root_key = "ab".repeat(32);
    for forbidden in [
        "file:///elsewhere".to_owned(),
        "file:///work/sub".to_owned(),
        format!("file:///cache/producers/{root_key}/runs/{RUN_ID}"),
        format!(
            "file:///cache/producers/{root_key}/runs/{}/worktree",
            "f".repeat(32)
        ),
        format!(
            "file:///cache/producers/{}/runs/{RUN_ID}/worktree",
            "cd".repeat(32)
        ),
        format!("file:///cache/producers/{root_key}/runs/{RUN_ID}/worktree//"),
        format!("relative/producers/{root_key}/runs/{RUN_ID}/worktree"),
    ] {
        let mut value = with_generation(generation_json("trellisRun"));
        value["metadata"]["projectRoot"] = json!(forbidden);
        let descriptor = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
        assert_eq!(
            descriptor.reuse_project_roots("file:///work", &root_key),
            ["file:///work", "file:///work/"],
            "{forbidden} was accepted for reuse"
        );
    }
}

/// #1126: only a Trellis run on a hash-verified executable may record a version that is not
/// the pin's text, and its executable hash is still checked exactly.
#[test]
fn only_a_hash_verified_run_records_the_version_its_executable_reported() {
    const REPORTED: &str = "1.98.1 (48a229c 2026-09-01)";
    let declare = |name: &str, generation: Value, version: &str| {
        let pin = pinned_producer_by_id(name).unwrap();
        let mut value = with_generation(generation);
        value["trustOrigin"] = json!(pin.trust_origin);
        value["profileId"] = json!(pin.profile_id);
        value["producer"] = json!({
            "name":pin.name,"version":version,"identityKind":pin.identity_kind.as_str(),
            "executableHash":pin.executable_hash,"positionEncoding":pin.position_encoding,"languages":pin.languages,
        });
        Descriptor::parse(&descriptor_bytes(&value)).unwrap()
    };
    let verified_run = || {
        let mut generation = generation_json("trellisRun");
        generation["trustProfile"] = json!("trusted");
        generation["observed"] = json!([
            "source",
            "config",
            "dependencyManifests",
            "producerVersion",
            "producerExecutable"
        ]);
        generation["asserted"] = json!(["runtime", "externalInputs"]);
        generation
    };
    let pin = pinned_producer_by_id("rust-analyzer").unwrap();
    assert_ne!(pin.version, REPORTED);

    let run = declare("rust-analyzer", verified_run(), REPORTED);
    let checked = run.check_producer().unwrap();
    assert_eq!(checked.version, REPORTED);
    assert_eq!(
        PinnedProducer {
            version: pin.version.clone(),
            ..checked
        },
        pin,
        "every other field is the pin's"
    );
    // The pin's own text is what the reference host's binary reports.
    assert_eq!(
        declare("rust-analyzer", verified_run(), &pin.version)
            .check_producer()
            .unwrap(),
        pin
    );

    let refused = |descriptor: Descriptor| {
        assert_eq!(
            admission_detail(descriptor.check_producer().unwrap_err()),
            "producer profile pin"
        );
    };
    // The hash is the gate: a run that names other bytes is refused whatever it reports.
    let mut other_bytes = run.clone();
    other_bytes.producer.executable_hash = hex('0');
    refused(other_bytes);
    refused(declare("rust-analyzer", verified_run(), ""));
    // A batch Trellis did not run, and a run verified another way, record the pin's text.
    refused(declare("rust-analyzer", Value::Null, REPORTED));
    refused(declare(
        "rust-analyzer",
        generation_json("ownerPickup"),
        REPORTED,
    ));
    refused(declare(
        "rust-analyzer",
        generation_json("trellisRun"),
        REPORTED,
    ));
    let mut pickup_claiming_a_hash = verified_run();
    pickup_claiming_a_hash["origin"] = json!("ownerPickup");
    refused(declare("rust-analyzer", pickup_claiming_a_hash, REPORTED));
    // The synthetic stand-in has no executable to verify.
    refused(declare("trellis-synthetic-scip", verified_run(), "2"));
}

/// The descriptor's optional `extensions` (#1690 B1): absent, a descriptor parses, admits and
/// serializes byte for byte as before; present, each entry pairs one artifact of a batch a
/// Trellis run wrote with a sidecar of the one known kind and version.
#[test]
fn extensions_are_optional_and_closed() {
    let bytes = descriptor_bytes(&descriptor_json());
    let plain = Descriptor::parse(&bytes).unwrap();
    assert_eq!(plain.extensions, None);
    plain.check_extensions(&limits()).unwrap();
    assert_eq!(
        serde_json::to_value(&plain).unwrap().get("extensions"),
        None
    );

    let mut value = descriptor_json();
    value["generation"] = json!({
        "origin": "trellisRun", "generationId": "0".repeat(32), "trustProfile": "restricted",
        "runtime": [], "observed": [], "asserted": ["source", "config", "dependencyManifests",
            "producerVersion", "producerExecutable", "runtime", "externalInputs"],
    });
    value["extensions"] = json!([{"artifactOrdinal": 1, "kind": "rustAnalyzerExpansions",
        "version": 1, "relativePath": "a/1.rax.json", "byteLength": 5, "sha256": hex('6')}]);
    let descriptor = Descriptor::parse(&descriptor_bytes(&value)).unwrap();
    descriptor.check_extensions(&limits()).unwrap();
    assert_eq!(descriptor.extension(1).unwrap().byte_length, 5);
    assert!(descriptor.extension(0).is_none());

    let mut unknown = value.clone();
    unknown["extensions"][0]["extra"] = json!(1);
    assert!(Descriptor::parse(&descriptor_bytes(&unknown)).is_err());

    let cases: [(&str, Change); 7] = [
        ("extensions", |d| d.extensions = Some(Vec::new())),
        ("extensions", |d| d.generation = None),
        ("extension artifact", |d| {
            d.extensions.as_mut().unwrap()[0].artifact_ordinal = 2
        }),
        ("extension artifact", |d| {
            let entry = d.extensions.as_ref().unwrap()[0].clone();
            d.extensions.as_mut().unwrap().push(entry);
        }),
        ("extension kind", |d| {
            d.extensions.as_mut().unwrap()[0].version = 2
        }),
        ("extension entry", |d| {
            d.extensions.as_mut().unwrap()[0].relative_path = "a/0.scip".into()
        }),
        ("extension entry", |d| {
            d.extensions.as_mut().unwrap()[0].sha256 = "x".into()
        }),
    ];
    for (detail, change) in cases {
        let mut changed = descriptor.clone();
        change(&mut changed);
        assert_eq!(
            admission_detail(changed.check_extensions(&limits()).unwrap_err()),
            detail
        );
    }
    let mut large = descriptor.clone();
    large.extensions.as_mut().unwrap()[0].byte_length = limits().extension_bytes + 1;
    assert!(matches!(
        large.check_extensions(&limits()),
        Err(ScipCaptureError::LimitExceeded(name)) if name == "extension bytes"
    ));
}
