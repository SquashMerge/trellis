//! The resident use's protocol checks and mode decision (#1417), one case per rule.
use super::*;
use crate::batch_descriptor::{Generation, GenerationOrigin};
use std::io::Cursor;

#[test]
fn package_candidates_are_unserved() {
    use super::super::settings::{Setting, Source};
    let row = profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Restricted,
    )
    .unwrap();
    let setting = |name, value| Setting {
        name,
        value,
        source: Source::Project,
        from: Vec::new(),
        detail: String::new(),
    };
    let mut settings = vec![
        setting("typescript.projectReferences", json!([])),
        setting(
            "typescript.packageProjects",
            json!({"candidates": ["packages/a"]}),
        ),
    ];
    assert_eq!(
        unserved(&row, &settings),
        Some("package_projects_require_batch")
    );
    settings[1].value = json!({"candidates": [], "skipTotals": {"config": 1}});
    assert_eq!(unserved(&row, &settings), None);
    settings.pop();
    assert_eq!(unserved(&row, &settings), None);
    settings[0].value = json!(["packages/a/tsconfig.build.json"]);
    assert_eq!(unserved(&row, &settings), Some(PROJECT_REFERENCES));
}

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
        Reply::Full { reason: None, engine: "5.9.3".into(), documents: None, expansions: None }
    );
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"done","mode":"full","reason":"global scope","typescript":"5.9.3","emitted":[]})).unwrap(),
        Reply::Full { reason: Some("global scope".into()), engine: "5.9.3".into(), documents: None, expansions: None }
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
        "resident: delta from another engine"
    );
}

#[test]
fn requests_carry_the_delta_and_name_the_output_under_out() {
    let changed = vec!["a.ts".to_owned()];
    let deleted = vec!["c.ts".to_owned()];
    let step = Step {
        changed: &changed,
        added: &[],
        deleted: &deleted,
        others: &[],
    };
    let full = request("u1", "r1", "file:///run/worktree", &Op::Full, step);
    assert_eq!(full["op"], "full");
    assert_eq!(full["output"], "out/u1.scip");
    assert_eq!(full["projectRoot"], "file:///run/worktree");
    // A full emission re-reads the step's documents as well.
    assert_eq!(full["changed"], json!(["a.ts"]));
    assert_eq!(full.get("typescript"), None);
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
            typescript: Some("5.9.3".into()),
        },
        step,
    );
    assert_eq!(delta["op"], "delta");
    assert_eq!(
        (delta["from"].as_str(), delta["base"].as_str()),
        (Some("r1"), Some("r0"))
    );
    assert_eq!(delta["changed"], json!(["a.ts"]));
    assert_eq!(delta["deleted"], json!(["c.ts"]));
    assert_eq!(delta["typescript"], "5.9.3");
    assert_eq!(
        cancel_request("u2"),
        json!({"v": 1, "op": "cancel", "id": "u2"})
    );
}

#[test]
fn the_driver_entry_joins_the_runtime_in_name_order() {
    let node = GenerationRuntime {
        name: "node".into(),
        sha256: "a".repeat(64),
    };
    let ts = Driver::TypeScript;
    let runtime = with_driver(vec![node.clone(), runtime_entry(&ts)], &ts);
    assert_eq!(runtime, vec![node.clone(), runtime_entry(&ts)]);
    assert_eq!(runtime_entry(&ts).sha256, DRIVER_SHA256);
    let ra = rust_driver();
    let runtime = with_driver(vec![node.clone()], &ra);
    assert_eq!(runtime[0], node);
    assert_eq!(runtime[1].name, "trellis-rust-analyzer-driver");
    assert_eq!(runtime[1].sha256, "d".repeat(64));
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
        runtime: with_driver(
            vec![GenerationRuntime {
                name: "node".into(),
                sha256: "a".repeat(64),
            }],
            &Driver::TypeScript,
        ),
        settings_sha256: "s".repeat(64),
        components: DescriptorComponents {
            toolchain_hash: "1".repeat(64),
            config_hash: "2".repeat(64),
            dependency_hash: "3".repeat(64),
        },
        source_set_id: "set".into(),
        expansions: false,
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
        resident_fallback: None,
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

fn typescript_row() -> Row {
    profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Restricted,
    )
    .unwrap()
}

/// #1558: where the pin's delta mode names the build's target, a use asks for a delta.
#[test]
fn a_qualified_target_runs_scip_typescript_deltas() {
    assert_eq!(driver(&typescript_row(), &pin()), Ok(Driver::TypeScript));
    let engine = delta_engine_on(&pin(), "aarch64-apple-darwin");
    assert_eq!(engine.as_deref(), Some("5.9.3"));
    let ours = ours();
    let base = base(&ours);
    let mode = decide(&ModeFacts {
        qualified: engine.as_deref(),
        ..facts(&ours, Some(&base))
    });
    assert!(matches!(mode, Mode::Delta { .. }), "{mode:?}");
}

/// #1575: elsewhere the resident driver still runs, in full only, and the run says so.
#[test]
fn an_unqualified_target_runs_scip_typescript_full_emissions() {
    assert_eq!(driver(&typescript_row(), &pin()), Ok(Driver::TypeScript));
    let engine = delta_engine_on(&pin(), "unrecorded-test-target");
    assert_eq!(engine, None);
    let ours = ours();
    let base = base(&ours);
    let asked = decide(&ModeFacts {
        qualified: engine.as_deref(),
        ..facts(&ours, Some(&base))
    });
    assert_eq!(asked, Mode::Full("not qualified"));
    let reply = Reply::Full {
        reason: None,
        engine: "5.9.3".into(),
        documents: None,
        expansions: None,
    };
    assert_eq!(note(&reply, &asked), "resident: full (not qualified)");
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
            engine: "5.9.3".into(),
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
        engine: "t".into(),
        documents: None,
        expansions: None,
    };
    assert_eq!(
        note(&full, &Mode::Full("first use")),
        "resident: full (first use)"
    );
    let escalated = Reply::Full {
        reason: Some("global scope".into()),
        engine: "t".into(),
        documents: None,
        expansions: None,
    };
    let asked = Mode::Delta {
        from: "r".into(),
        base: DeltaBase {
            base_descriptor_sha256: "b".into(),
            base_source_revision: "c".into(),
        },
        engine: "t".into(),
    };
    assert_eq!(
        note(&escalated, &asked),
        "resident: full (escalated: global scope)"
    );
    let delta = Reply::Delta {
        engine: "t".into(),
        reemitted: BTreeSet::new(),
        emitted: BTreeSet::new(),
        documents: None,
        expansions: None,
    };
    assert_eq!(note(&delta, &asked), "resident: delta");
    // #2001: the scheduler tells these from the notes of a fallback.
    assert!(served(&note(&delta, &asked)));
    assert!(served("resident: full (escalated: global scope)"));
    for fallback in [PROJECT_REFERENCES, JAVA_NOT_GRADLE, "resident: failed (x)"] {
        assert!(!served(fallback), "{fallback}");
    }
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
    assert_eq!(unserved(&row, &[references(json!([]))]), None);
    assert_eq!(
        unserved(&row, &[references(json!(["a/tsconfig.json"]))]),
        Some(PROJECT_REFERENCES)
    );
    // #1511: an Angular-style checkout is several programs, so its automatic runs use the
    // batch command, which follows the references and keeps each file's first document.
    assert_eq!(
        unserved(
            &row,
            &[references(json!([
                "tsconfig.app.json",
                "tsconfig.spec.json"
            ]))]
        ),
        Some(PROJECT_REFERENCES)
    );
}

// --- scip-java's driver (#1547) ---

fn setting(name: &'static str, value: Value) -> crate::producer::settings::Setting {
    crate::producer::settings::Setting {
        name,
        value,
        source: crate::producer::settings::Source::Default,
        from: Vec::new(),
        detail: String::new(),
    }
}

#[test]
fn only_a_trusted_gradle_build_has_a_resident_scip_java_server() {
    let java = |trust| profiles::row(Target::Real(ProducerName::ScipJava), trust).unwrap();
    let gradle = [setting("java.buildTool", json!("Gradle"))];
    assert_eq!(unserved(&java(TrustProfile::Trusted), &gradle), None);
    assert_eq!(
        unserved(
            &java(TrustProfile::Trusted),
            &[setting("java.buildTool", json!("Maven"))]
        ),
        Some(JAVA_NOT_GRADLE)
    );
    assert_eq!(
        unserved(&java(TrustProfile::Restricted), &gradle),
        Some(JAVA_RESTRICTED)
    );
}

/// #1558: scip-java's driver runs where the pin's delta mode names the build's target, and
/// elsewhere the run keeps its batch command, with the note a native driver's gives.
fn java_driver_for(target: &str) -> std::result::Result<Driver, &'static str> {
    let pin = crate::producer_pin::pinned_producer_by_id("scip-java").unwrap();
    let settings = [
        setting("java.buildTool", json!("Gradle")),
        setting(super::super::settings::JAVA_BUILD_LAUNCHER, json!("gradle")),
    ];
    java_driver_on(&pin, &settings, Path::new("/w"), target)
}

#[test]
fn the_java_driver_serves_a_target_its_pin_qualifies() {
    assert_eq!(
        java_driver_for("aarch64-apple-darwin"),
        Ok(Driver::Java {
            build: PathBuf::from("gradle"),
            exclude_tasks: Vec::new(),
        })
    );
}

#[test]
fn an_unqualified_target_keeps_the_java_batch_command() {
    assert_eq!(
        java_driver_for("unrecorded-test-target"),
        Err(crate::producer::detect::NOT_QUALIFIED)
    );
}

#[test]
fn the_java_driver_runs_the_approved_launcher_with_the_workspace_exclusions() {
    let pin = crate::producer_pin::pinned_producer_by_id("scip-java").unwrap();
    let workspace = Path::new("/w");
    let settings = |launcher: &str, tasks: Value| {
        [
            setting("java.buildTool", json!("Gradle")),
            setting(super::super::settings::JAVA_BUILD_LAUNCHER, json!(launcher)),
            setting(super::super::settings::JAVA_RESIDENT_EXCLUDE_TASKS, tasks),
        ]
    };
    let qualified = crate::producer_pin::java_delta_qualified(&pin);
    let driver = java_driver(
        &pin,
        &settings("gradlew", json!(["bootBuildInfo"])),
        workspace,
    );
    if !qualified {
        assert_eq!(driver, Err(crate::producer::detect::NOT_QUALIFIED));
        return;
    }
    assert_eq!(
        driver,
        Ok(Driver::Java {
            build: PathBuf::from("/w/gradlew"),
            exclude_tasks: vec!["bootBuildInfo".to_owned()],
        })
    );
    assert_eq!(
        java_driver(&pin, &settings("gradle", json!([])), workspace),
        Ok(Driver::Java {
            build: PathBuf::from("gradle"),
            exclude_tasks: Vec::new(),
        })
    );
    let driver = java_driver(&pin, &settings("gradlew", json!(["a", ":b:c"])), workspace).unwrap();
    assert_eq!(driver.runtime_name(), JAVA_DRIVER_RUNTIME);
    assert_eq!(driver.sha256(), crate::producer::java_driver::DRIVER_SHA256);
    assert!(driver.answers_cancel() && driver.is_java() && !driver.is_native());
    let argv = java_argv(
        Path::new("/l/scip-java"),
        Path::new("/w/gradlew"),
        "{serverDir}",
        &["a".to_owned(), ":b:c".to_owned()],
        8 << 30,
    )
    .unwrap();
    assert_eq!(argv[1], crate::producer::java_driver::SUBCOMMAND);
    assert_eq!(
        argv[2..],
        [
            "--driver-sha256",
            crate::producer::java_driver::DRIVER_SHA256,
            "--launcher",
            "/l/scip-java",
            "--build",
            "/w/gradlew",
            "--server",
            "{serverDir}",
            "--memory-bytes",
            "8589934592",
            "--exclude-task",
            "a",
            "--exclude-task",
            ":b:c",
        ]
    );
}

#[test]
fn the_java_ready_line_names_the_compiled_driver_and_the_pinned_scip_java() {
    let sha = crate::producer::java_driver::DRIVER_SHA256;
    let line = |sha: &str, version: &str| {
        json!({"v": 1, "type": "ready", "driverSha256": sha, "scipJava": version}).to_string()
    };
    assert!(check_java_ready(&line(sha, "0.0.0-SNAPSHOT"), "0.0.0-SNAPSHOT").is_ok());
    let error = |text: &str| {
        check_java_ready(text, "0.0.0-SNAPSHOT")
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error(&line(&"0".repeat(64), "0.0.0-SNAPSHOT")),
        "resident: driver hash mismatch"
    );
    assert_eq!(
        error(&line(sha, "0.14.2")),
        "resident: scip-java version mismatch"
    );
    let mut extra: Value = serde_json::from_str(&line(sha, "0.0.0-SNAPSHOT")).unwrap();
    extra["node"] = json!("v1");
    assert_eq!(error(&extra.to_string()), "resident: malformed ready line");
}

#[test]
fn a_java_build_failure_is_its_own_reply() {
    let reply = |reason: &str| {
        parse_reply(
            &json!({"v": 1, "id": "u", "type": "buildFailed", "reason": reason,
                    "tail": ["Compilation failed"]})
            .to_string(),
            "u",
        )
        .unwrap()
    };
    assert_eq!(
        reply("build failed"),
        Reply::BuildFailed {
            reason: "build_failed".to_owned(),
            tail: vec!["Compilation failed".to_owned()],
        }
    );
    assert_eq!(
        reply("build_tool_busy"),
        Reply::BuildFailed {
            reason: "build_tool_busy".to_owned(),
            tail: vec!["Compilation failed".to_owned()],
        }
    );
    let delta = parse_reply(
        &json!({"v": 1, "id": "u", "type": "done", "mode": "delta", "scipJava": "0.0.0-SNAPSHOT",
                "reemitted": ["A.java"], "emitted": ["A.java"]})
        .to_string(),
        "u",
    )
    .unwrap();
    let Reply::Delta { engine, .. } = delta else {
        panic!("{delta:?}")
    };
    assert_eq!(engine, "0.0.0-SNAPSHOT");
}

#[test]
fn java_deltas_drop_generated_sources_under_build_output_only() {
    let set =
        |items: &[&str]| -> BTreeSet<String> { items.iter().map(|i| (*i).to_owned()).collect() };
    let dirs = vec!["build".to_owned(), "target".to_owned(), "out".to_owned()];
    let requested = set(&["src/A.java", "lib/src/B.java"]);
    assert_eq!(
        requested_only(
            &set(&[
                "src/A.java",
                "build/generated/G.java",
                "lib/build/generated/H.java",
                "out/I.java",
            ]),
            &requested,
            &dirs
        )
        .unwrap(),
        set(&["src/A.java"])
    );
    assert_eq!(
        requested_only(&set(&["src/Unlisted.java"]), &requested, &dirs)
            .unwrap_err()
            .to_string(),
        "resident: re-emitted document outside the request"
    );
}

// --- rust-analyzer's driver (#1419) ---

fn rust_driver() -> Driver {
    Driver::Native {
        kind: NativeDriver::RustAnalyzer,
        path: PathBuf::from("/opt/trellis/trellis-rust-analyzer-driver"),
        sha256: "d".repeat(64),
    }
}

#[test]
fn rust_analyzers_ready_line_names_the_verified_driver_and_the_pinned_rust_analyzer() {
    let sha = "d".repeat(64);
    let pinned = "1.99.1 (58cf8f9c 2026-10-13)";
    let line = |sha: &str, version: &str| {
        json!({"v": 2, "type": "ready", "driverSha256": sha, "rustAnalyzer": version, "expansions": 1}).to_string()
    };
    check_native_ready(
        &line(&sha, pinned),
        NativeDriver::RustAnalyzer,
        &sha,
        pinned,
    )
    .unwrap();
    let error = |line: &str| {
        check_native_ready(line, NativeDriver::RustAnalyzer, &sha, pinned)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error(&line(&"0".repeat(64), pinned)),
        "resident: driver hash mismatch"
    );
    assert_eq!(
        error(&line(&sha, "1.98.1 (abc 2026-09-01)")),
        "resident: rust-analyzer version mismatch"
    );
    // Protocol 2 announces sidecar format 1 (#1690 A2): a protocol-1 driver, another format or
    // no format is refused, so a v1 driver never runs against this reader (D5).
    for value in [
        json!({"v": 1, "type": "ready", "driverSha256": sha, "rustAnalyzer": pinned}),
        json!({"v": 1, "type": "ready", "driverSha256": sha, "rustAnalyzer": pinned, "expansions": 1}),
        json!({"v": 2, "type": "ready", "driverSha256": sha, "rustAnalyzer": pinned}),
        json!({"v": 2, "type": "ready", "driverSha256": sha, "rustAnalyzer": pinned, "expansions": 2}),
    ] {
        assert_eq!(error(&value.to_string()), "resident: malformed ready line");
    }
    // scip-typescript's ready line is not rust-analyzer's.
    assert_eq!(
        error(&ready(&sha, "0.4.0")),
        "resident: malformed ready line"
    );
}

#[test]
fn rust_analyzers_protocol_2_names_and_echoes_its_sidecar() {
    let step = Step {
        changed: &[],
        added: &[],
        deleted: &[],
        others: &[],
    };
    let request = request_in(
        EXPANSIONS_PROTOCOL,
        "u1",
        "r1",
        "file:///w",
        &Op::Full,
        step,
    );
    assert_eq!(request["v"], 2);
    assert_eq!(request["expansions"], "out/u1.rax.json");
    assert!(
        request_in(1, "u1", "r1", "file:///w", &Op::Full, step)
            .get("expansions")
            .is_none()
    );
    assert_eq!(cancel_request_in(2, "u1")["v"], 2);
    assert_eq!(rust_driver().protocol(), 2);
    assert_eq!(pyrefly_driver().protocol(), 1);
    assert_eq!(Driver::TypeScript.protocol(), 1);
    let done = |value: Value| parse_reply_in(2, &value.to_string(), "u1");
    let echo = json!({"bytes": 12, "sha256": "b".repeat(64)});
    assert_eq!(
        done(json!({"v":2,"id":"u1","type":"done","mode":"full","rustAnalyzer":"1.99.1","emitted":[],"expansions":echo})).unwrap(),
        Reply::Full {
            reason: None,
            engine: "1.99.1".into(),
            documents: None,
            expansions: Some(Echo { bytes: 12, sha256: "b".repeat(64) }),
        }
    );
    let Reply::Delta { expansions, .. } = done(json!({"v":2,"id":"u1","type":"done","mode":"delta","rustAnalyzer":"1.99.1","reemitted":["a.rs"],"emitted":["a.rs"],"expansions":echo})).unwrap() else {
        panic!("a delta");
    };
    assert_eq!(expansions.unwrap().bytes, 12);
    // A done reply without its echo parses, so the run refuses the use as `extension_invalid`
    // (no echo) and falls back once.
    let Reply::Full { expansions, .. } = done(
        json!({"v":2,"id":"u1","type":"done","mode":"full","rustAnalyzer":"1.99.1","emitted":[]}),
    )
    .unwrap() else {
        panic!("a full emission");
    };
    assert_eq!(expansions, None);
    // A protocol-1 line, an echo on another reply, and an echo with another field are
    // malformed.
    for value in [
        json!({"v":1,"id":"u1","type":"done","mode":"full","rustAnalyzer":"1.99.1","emitted":[],"expansions":echo}),
        json!({"v":2,"id":"u1","type":"reload","reason":"x","expansions":echo}),
        json!({"v":2,"id":"u1","type":"done","mode":"full","rustAnalyzer":"1.99.1","emitted":[],"expansions":{"bytes":1,"sha256":"b","extra":1}}),
    ] {
        assert_eq!(
            done(value).unwrap_err().to_string(),
            "resident: malformed reply"
        );
    }
    assert_eq!(
        done(json!({"v":2,"id":"u1","type":"reload","reason":"build input"})).unwrap(),
        Reply::Reload {
            reason: "build input".into()
        }
    );
    // Protocol 1 never carries an echo.
    assert_eq!(
        parse_reply(&json!({"v":1,"id":"u1","type":"done","mode":"full","pyrefly":"1","emitted":[],"expansions":echo}).to_string(), "u1")
            .unwrap_err()
            .to_string(),
        "resident: malformed reply"
    );
}

#[test]
fn rust_analyzers_replies_carry_its_version_the_echoed_hashes_and_a_cancel() {
    let done = |value: Value| parse_reply(&value.to_string(), "u1");
    let documents = json!([{"path": "src/lib.rs", "sha256": "a".repeat(64)}]);
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"done","mode":"delta","rustAnalyzer":"1.99.1","reemitted":["src/lib.rs"],"emitted":["src/lib.rs"],"documents":documents})).unwrap(),
        Reply::Delta {
            engine: "1.99.1".into(),
            reemitted: BTreeSet::from(["src/lib.rs".to_owned()]),
            emitted: BTreeSet::from(["src/lib.rs".to_owned()]),
            documents: Some(vec![("src/lib.rs".into(), "a".repeat(64))]),
            expansions: None,
        }
    );
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"cancelled","revision":"r2"})).unwrap(),
        Reply::Cancelled {
            revision: Some("r2".into())
        }
    );
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"cancelled","revision":null})).unwrap(),
        Reply::Cancelled { revision: None }
    );
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"reload","reason":"build input build.rs"})).unwrap(),
        Reply::Reload {
            reason: "build input build.rs".into()
        }
    );
    // A reply without the field has no echo, which `check_documents` refuses.
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"done","mode":"full","rustAnalyzer":"1.99.1","emitted":[]})).unwrap(),
        Reply::Full { reason: None, engine: "1.99.1".into(), documents: None, expansions: None }
    );
    assert_eq!(
        done(json!({"v":1,"id":"u1","type":"done","mode":"full","rustAnalyzer":"1.99.1","emitted":[],"documents":[{"path":"a.rs"}]}))
            .unwrap_err()
            .to_string(),
        "resident: malformed reply"
    );
}

#[test]
fn every_echoed_text_must_be_the_captured_revisions_and_cover_the_artifact() {
    let manifest = ServerManifest {
        version: 1,
        revision: "r1".into(),
        emitted: None,
        documents: [
            ("src/lib.rs".to_owned(), ("rust".to_owned(), "a".repeat(64))),
            (
                "src/main.rs".to_owned(),
                ("rust".to_owned(), "b".repeat(64)),
            ),
        ]
        .into_iter()
        .collect(),
        inputs: Default::default(),
    };
    let emitted = |paths: &[&str]| -> BTreeSet<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    };
    let lib = vec![("src/lib.rs".to_owned(), "a".repeat(64))];
    check_documents(Some(&lib), &emitted(&["src/lib.rs"]), &manifest).unwrap();
    let error = |documents: Option<&[(String, String)]>, artifact: &[&str]| {
        check_documents(documents, &emitted(artifact), &manifest)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error(Some(&[("src/lib.rs".into(), "b".repeat(64))]), &[]),
        "resident: analysed text differs from the captured revision"
    );
    // A text Trellis did not write is not the captured revision's either.
    assert_eq!(
        error(Some(&[("src/other.rs".into(), "a".repeat(64))]), &[]),
        "resident: analysed text differs from the captured revision"
    );
    // No echo at all, or none for a document of the artifact.
    assert_eq!(error(None, &[]), "resident: no analysed-text echo");
    assert_eq!(
        error(Some(&lib), &["src/lib.rs", "src/main.rs"]),
        "resident: emitted document without an echo"
    );
}

#[test]
fn rust_analyzers_command_runs_the_copied_driver_under_the_pinned_toolchain() {
    use crate::producer::detect::{Declared, Environment, Resolution, Verification};
    let pin = crate::producer_pin::pinned_producer_by_id("rust-analyzer").unwrap();
    let row = profiles::row(
        Target::Real(ProducerName::RustAnalyzer),
        TrustProfile::Trusted,
    )
    .unwrap();
    let resolution = Resolution {
        launcher: PathBuf::from("/home/u/.cargo/bin/rustup"),
        verification: Verification {
            method: "testStub",
            observed: String::new(),
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    };
    let declared = Declared::new(&Environment {
        path: "/usr/bin".into(),
        home: "/home/u".into(),
        ..Environment::default()
    })
    .unwrap();
    let rules = profiles::rules(&row);
    let command = command(
        &row,
        &resolution,
        &declared,
        None,
        &pin,
        &rules,
        SERVER_PLACEHOLDER,
        8192,
        &rust_driver(),
    )
    .unwrap();
    assert_eq!(
        command.argv,
        [
            "/home/u/.cargo/bin/rustup",
            "run",
            crate::producer::detect::rustup_toolchain(&pin),
            "../driver/trellis-rust-analyzer-driver",
            "--driver-sha256",
            &"d".repeat(64),
        ]
    );
    assert_eq!(
        command.env.get("CARGO_TARGET_DIR").map(String::as_str),
        Some("{serverDir}/target")
    );
}

#[test]
fn a_copied_rust_driver_must_have_the_verified_hash() {
    let scratch = tempfile::tempdir().unwrap();
    let installed = scratch.path().join("installed");
    fs::write(&installed, b"driver bytes").unwrap();
    let sha256 = hex::encode(Sha256::digest(b"driver bytes"));
    let server = scratch.path().join("server");
    fs::create_dir(&server).unwrap();
    prepare_dirs(
        &server,
        &Driver::Native {
            kind: NativeDriver::RustAnalyzer,
            path: installed.clone(),
            sha256,
        },
    )
    .unwrap();
    assert_eq!(
        fs::read(
            server
                .join("driver")
                .join(NativeDriver::RustAnalyzer.file())
        )
        .unwrap(),
        b"driver bytes"
    );
    let other = scratch.path().join("other");
    fs::create_dir(&other).unwrap();
    let error = prepare_dirs(
        &other,
        &Driver::Native {
            kind: NativeDriver::RustAnalyzer,
            path: installed,
            sha256: "0".repeat(64),
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "resident: driver hash mismatch");
}

/// The resident ready check compares the driver's version, which the toolchain's own
/// rust-analyzer reports, with the host target's pinned text (#1498): on every pinned target, a
/// driver reporting that target's version is accepted and the other text is refused.
#[test]
fn rust_analyzers_ready_check_uses_the_host_targets_pinned_version() {
    let pin = crate::producer_pin::pinned_producer_by_id("rust-analyzer").unwrap();
    let host = crate::producer_pin::pinned_producer_by_id("rust-analyzer")
        .and_then(|pin| {
            pin.target_pin(&crate::scip_admission::host_target())
                .map(|target| target.version.clone())
        })
        .expect("the host target is pinned");
    assert_eq!(pin.version, host, "the pin is the host target's");
    let sha = "d".repeat(64);
    let line = |version: &str| {
        json!({"v": 2, "type": "ready", "driverSha256": sha, "rustAnalyzer": version, "expansions": 1}).to_string()
    };
    for target in &pin.target_pins {
        let accepted = check_native_ready(
            &line(&target.version),
            NativeDriver::RustAnalyzer,
            &sha,
            &target.version,
        );
        assert!(accepted.is_ok(), "{}", target.target);
    }
    let other = pin
        .target_pins
        .iter()
        .map(|target| target.version.clone())
        .find(|version| *version != pin.version);
    if let Some(other) = other {
        assert_eq!(
            check_native_ready(
                &line(&other),
                NativeDriver::RustAnalyzer,
                &sha,
                &pin.version
            )
            .unwrap_err()
            .to_string(),
            "resident: rust-analyzer version mismatch"
        );
    }
}

// --- Pyrefly's driver (#1508) ---

fn pyrefly_driver() -> Driver {
    Driver::Native {
        kind: NativeDriver::Pyrefly,
        path: PathBuf::from("/opt/trellis/trellis-pyrefly-driver"),
        sha256: "e".repeat(64),
    }
}

#[test]
fn pyreflys_ready_line_names_the_verified_driver_and_the_pinned_pyrefly() {
    let sha = "e".repeat(64);
    let line = |value: Value| value.to_string();
    let good = json!({"v": 1, "type": "ready", "driverSha256": sha, "pyrefly": "1.6.0-dev.2"});
    let ready = check_native_ready(
        &line(good.clone()),
        NativeDriver::Pyrefly,
        &sha,
        "1.6.0-dev.2",
    )
    .unwrap();
    assert_eq!(ready.engine, "1.6.0-dev.2");
    let error = |value: Value| {
        check_native_ready(&line(value), NativeDriver::Pyrefly, &sha, "1.6.0-dev.2")
            .unwrap_err()
            .to_string()
    };
    let mut other = good.clone();
    other["pyrefly"] = json!("1.5.2");
    assert_eq!(error(other), "resident: pyrefly version mismatch");
    let mut other = good.clone();
    other["driverSha256"] = json!("0".repeat(64));
    assert_eq!(error(other), "resident: driver hash mismatch");
    // rust-analyzer's ready line is not Pyrefly's, and nothing else may ride along.
    assert_eq!(
        error(json!({"v": 1, "type": "ready", "driverSha256": sha, "rustAnalyzer": "1.6.0-dev.2"})),
        "resident: malformed ready line"
    );
    let mut extra = good;
    extra["files"] = json!(3);
    assert_eq!(error(extra), "resident: malformed ready line");
}

#[test]
fn pyreflys_replies_carry_its_version_and_echoed_hashes() {
    let documents = json!([{"path": "pkg/a.py", "sha256": "a".repeat(64)}]);
    let reply = json!({"v":1,"id":"u1","type":"done","mode":"delta","pyrefly":"1.6.0-dev.2","reemitted":["pkg/a.py","pkg/b.py"],"emitted":["pkg/a.py"],"documents":documents});
    assert_eq!(
        parse_reply(&reply.to_string(), "u1").unwrap(),
        Reply::Delta {
            engine: "1.6.0-dev.2".into(),
            reemitted: BTreeSet::from(["pkg/a.py".to_owned(), "pkg/b.py".to_owned()]),
            emitted: BTreeSet::from(["pkg/a.py".to_owned()]),
            documents: Some(vec![("pkg/a.py".into(), "a".repeat(64))]),
            expansions: None,
        }
    );
    let reload =
        json!({"v":1,"id":"u1","type":"reload","reason":"config: pyproject.toml (pyproject.toml)"});
    assert_eq!(
        parse_reply(&reload.to_string(), "u1").unwrap(),
        Reply::Reload {
            reason: "config: pyproject.toml (pyproject.toml)".into()
        }
    );
}

/// Pyrefly's resident command is its driver with the batch command's `check` arguments after
/// `--`, without the launcher, `check` and `--report-scip <output>`.
#[test]
fn pyreflys_check_arguments_are_the_batch_commands_without_its_output() {
    let batch: Vec<String> = [
        "/opt/bin/pyrefly",
        "check",
        "--config",
        "pyproject.toml",
        "--report-scip",
        "{serverDir}/out/index.scip",
        "--report-scip-project-name",
        "app",
        "--skip-interpreter-query",
        "--site-package-path",
        "/venv/lib/python3.12/site-packages",
    ]
    .map(str::to_owned)
    .to_vec();
    assert_eq!(
        pyrefly_check_args(&batch).unwrap(),
        [
            "--config",
            "pyproject.toml",
            "--report-scip-project-name",
            "app",
            "--skip-interpreter-query",
            "--site-package-path",
            "/venv/lib/python3.12/site-packages",
        ]
    );
    let mut inline = batch.clone();
    inline.splice(
        4..6,
        ["--report-scip={serverDir}/out/index.scip".to_owned()],
    );
    assert_eq!(
        pyrefly_check_args(&inline).unwrap(),
        pyrefly_check_args(&batch).unwrap()
    );
    let error = |argv: &[String]| pyrefly_check_args(argv).unwrap_err().to_string();
    assert_eq!(
        error(&batch[..4]),
        "invalid_request: the Pyrefly batch command writes no SCIP"
    );
    assert_eq!(
        error(&batch[..5]),
        "invalid_request: `--report-scip` without its output"
    );
    let mut index = batch.clone();
    index[1] = "index".into();
    assert_eq!(
        error(&index),
        "invalid_request: the Pyrefly batch command is not `pyrefly check`"
    );
}

#[test]
fn pyreflys_driver_entry_and_stub_flag() {
    let driver = pyrefly_driver();
    assert!(driver.is_native());
    assert_eq!(driver.native(), Some(NativeDriver::Pyrefly));
    assert_eq!(driver.file(), "trellis-pyrefly-driver");
    assert_eq!(runtime_entry(&driver).name, "trellis-pyrefly-driver");
    assert_eq!(runtime_entry(&driver).sha256, "e".repeat(64));
    for producer in ProducerName::ALL {
        let expected = match producer {
            ProducerName::RustAnalyzer => Some(NativeDriver::RustAnalyzer),
            ProducerName::Pyrefly => Some(NativeDriver::Pyrefly),
            ProducerName::ScipJava | ProducerName::ScipTypescript => None,
        };
        assert_eq!(NativeDriver::of(producer), expected, "{producer:?}");
        assert_eq!(native_row(Target::Real(producer)), expected);
    }
}

#[test]
fn a_busy_resident_build_keeps_its_failure_reason() {
    let busy = build_failure_diagnostics(&[
        "> Task :compileJava".to_owned(),
        "Timeout waiting to lock journal cache (/g/journal-1). It is currently in use by another Gradle instance.".to_owned(),
    ]);
    let failure = super::super::failure::summarize("scip-java", true, Some(&busy)).unwrap();
    assert_eq!(failure.reason.as_deref(), Some("build_tool_busy"));
    assert_eq!(failure.exit, "code 1");
    // The build's last lines are the summary's diagnostics (Prime2, #1548).
    assert_eq!(
        failure.stderr_lines,
        [
            "> Task :compileJava",
            "Timeout waiting to lock journal cache (/g/journal-1). It is currently in use by another Gradle instance.",
        ]
    );
    let failed = build_failure_diagnostics(&["Compilation failed".to_owned()]);
    let failure = super::super::failure::summarize("scip-java", true, Some(&failed)).unwrap();
    assert_eq!(failure.reason, None);
    assert_eq!(failure.stderr_lines, ["Compilation failed"]);
}

#[test]
fn a_busy_reason_survives_a_tail_that_lost_the_lock_line() {
    // Prime2's probe (#1548 re-review): the lock line, then 20 ordinary lines.
    let mut lines = vec![
        "Timeout waiting to lock journal cache (/g/journal-1). It is currently in use by another Gradle instance.".to_owned(),
    ];
    lines.extend((0..20).map(|i| format!("line {i}")));
    let tail: Vec<String> = lines[lines.len() - 20..].to_vec();
    let diagnostics = build_failure_diagnostics(&tail);
    let summary = super::super::failure::summarize("scip-java", true, Some(&diagnostics));
    assert_eq!(summary.as_ref().unwrap().reason, None);
    let typed =
        super::super::failure::with_typed_reason(summary, Some("producer_failed: build_tool_busy"));
    assert_eq!(typed.unwrap().reason.as_deref(), Some("build_tool_busy"));
    let failed = super::super::failure::with_typed_reason(
        super::super::failure::summarize("scip-java", true, Some(&diagnostics)),
        Some("producer_failed: build_failed"),
    );
    assert_eq!(failed.unwrap().reason, None);
}

#[test]
fn an_artifact_limit_is_its_own_reply() {
    let reply = |limit: &str| {
        parse_reply(
            &json!({"v": 1, "id": "u", "type": "limitExceeded", "limit": limit}).to_string(),
            "u",
        )
    };
    assert_eq!(
        reply("producer artifact bytes").unwrap(),
        Reply::LimitExceeded {
            limit: "producer artifact bytes"
        }
    );
    assert_eq!(
        reply("anything").unwrap_err().to_string(),
        "resident: malformed reply"
    );
}

/// Cargo's build script run directories, at both depths the driver reads, by whether any run of
/// the package recorded its output (#1651); compile directories and other names are not runs.
#[test]
fn build_scripts_without_output_are_the_packages_no_run_of_which_recorded_one() {
    let target = tempfile::tempdir().unwrap();
    let run = |relative: &str, output: bool| {
        let dir = target.path().join(relative);
        fs::create_dir_all(dir.join("out")).unwrap();
        if output {
            fs::write(dir.join("output"), "cargo:rerun-if-changed=build.rs\n").unwrap();
        }
    };
    assert_eq!(
        build_scripts_without_output(target.path()),
        BuildScriptScan::Complete(vec![])
    );
    run("debug/build/trellis-57874b13e3db3e30", false);
    run(
        "aarch64-apple-darwin/debug/build/cross-gen-0123456789abcdef",
        false,
    );
    run("debug/build/ok-0123456789abcdef", true);
    run("debug/build/stale-0123456789abcdef", false);
    run("debug/build/stale-fedcba9876543210", true);
    run("debug/build/not-a-hash", false);
    // A compile directory holds the script binary, never `out/` or `output`.
    fs::create_dir_all(target.path().join("debug/build/compiled-977d9cff51c26358")).unwrap();
    fs::write(
        target
            .path()
            .join("debug/build/compiled-977d9cff51c26358/build-script-build"),
        "",
    )
    .unwrap();
    assert_eq!(
        build_scripts_without_output(target.path()),
        BuildScriptScan::Complete(vec!["cross-gen".to_owned(), "trellis".to_owned()])
    );
    // A server that never made its target ran no build script.
    assert_eq!(
        build_scripts_without_output(&target.path().join("absent")),
        BuildScriptScan::Complete(vec![])
    );
}

/// A failed build script run directory under `target`.
fn failed_run(target: &Path, relative: &str) {
    fs::create_dir_all(target.join(relative).join("out")).unwrap();
}

/// Build scripts may write anything under the target (#1651): a symbolic link, here a loop back
/// to the target and links out of it, is never followed, so the scan ends and counts only the
/// target's own run directories.
#[test]
fn the_build_script_scan_follows_no_symbolic_link() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    failed_run(&target, "debug/build/real-0123456789abcdef");
    // Loops: a profile and a build entry that lead back to the target.
    symlink(&target, target.join("debug/loop")).unwrap();
    symlink(&target, target.join("debug/build/loop-0123456789abcdef")).unwrap();
    symlink(&target, target.join("again")).unwrap();
    // Escapes: a run directory, a `build` directory and an `output` outside the target.
    let outside = temp.path().join("outside");
    failed_run(&outside, "esc-0123456789abcdef");
    failed_run(&outside, "build/far-0123456789abcdef");
    symlink(
        outside.join("esc-0123456789abcdef"),
        target.join("debug/build/esc-0123456789abcdef"),
    )
    .unwrap();
    fs::create_dir_all(target.join("release")).unwrap();
    symlink(outside.join("build"), target.join("release/build")).unwrap();
    failed_run(&target, "debug/build/linked-89abcdef01234567");
    fs::write(outside.join("output"), "cargo:rerun-if-changed=build.rs\n").unwrap();
    symlink(
        outside.join("output"),
        target.join("debug/build/linked-89abcdef01234567/output"),
    )
    .unwrap();
    assert_eq!(
        build_scripts_without_output(&target),
        BuildScriptScan::Complete(vec!["linked".to_owned(), "real".to_owned()])
    );
    // A target that is itself a link is not read.
    symlink(&target, temp.path().join("linked-target")).unwrap();
    assert_eq!(
        build_scripts_without_output(&temp.path().join("linked-target")),
        BuildScriptScan::Incomplete
    );
}

/// A scan that meets its entry bound, or would name more packages than a note holds, is
/// incomplete, never a clean result.
#[test]
fn a_build_script_scan_past_its_bounds_is_incomplete() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    for at in 0..BUILD_SCAN_MAX_NAMES {
        failed_run(&target, &format!("debug/build/p{at}-0123456789abcdef"));
    }
    // `debug`, `build` and each run directory are entries.
    assert!(matches!(
        build_scripts_scan(&target, BUILD_SCAN_MAX_NAMES + 2),
        BuildScriptScan::Complete(names) if names.len() == BUILD_SCAN_MAX_NAMES
    ));
    assert_eq!(
        build_scripts_scan(&target, BUILD_SCAN_MAX_NAMES + 1),
        BuildScriptScan::Incomplete
    );
    failed_run(&target, "debug/build/one-more-0123456789abcdef");
    assert_eq!(
        build_scripts_without_output(&target),
        BuildScriptScan::Incomplete
    );
    assert_eq!(
        BuildScriptScan::Incomplete.fields(),
        (None, Some("incomplete".to_owned()))
    );
    assert_eq!(BuildScriptScan::Complete(vec![]).fields(), (None, None));
}

/// A directory the scan cannot read makes it incomplete, never a clean result.
#[test]
fn a_build_script_scan_that_cannot_read_a_directory_is_incomplete() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    failed_run(&target, "debug/build/gen-0123456789abcdef");
    let build = target.join("debug/build");
    fs::set_permissions(&build, fs::Permissions::from_mode(0o000)).unwrap();
    let scan = build_scripts_without_output(&target);
    fs::set_permissions(&build, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(scan, BuildScriptScan::Incomplete);
    assert_eq!(
        build_scripts_without_output(&target),
        BuildScriptScan::Complete(vec!["gen".to_owned()])
    );
}

/// The driver hashes build.rs compiles in are those of every driver file, read whole (#1651):
/// a checkout that holds them all never gets the marker build.rs hashes for a missing one,
/// which only a producer's worktree (the captured files alone) sees.
#[test]
fn a_full_checkouts_driver_hashes_cover_every_driver_file() {
    use sha2::{Digest, Sha256};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let hash = |files: &[String]| {
        let mut hash = Sha256::new();
        for file in files {
            let bytes = std::fs::read(root.join(file)).unwrap();
            hash.update(file.as_bytes());
            hash.update([0]);
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
        hex::encode(hash.finalize())
    };
    let native = |driver: &str, patch: &str| {
        let mut files = vec![
            format!("{driver}/Cargo.toml"),
            format!("{driver}/Cargo.lock"),
            format!("{driver}/{patch}"),
        ];
        let mut sources: Vec<String> = std::fs::read_dir(root.join(driver).join("src"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".rs"))
            .map(|name| format!("{driver}/src/{name}"))
            .collect();
        sources.sort();
        files.extend(sources);
        hash(&files)
    };
    assert_eq!(
        native("drivers/rust-analyzer", "ide-compute-only.patch"),
        crate::producer_pin::RUST_ANALYZER_DRIVER_SOURCE_SHA256
    );
    assert_eq!(
        native("drivers/pyrefly", "pyrefly-driver.patch"),
        crate::producer_pin::PYREFLY_DRIVER_SOURCE_SHA256
    );
    assert_eq!(
        hash(&[
            "src/producer/java_driver.rs".to_owned(),
            "src/producer/drivers/scip-java-resident-init.gradle".to_owned(),
        ]),
        crate::producer_pin::JAVA_DRIVER_SHA256
    );
}

/// A driver that writes expansion sidecars deltas only on a base that has one: its inherited
/// documents take the base's stored entries (#1690 B3).
#[test]
fn a_base_without_expansions_cannot_serve_a_sidecar_delta() {
    let mut ours = ours();
    ours.expansions = true;
    let mut base = base(&ours);
    assert_eq!(
        decide(&facts(&ours, Some(&base))),
        Mode::Full("base has no expansions")
    );
    base.descriptor.extensions = Some(vec![crate::batch_descriptor::ExtensionEntry {
        artifact_ordinal: 0,
        kind: crate::expansions::KIND.into(),
        version: crate::expansions::FORMAT,
        relative_path: "snapshot/index.rax.json".into(),
        byte_length: 1,
        sha256: "c".repeat(64),
    }]);
    assert!(matches!(
        decide(&facts(&ours, Some(&base))),
        Mode::Delta { .. }
    ));
}

/// A protocol-2 use whose `done` reply has no echo is refused as `extension_invalid` (no echo),
/// not as a malformed reply, so the run's once-only fallback records why (#1690 B2).
#[test]
fn a_missing_echo_is_an_invalid_extension() {
    let dir = tempfile::tempdir().unwrap();
    let mut budget = crate::expansions::Budget::of(&crate::semantic_batch::BatchLimits::PRODUCTION);
    let before = budget;
    let error = check_expansions(dir.path(), "u1", None, b"", None, &mut budget)
        .unwrap_err()
        .to_string();
    assert_eq!(error, format!("{EXTENSION_INVALID}: no echo"));
    assert_eq!(budget, before);
}
