//! The resident use's protocol checks and mode decision (#1417), one case per rule.
use super::*;
use crate::batch_descriptor::{Generation, GenerationOrigin};
use std::io::Cursor;

fn ready(sha: &str, version: &str) -> String {
    json!({
        "v": 1, "type": "ready", "driverSha256": sha, "scipTypescript": version,
        "typescript": "5.9.3", "node": "v24.11.1",
    })
    .to_string()
}

#[test]
fn the_ready_line_must_name_the_compiled_driver_and_the_pinned_version() {
    let line = ready(DRIVER_SHA256, "0.4.0");
    assert_eq!(check_ready(&line, "0.4.0").unwrap().typescript, "5.9.3");
    let error = |line: &str| check_ready(line, "0.4.0").unwrap_err().to_string();
    assert_eq!(
        error(&ready(&"0".repeat(64), "0.4.0")),
        "resident: driver hash mismatch"
    );
    assert_eq!(
        error(&ready(DRIVER_SHA256, "0.3.9")),
        "resident: scip-typescript version mismatch"
    );
    assert_eq!(error("{not json"), "resident: malformed ready line");
    let mut extra: Value = serde_json::from_str(&line).unwrap();
    extra["more"] = json!(1);
    assert_eq!(error(&extra.to_string()), "resident: malformed ready line");
    let mut kind: Value = serde_json::from_str(&line).unwrap();
    kind["type"] = json!("done");
    assert_eq!(error(&kind.to_string()), "resident: malformed ready line");
}

#[test]
fn a_protocol_line_is_bounded_and_complete() {
    let mut ok = Cursor::new(b"{\"a\":1}\nrest".to_vec());
    assert_eq!(read_line(&mut ok).unwrap(), "{\"a\":1}");
    let mut eof = Cursor::new(Vec::new());
    assert_eq!(
        read_line(&mut eof).unwrap_err().to_string(),
        "resident: end of output"
    );
    let mut cut = Cursor::new(b"{\"a\":".to_vec());
    assert_eq!(
        read_line(&mut cut).unwrap_err().to_string(),
        "resident: end of output"
    );
    let mut long = Cursor::new(vec![b'x'; MAX_LINE + 2]);
    assert_eq!(
        read_line(&mut long).unwrap_err().to_string(),
        "resident: line over 1 MiB"
    );
    let mut exact = vec![b'x'; MAX_LINE];
    exact.push(b'\n');
    assert_eq!(read_line(&mut Cursor::new(exact)).unwrap().len(), MAX_LINE);
    let mut binary = Cursor::new(vec![0xff, b'\n']);
    assert_eq!(
        read_line(&mut binary).unwrap_err().to_string(),
        "resident: line is not UTF-8"
    );
}

#[test]
fn replies_are_typed_and_bound_to_their_request() {
    let done = |value: Value| parse_reply(&value.to_string(), "u1");
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"done","mode":"full","typescript":"5.9.3","emitted":["a.ts"]})).unwrap(),
        Reply::Full { reason: None, typescript: "5.9.3".into() }
    );
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"done","mode":"full","reason":"global scope","typescript":"5.9.3","emitted":[]})).unwrap(),
        Reply::Full { reason: Some("global scope".into()), typescript: "5.9.3".into() }
    );
    let delta = done(json!({"v":1,"id":"u1","type":"done","mode":"delta","typescript":"5.9.3","reemitted":["a.ts","b.ts"],"emitted":["a.ts"]})).unwrap();
    let Reply::Delta {
        reemitted, emitted, ..
    } = delta
    else {
        panic!("{delta:?}")
    };
    assert_eq!(reemitted.len(), 2);
    assert_eq!(emitted.len(), 1);
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"stateMismatch","revision":"r0"})).unwrap(),
        Reply::StateMismatch
    );
    let error = |value: Value| done(value).unwrap_err().to_string();
    assert_eq!(
        error(
            json!({"v":1,"id":"u2","type":"done","mode":"full","typescript":"5.9.3","emitted":[]})
        ),
        "resident: reply to another request"
    );
    assert_eq!(
        error(json!({"v":1,"id":"u1","type":"error","code":"config","message":"m"})),
        "resident: driver error (config)"
    );
    // An emitted document the driver did not count as re-emitted, or nothing emitted.
    assert_eq!(
        error(
            json!({"v":1,"id":"u1","type":"done","mode":"delta","typescript":"t","reemitted":["a"],"emitted":["b"]})
        ),
        "resident: malformed reply"
    );
    assert_eq!(
        error(
            json!({"v":1,"id":"u1","type":"done","mode":"delta","typescript":"t","reemitted":["a"],"emitted":[]})
        ),
        "resident: malformed reply"
    );
    assert_eq!(
        error(json!({"v":2,"id":"u1","type":"stateMismatch"})),
        "resident: malformed reply"
    );
    assert_eq!(
        error(json!({"v":1,"id":"u1","type":"done","mode":"other"})),
        "resident: malformed reply"
    );
    assert_eq!(
        error(json!({"v":1,"id":"u1","type":"done","extra":1})),
        "resident: malformed reply"
    );
}

#[test]
fn a_delta_reply_stays_within_the_request_and_the_qualified_typescript() {
    let set = |paths: &[&str]| {
        paths
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<BTreeSet<_>>()
    };
    check_delta(&set(&["a.ts"]), &set(&["a.ts", "b.ts"]), "5.9.3", "5.9.3").unwrap();
    assert_eq!(
        check_delta(&set(&["c.ts"]), &set(&["a.ts"]), "5.9.3", "5.9.3")
            .unwrap_err()
            .to_string(),
        "resident: re-emitted document outside the request"
    );
    assert_eq!(
        check_delta(&set(&["a.ts"]), &set(&["a.ts"]), "5.8.0", "5.9.3")
            .unwrap_err()
            .to_string(),
        "resident: delta from another TypeScript"
    );
}

#[test]
fn requests_carry_the_delta_and_name_the_output_under_out() {
    let full = request("u1", "r1", "file:///run/worktree", &Op::Full);
    assert_eq!(full["op"], "full");
    assert_eq!(full["output"], "out/u1.scip");
    assert_eq!(full["projectRoot"], "file:///run/worktree");
    let delta = request(
        "u2",
        "r2",
        "file:///run/worktree",
        &Op::Delta {
            from: "r1".into(),
            base: DeltaBase {
                base_descriptor_sha256: "b".repeat(64),
                base_source_revision: "r0".into(),
            },
            typescript: "5.9.3".into(),
            changed: vec!["a.ts".into()],
            added: vec![],
            deleted: vec!["c.ts".into()],
        },
    );
    assert_eq!(delta["op"], "delta");
    assert_eq!(
        (delta["from"].as_str(), delta["base"].as_str()),
        (Some("r1"), Some("r0"))
    );
    assert_eq!(delta["changed"], json!(["a.ts"]));
    assert_eq!(delta["deleted"], json!(["c.ts"]));
}

#[test]
fn the_driver_entry_joins_the_runtime_in_name_order() {
    let node = GenerationRuntime {
        name: "node".into(),
        sha256: "a".repeat(64),
    };
    let runtime = with_driver(vec![node.clone(), runtime_entry()]);
    assert_eq!(runtime, vec![node, runtime_entry()]);
    assert_eq!(runtime_entry().sha256, DRIVER_SHA256);
    assert_eq!(
        DRIVER_SHA256,
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(DRIVER))
    );
}

// --- Mode ---

fn pin() -> PinnedProducer {
    crate::producer_pin::pinned_producer_by_id("scip-typescript").unwrap()
}

fn ours() -> Ours {
    Ours {
        pin: pin(),
        trust: TrustProfile::Restricted,
        runtime: with_driver(vec![GenerationRuntime {
            name: "node".into(),
            sha256: "a".repeat(64),
        }]),
        settings_sha256: "s".repeat(64),
        components: DescriptorComponents {
            toolchain_hash: "1".repeat(64),
            config_hash: "2".repeat(64),
            dependency_hash: "3".repeat(64),
        },
        source_set_id: "set".into(),
    }
}

/// A full base batch whose identity and components equal `ours`.
fn base(ours: &Ours) -> SelectedBase {
    let pin = &ours.pin;
    let descriptor = json!({
        "formatVersion": 1,
        "trustOrigin": pin.trust_origin,
        "profileId": pin.profile_id,
        "decoderVersion": "d",
        "producer": {
            "name": pin.name, "version": pin.version, "identityKind": "executable",
            "executableHash": pin.executable_hash, "positionEncoding": pin.position_encoding,
            "languages": pin.languages,
        },
        "sourceSet": {"id": ours.source_set_id, "rootId": "root", "languages": [], "dependencies": []},
        "sourceRevision": "r0",
        "sourceManifestHash": "m".repeat(64),
        "components": {
            "toolchainHash": ours.components.toolchain_hash,
            "configHash": ours.components.config_hash,
            "dependencyHash": ours.components.dependency_hash,
        },
        "metadata": {"projectRoot": "file:///r/worktree", "protocolVersion": 0, "textDocumentEncoding": 1},
        "completion": "complete",
        "totals": {"sourceDocuments": 0, "coveredDocuments": 0, "excludedDocuments": 0, "inheritedDocuments": 0, "pageBytes": 0, "artifactBytes": 0},
        "pages": [],
        "artifacts": [],
        "generation": null,
        "delta": null,
    });
    let mut descriptor: Descriptor = serde_json::from_value(descriptor)
        .unwrap_or_else(|error| panic!("descriptor fixture: {error}"));
    descriptor.generation = Some(Generation {
        origin: GenerationOrigin::TrellisRun,
        generation_id: "run".into(),
        trust_profile: Some(GenerationTrust::Restricted),
        runtime: ours.runtime.clone(),
        observed: Vec::new(),
        asserted: Vec::new(),
    });
    SelectedBase {
        descriptor_sha256: "b".repeat(64),
        descriptor,
        settings_sha256: Some(ours.settings_sha256.clone()),
    }
}

fn facts<'a>(ours: &'a Ours, base: Option<&'a SelectedBase>) -> ModeFacts<'a> {
    ModeFacts {
        qualified: Some("5.9.3"),
        full_requested: false,
        emitted: Some("r1"),
        inputs_changed: false,
        base,
        ours,
    }
}

#[test]
fn every_condition_holds_so_the_use_asks_for_a_delta_on_the_base() {
    let ours = ours();
    let base = base(&ours);
    assert_eq!(
        decide(&facts(&ours, Some(&base))),
        Mode::Delta {
            from: "r1".into(),
            base: DeltaBase {
                base_descriptor_sha256: "b".repeat(64),
                base_source_revision: "r0".into(),
            },
            typescript: "5.9.3".into(),
        }
    );
}

#[test]
fn each_failed_condition_makes_the_use_full() {
    let ours = ours();
    let good = base(&ours);
    let full = |facts: ModeFacts<'_>| match decide(&facts) {
        Mode::Full(reason) => reason,
        mode => panic!("expected full, got {mode:?}"),
    };
    assert_eq!(
        full(ModeFacts {
            qualified: None,
            ..facts(&ours, Some(&good))
        }),
        "not qualified"
    );
    assert_eq!(
        full(ModeFacts {
            full_requested: true,
            ..facts(&ours, Some(&good))
        }),
        "reconciliation"
    );
    assert_eq!(
        full(ModeFacts {
            emitted: None,
            ..facts(&ours, Some(&good))
        }),
        "first use"
    );
    assert_eq!(
        full(ModeFacts {
            inputs_changed: true,
            ..facts(&ours, Some(&good))
        }),
        "inputs changed"
    );
    assert_eq!(full(facts(&ours, None)), "no base");

    let with = |change: &dyn Fn(&mut SelectedBase)| {
        let mut base = base(&ours);
        change(&mut base);
        base
    };
    let identity = [
        with(&|b| {
            b.descriptor.delta = Some(DeltaBase {
                base_descriptor_sha256: "c".repeat(64),
                base_source_revision: "r".into(),
            })
        }),
        with(&|b| b.descriptor.producer.executable_hash = "e".repeat(64)),
        with(&|b| b.descriptor.producer.version = "0.3.0".into()),
        with(&|b| b.descriptor.profile_id = "other".into()),
        // A CLI batch: no driver entry in its runtime.
        with(&|b| {
            b.descriptor
                .generation
                .as_mut()
                .unwrap()
                .runtime
                .truncate(1)
        }),
        with(&|b| {
            b.descriptor.generation.as_mut().unwrap().trust_profile = Some(GenerationTrust::Trusted)
        }),
        with(&|b| b.descriptor.generation = None),
        with(&|b| b.settings_sha256 = Some("t".repeat(64))),
        with(&|b| b.settings_sha256 = None),
    ];
    for base in &identity {
        assert_eq!(full(facts(&ours, Some(base))), "base identity", "{base:?}");
    }
    let components = [
        with(&|b| b.descriptor.components.toolchain_hash = "9".repeat(64)),
        with(&|b| b.descriptor.components.config_hash = "9".repeat(64)),
        with(&|b| b.descriptor.components.dependency_hash = "9".repeat(64)),
        with(&|b| b.descriptor.source_set.id = "other".into()),
    ];
    for base in &components {
        assert_eq!(full(facts(&ours, Some(base))), "base components");
    }
}

#[test]
fn the_record_notes_how_the_use_went() {
    let full = Reply::Full {
        reason: None,
        typescript: "t".into(),
    };
    assert_eq!(
        note(&full, &Mode::Full("first use")),
        "resident: full (first use)"
    );
    let escalated = Reply::Full {
        reason: Some("global scope".into()),
        typescript: "t".into(),
    };
    let asked = Mode::Delta {
        from: "r".into(),
        base: DeltaBase {
            base_descriptor_sha256: "b".into(),
            base_source_revision: "c".into(),
        },
        typescript: "t".into(),
    };
    assert_eq!(
        note(&escalated, &asked),
        "resident: full (escalated: global scope)"
    );
    let delta = Reply::Delta {
        typescript: "t".into(),
        reemitted: BTreeSet::new(),
        emitted: BTreeSet::new(),
    };
    assert_eq!(note(&delta, &asked), "resident: delta");
}

#[test]
fn project_references_keep_scip_typescript_on_its_batch_command() {
    use crate::producer::settings::{Setting, Source};
    let row = profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Restricted,
    )
    .unwrap();
    let references = |value: Value| Setting {
        name: "typescript.projectReferences",
        value,
        source: Source::Default,
        from: Vec::new(),
        detail: String::new(),
    };
    assert!(serves(&row, &[references(json!([]))]));
    assert!(!serves(&row, &[references(json!(["a/tsconfig.json"]))]));
}
