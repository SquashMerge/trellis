use super::package_projects::v2;
use super::package_projects::{self, AuthoredOutcome, Overlay, Report, SkipReason, Table};
use super::profiles::{self, Rules, Target};
use super::tsconfig;
use super::worktree::{RetainedInputs, RootInput};
use super::{ProducerName, TrustProfile};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

#[test]
fn package_report_round_trip_and_missing_default() {
    use super::state::{RunRecord, StateDir};
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let store = crate::testing::retry_admission(|| {
        crate::store::Store::open_for_tests(&temp.path().join("state"), &workspace)
    });
    let (roots, identity) = store.state_topology();
    let state = StateDir::open(roots, identity).unwrap();
    let mut plan = package_projects::Plan::default();
    for n in 0..21 {
        plan.skipped.push(package_projects::SkippedPackage {
            path: format!("packages/p{n:02}"),
            reason: SkipReason::Config,
            detail: "invalid config".into(),
        });
    }
    plan.candidates.push("packages/z".into());
    plan.charged_configs
        .insert("packages/z/tsconfig.json".into());
    let inputs = super::worktree::PackageInputs::new(plan).unwrap();
    let report = Report {
        version: 1,
        authored: AuthoredOutcome::Documents,
        tried: 1,
        configs: 1,
        nothing_to_add: 0,
        ran: vec![("packages/z".into(), 2)],
        skipped: Vec::new(),
    };
    inputs.validate_report(&report).unwrap();
    let summary = inputs.summary(Some(&report));
    assert_eq!(
        summary.skip_totals[&crate::producer_records::PackageProjectSkipReason::Config],
        21
    );
    assert_eq!(summary.skipped.len(), 20);
    assert_eq!(summary.skipped[19].path, "packages/p19");
    assert_eq!(
        summary.batch_reason.as_deref(),
        Some("package_projects_require_batch")
    );
    let mut value = json!({
        "version": 1, "runId": "18730000000000000000000000000000",
        "producer": "scip-typescript", "trustProfile": "restricted",
        "planSha256": "0".repeat(64), "sourceRevision": "revision",
        "state": "done", "outcome": "imported", "errorCode": null,
        "daemon": {"pid": 1, "startTime": 0}, "process": null, "requestId": null,
        "createdAt": 1, "finishedAt": 2, "diagnostics": null, "groupStatus": null,
        "packageProjects": summary,
    });
    let record: RunRecord = serde_json::from_value(value.clone()).unwrap();
    state.create_run(&record).unwrap();
    assert_eq!(
        state.read_run_record(&record.run_id).unwrap(),
        Some(record.clone())
    );
    assert!(record.coverage.is_none());
    let mut corrupt = value.clone();
    corrupt["packageProjects"]["authored"] = json!("not-an-outcome");
    assert!(serde_json::from_value::<RunRecord>(corrupt).is_err());
    value.as_object_mut().unwrap().remove("packageProjects");
    let legacy: RunRecord = serde_json::from_value(value).unwrap();
    assert!(legacy.package_projects.is_none());
    state.write_run_record(&legacy).unwrap();
    assert_eq!(state.read_run_record(&legacy.run_id).unwrap(), Some(legacy));

    for bad in [
        Report {
            version: 2,
            ..report.clone()
        },
        Report {
            configs: 0,
            ..report.clone()
        },
        Report {
            nothing_to_add: 1,
            ..report.clone()
        },
        Report {
            nothing_to_add: u64::MAX,
            ..report.clone()
        },
        Report {
            ran: vec![("packages/not-planned".into(), 2)],
            ..report.clone()
        },
        Report {
            authored: AuthoredOutcome::Invalid,
            ..report.clone()
        },
        Report {
            skipped: vec![("packages/z".into(), SkipReason::Failed, "failed".into())],
            ..report.clone()
        },
    ] {
        assert!(inputs.validate_report(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn package_report_settings_do_not_change_the_compiler_settings_digest() {
    use super::settings::{Setting, Source};
    let project = Setting {
        name: "typescript.project",
        value: json!("tsconfig.json"),
        source: Source::Project,
        from: Vec::new(),
        detail: String::new(),
    };
    let digest = super::plan::settings_sha256(std::slice::from_ref(&project));
    let mut settings = vec![
        project,
        Setting {
            name: "typescript.packageProjects",
            value: json!({"candidates":["a"],"skipped":[],"skipTotals":{}}),
            source: Source::Project,
            from: Vec::new(),
            detail: String::new(),
        },
    ];
    assert_eq!(super::plan::settings_sha256(&settings), digest);
    settings[1].value = json!({"candidates":[],"skipped":[],"skipTotals":{"preset":1}});
    assert_eq!(super::plan::settings_sha256(&settings), digest);
    settings[0].value = json!("jsconfig.json");
    assert_ne!(super::plan::settings_sha256(&settings), digest);
}

#[test]
fn completed_empty_failure_report_has_separate_strict_validation() {
    let mut plan = package_projects::Plan {
        candidates: vec!["a".into()],
        ..Default::default()
    };
    plan.charged_configs.insert("a/tsconfig.json".into());
    let inputs = super::worktree::PackageInputs::new(plan).unwrap();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join(super::worktree::PACKAGE_REPORT);
    let complete = Report {
        version: 1,
        authored: AuthoredOutcome::Empty,
        tried: 1,
        configs: 1,
        nothing_to_add: 0,
        ran: vec![],
        skipped: vec![("a".into(), SkipReason::Config, "invalid module".into())],
    };
    assert!(inputs.read_empty_failure_report(output.path()).is_err());
    fs::write(&path, serde_json::to_vec(&complete).unwrap()).unwrap();
    assert_eq!(
        inputs.read_empty_failure_report(output.path()).unwrap(),
        complete
    );
    assert!(inputs.read_report(output.path()).is_err());
    for bad in [
        Report {
            version: 2,
            ..complete.clone()
        },
        Report {
            authored: AuthoredOutcome::Invalid,
            ..complete.clone()
        },
        Report {
            authored: AuthoredOutcome::Documents,
            ..complete.clone()
        },
        Report {
            tried: 0,
            ..complete.clone()
        },
        Report {
            configs: 0,
            ..complete.clone()
        },
        Report {
            configs: 257,
            ..complete.clone()
        },
        Report {
            ran: vec![("a".into(), 1)],
            skipped: vec![],
            ..complete.clone()
        },
        Report {
            skipped: vec![("unplanned".into(), SkipReason::Config, String::new())],
            ..complete.clone()
        },
        Report {
            skipped: vec![("a".into(), SkipReason::Config, "x".repeat(201))],
            ..complete.clone()
        },
    ] {
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(
            inputs.read_empty_failure_report(output.path()).is_err(),
            "{bad:?}"
        );
    }
    for malformed in [b"{".as_slice(), b"null", b"{}"] {
        fs::write(&path, malformed).unwrap();
        assert!(inputs.read_empty_failure_report(output.path()).is_err());
    }
    fs::write(&path, vec![b' '; 1024 * 1024]).unwrap();
    assert!(inputs.read_empty_failure_report(output.path()).is_err());
    let nothing = Report {
        nothing_to_add: 1,
        skipped: vec![],
        ..complete
    };
    fs::write(&path, serde_json::to_vec(&nothing).unwrap()).unwrap();
    assert_eq!(
        inputs.read_empty_failure_report(output.path()).unwrap(),
        nothing
    );
}

#[test]
fn v1_contract_fixtures_deserialize() {
    let valid =
        include_str!("../../tests/fixtures/scip-typescript-packages/contract/table-valid.json");
    let rejected =
        include_str!("../../tests/fixtures/scip-typescript-packages/contract/table-rejected.json");
    let report = include_str!("../../tests/fixtures/scip-typescript-packages/contract/report.json");
    let tree = include_str!("../../tests/fixtures/scip-typescript-packages/contract/tree.json");
    let preset =
        include_bytes!("../../tests/fixtures/scip-typescript-packages/contract/preset.json");

    let table: Table = serde_json::from_str(valid).unwrap();
    assert_eq!(
        table,
        Table {
            version: 1,
            producer: "0.4.0".into(),
            members: vec!["packages/a".into(), "packages/b".into()],
            candidates: vec!["packages/a".into()],
            configs: vec![
                "packages/a/tsconfig.json".into(),
                "packages/a/tsconfig.lib.json".into(),
            ],
            replaces: vec![],
            overlay: vec![Overlay {
                from: "preset.json".into(),
                to: "packages/a/node_modules/preset/tsconfig.json".into(),
                sha256: "671920f9e86e8620695b89c0328206cb79c2ae66dd7bf466a0644e20d1cfd9f1".into(),
            }],
            configs_left: 256,
            generated: false,
        }
    );
    assert_eq!(
        serde_json::to_value(&table).unwrap(),
        serde_json::from_str::<Value>(valid).unwrap()
    );
    assert_eq!(table.overlay[0].sha256, hex::encode(Sha256::digest(preset)));
    assert_eq!(
        serde_json::from_slice::<Value>(preset).unwrap(),
        json!({"compilerOptions": {"strict": true}})
    );

    // This table has the v1 shape; the driver, not deserialization, rejects its nonmember.
    let rejected_table: Table = serde_json::from_str(rejected).unwrap();
    let mut expected_rejected = table.clone();
    expected_rejected.candidates = vec!["packages/c".into()];
    assert_eq!(rejected_table, expected_rejected);

    let files: BTreeMap<String, String> = serde_json::from_str(tree).unwrap();
    assert_eq!(files.len(), 10);
    assert_eq!(files["tsconfig.json"], r#"{"files": ["root.ts"]}"#);
    assert_eq!(files["root.ts"], "export function r() { return 1; }\n");
    assert_eq!(files["package.json"], r#"{"workspaces": ["packages/*"]}"#);
    for config in &table.configs {
        assert!(files.contains_key(config), "fixture config {config}");
    }
    for member in &table.members {
        assert!(files.contains_key(&format!("{member}/package.json")));
    }

    let parsed_report: Report = serde_json::from_str(report).unwrap();
    assert_eq!(
        parsed_report,
        Report {
            version: 1,
            authored: AuthoredOutcome::Documents,
            tried: 1,
            configs: 2,
            nothing_to_add: 0,
            ran: vec![("packages/a".into(), 2)],
            skipped: vec![],
        }
    );
    assert_eq!(
        serde_json::to_value(&parsed_report).unwrap(),
        serde_json::from_str::<Value>(report).unwrap()
    );

    for (reason, text) in [
        (SkipReason::Config, "config"),
        (SkipReason::Reference, "reference"),
        (SkipReason::Preset, "preset"),
        (SkipReason::Identity, "identity"),
        (SkipReason::Limit, "limit"),
        (SkipReason::Failed, "failed"),
    ] {
        assert_eq!(serde_json::to_value(reason).unwrap(), json!(text));
        assert_eq!(
            serde_json::from_value::<SkipReason>(json!(text)).unwrap(),
            reason
        );
    }
    for (outcome, text) in [
        (AuthoredOutcome::Documents, "documents"),
        (AuthoredOutcome::Empty, "empty"),
        (AuthoredOutcome::Invalid, "invalid"),
    ] {
        assert_eq!(serde_json::to_value(outcome).unwrap(), json!(text));
        assert_eq!(
            serde_json::from_value::<AuthoredOutcome>(json!(text)).unwrap(),
            outcome
        );
    }
    assert!(serde_json::from_value::<SkipReason>(json!("unknown")).is_err());
    assert!(serde_json::from_value::<AuthoredOutcome>(json!("unknown")).is_err());
}

const LINK_TABLES: &str =
    include_str!("../../tests/fixtures/producer/workspace-links/contract/tables.json");
const LINK_REPORTS: &str =
    include_str!("../../tests/fixtures/producer/workspace-links/contract/reports.json");
const LINK_REJECTIONS: &str =
    include_str!("../../tests/fixtures/producer/workspace-links/contract/rejections.json");

#[test]
fn workspace_links_preserve_v1_wire_shape() {
    let tables: Value = serde_json::from_str(LINK_TABLES).unwrap();
    let reports: Value = serde_json::from_str(LINK_REPORTS).unwrap();
    let table: Table = serde_json::from_value(tables["tables"]["v1"].clone()).unwrap();
    let report: Report = serde_json::from_value(reports["reports"]["v1"].clone()).unwrap();
    assert_eq!(serde_json::to_value(table).unwrap(), tables["tables"]["v1"]);
    assert_eq!(
        serde_json::to_value(report).unwrap(),
        reports["reports"]["v1"]
    );
    assert!(serde_json::from_value::<Table>(tables["tables"]["v2-null"].clone()).is_err());
    assert!(serde_json::from_value::<Report>(reports["reports"]["v2-null"].clone()).is_err());
    assert!(serde_json::from_value::<v2::Table>(tables["tables"]["v1"].clone()).is_err());
    assert!(serde_json::from_value::<v2::Report>(reports["reports"]["v1"].clone()).is_err());
}

#[test]
fn v2_contract_fixtures_deserialize() {
    let tables: Value = serde_json::from_str(LINK_TABLES).unwrap();
    let reports: Value = serde_json::from_str(LINK_REPORTS).unwrap();
    for (name, value) in tables["tables"].as_object().unwrap() {
        if name == "v1" {
            continue;
        }
        let table: v2::Table = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(table.version, 2, "{name}");
        assert_eq!(serde_json::to_value(table).unwrap(), *value, "{name}");
    }
    for (name, value) in reports["reports"].as_object().unwrap() {
        if name == "v1" {
            continue;
        }
        let report: v2::Report = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(report.version, 2, "{name}");
        assert_eq!(serde_json::to_value(report).unwrap(), *value, "{name}");
    }
}

#[test]
fn v2_null_and_active_tables_with_and_without_candidates() {
    let fixture: Value = serde_json::from_str(LINK_TABLES).unwrap();
    for (name, active, candidates) in [
        ("v2-null", false, true),
        ("v2-null-no-candidates", false, false),
        ("v2-active", true, true),
        ("v2-active-no-candidates", true, false),
    ] {
        let table: v2::Table = serde_json::from_value(fixture["tables"][name].clone()).unwrap();
        assert_eq!(table.links.is_some(), active, "{name}");
        assert_eq!(!table.candidates.is_empty(), candidates, "{name}");
        if let Some(links) = &table.links {
            assert_eq!(links.typescript, "5.9.3", "{name}");
            assert_eq!(links.declared[""]["@acme/b"], "packages/b", "{name}");
        }
        let mut baseline = fixture["tables"]["v1"].clone();
        if !candidates {
            baseline["candidates"] = json!([]);
            baseline["configs"] = json!([]);
        }
        let mut without_links = serde_json::to_value(table).unwrap();
        without_links.as_object_mut().unwrap().remove("links");
        without_links["version"] = json!(1);
        assert_eq!(without_links, baseline, "{name}");
    }

    let reports: Value = serde_json::from_str(LINK_REPORTS).unwrap();
    let report: v2::Report = serde_json::from_value(reports["reports"]["v2-null"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(report.links).unwrap(),
        json!({
            "bound": 0, "refusedTotals": {}, "refused": [], "projectsWithout": 0,
            "reliedOn": [], "withoutLinks": [], "rejected": null
        })
    );
}

fn logical_entries(links: &v2::Links) -> usize {
    links.declared.values().map(BTreeMap::len).sum::<usize>()
        + links.single.len()
        + links.root_declared.len()
        + links
            .root_fallback_denied
            .values()
            .map(Vec::len)
            .sum::<usize>()
        + links.mentions.values().map(Vec::len).sum::<usize>()
        + links.boundaries.len()
        + links
            .ignore
            .iter()
            .map(|(_, lines)| 1 + lines.len())
            .sum::<usize>()
        + links.symlinks.len()
        + links.not_captured.len()
}

fn assert_sorted_unique<T: Ord + std::fmt::Debug>(values: &[T]) {
    assert!(
        values.windows(2).all(|pair| pair[0] < pair[1]),
        "not sorted and unique: {values:?}"
    );
}

#[test]
fn v2_logical_entry_count_and_sorting() {
    let fixture: Value = serde_json::from_str(LINK_TABLES).unwrap();
    let table: v2::Table = serde_json::from_value(fixture["tables"]["v2-active"].clone()).unwrap();
    let mut links = table.links.unwrap();
    assert_eq!(logical_entries(&links), 16);
    assert_eq!(fixture["logicalEntries"], json!(16));
    for names in links.mentions.values() {
        assert_sorted_unique(names);
    }
    assert_sorted_unique(&links.boundaries);
    assert_sorted_unique(&links.symlinks);
    assert_sorted_unique(&links.not_captured);
    let folders: Vec<_> = links.ignore.iter().map(|(folder, _)| folder).collect();
    assert_sorted_unique(&folders);
    // Ignore lines retain their original order, including repeated lines.
    assert_eq!(links.ignore[0].1, ["dist/", "!src/", "dist/"]);

    let limits: Value = serde_json::from_str(LINK_REJECTIONS).unwrap();
    assert_eq!(limits["limits"]["table"]["maximum"], json!(65_536));
    assert_eq!(limits["limits"]["table"]["at"], "admit");
    assert_eq!(limits["limits"]["table"]["above"], "disable");
    assert_eq!(limits["limits"]["table"]["reason"], "limit");
    links.ignore.clear();
    let remaining = 65_536 - logical_entries(&links) - 2;
    links
        .ignore
        .push((String::new(), vec![String::new(); remaining]));
    assert_eq!(logical_entries(&links), 65_535);
    links
        .root_fallback_denied
        .insert("packages/b".into(), vec!["@acme/b".into()]);
    assert_eq!(logical_entries(&links), 65_536);
    let denied = links.root_fallback_denied.remove("packages/b").unwrap();
    links.ignore[0].1.push(String::new());
    assert_eq!(logical_entries(&links), 65_536);
    links
        .root_fallback_denied
        .insert("packages/b".into(), denied);
    assert_eq!(logical_entries(&links), 65_537);
}

#[test]
fn v2_scoped_root_fallback_contract() {
    let fixture: Value = serde_json::from_str(LINK_TABLES).unwrap();
    let active: v2::Table = serde_json::from_value(fixture["tables"]["v2-active"].clone()).unwrap();
    let cases = fixture["rootFallbackCases"].as_array().unwrap();
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let mut table = active.clone();
        table.members.push("packages/c".into());
        let links = table.links.as_mut().unwrap();
        links.root_declared = serde_json::from_value(case["rootDeclared"].clone()).unwrap();
        links.declared = if links.root_declared.is_empty() {
            BTreeMap::new()
        } else {
            BTreeMap::from([(String::new(), links.root_declared.clone())])
        };
        links.mentions = serde_json::from_value(case["mentions"].clone()).unwrap();
        links.root_fallback_denied =
            serde_json::from_value(case["rootFallbackDenied"].clone()).unwrap();

        let name = "@acme/b".to_owned();
        for (importer, names) in &links.root_fallback_denied {
            assert!(table.members.contains(importer), "{id}");
            assert_sorted_unique(names);
            for denied_name in names {
                assert!(links.root_declared.contains_key(denied_name), "{id}");
                assert!(
                    !links
                        .mentions
                        .get(importer)
                        .is_some_and(|mentioned| mentioned.contains(denied_name)),
                    "{id}"
                );
            }
        }
        let requested: Vec<String> = serde_json::from_value(case["requested"].clone()).unwrap();
        let allowed: Vec<_> = requested
            .iter()
            .filter(|importer| {
                links.root_declared.contains_key(&name)
                    && !links
                        .mentions
                        .get(*importer)
                        .is_some_and(|v| v.contains(&name))
                    && !links
                        .root_fallback_denied
                        .get(*importer)
                        .is_some_and(|v| v.contains(&name))
            })
            .collect();
        assert_eq!(json!(allowed), case["allowed"], "{id}");
        let encoded = serde_json::to_vec(&table).unwrap();
        assert_eq!(
            serde_json::from_slice::<v2::Table>(&encoded).unwrap(),
            table
        );
        if id == "covered-and-uncovered" {
            table.links.as_mut().unwrap().root_fallback_denied.clear();
            assert_ne!(serde_json::to_vec(&table).unwrap(), encoded);
        }
    }
}

const C16_PACKAGE_CONFIG: &str = "packages/a/tsconfig.json";

fn c16_fixture() -> (RetainedInputs, Vec<RootInput>) {
    let file = |path: &str, text: &str| RootInput {
        path: path.to_owned(),
        bytes: text.as_bytes().to_vec(),
    };
    let inputs = RetainedInputs {
        config: vec![
            file(
                "tsconfig.json",
                r#"{
  "files": ["root.ts"],
  "include": ["packages/a/types/**/*.d.ts"],
  "compilerOptions": {
    "baseUrl": "./config",
    "paths": {"@shared/*": ["../shared/*"]}
  }
}
"#,
            ),
            file(
                C16_PACKAGE_CONFIG,
                r#"{
  "extends": "../../tsconfig.json",
  "files": [],
  "references": [{"path": "./tsconfig.types.json"}]
}
"#,
            ),
            file(
                "packages/a/tsconfig.types.json",
                r#"{"files":["types/public.d.ts"],"include":[]}"#,
            ),
        ],
        dependencies: vec![
            file(
                "package.json",
                r#"{"private":true,"workspaces":["packages/*"]}"#,
            ),
            file(
                "packages/a/package.json",
                r#"{"name":"inheritance-a","version":"1.0.0"}"#,
            ),
        ],
    };
    let sources = vec![
        file("root.ts", "export const root = 1;\n"),
        file(
            "packages/a/types/public.d.ts",
            "export interface Public { value: string; }\n",
        ),
        file(
            "packages/a/src/extra.ts",
            "import type { Shared } from '@shared/value';\nexport const extra: Shared = { value: 'extra' };\n",
        ),
        file(
            "shared/value.ts",
            "export interface Shared { value: string; }\n",
        ),
        file(
            "config/local.ts",
            "export const relativeOptionOrigin = true;\n",
        ),
    ];
    (inputs, sources)
}

fn c16_authored_rules(inputs: &RetainedInputs) -> Rules {
    let row = profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Trusted,
    )
    .unwrap();
    let mut rules = profiles::rules(&row);
    let checkout = tempfile::tempdir().unwrap();
    let project = tsconfig::apply(&mut rules, inputs, checkout.path(), None).unwrap();
    let references = tsconfig::references(inputs, &project).unwrap();
    assert_eq!(project.value, json!("tsconfig.json"));
    assert_eq!(references.value, json!([]));
    tsconfig::cover_entry_projects(&mut rules, inputs, &project, &references).unwrap();

    let widened = rules
        .generated
        .iter()
        .find(|file| file.path == "worktree/tsconfig.json" && !file.default_only)
        .expect("the actual authored preparation must widen the root");
    let root: Value = serde_json::from_slice(&widened.bytes).unwrap();
    let original = crate::jsonc::parse_jsonc(&inputs.config[0].bytes).unwrap();
    let mut expected = original;
    expected["include"] = json!(["packages/a/types/**/*.d.ts", "**/*"]);
    assert_eq!(root, expected);
    assert!(
        rules
            .generated
            .iter()
            .all(|file| file.path != format!("worktree/{C16_PACKAGE_CONFIG}")),
        "the package must not be an authored project"
    );
    rules
}

#[test]
fn c16_prepare_inherited_include_without_mutating_authored() {
    let (inputs, _) = c16_fixture();
    let rules = c16_authored_rules(&inputs);
    let retained_before = inputs.clone();
    let authored_before = rules.clone();
    let replacement =
        tsconfig::prepare_package_config_overlay(&inputs, &rules, C16_PACKAGE_CONFIG).unwrap();

    assert_eq!(inputs, retained_before, "retained bytes must not change");
    assert_eq!(rules, authored_before, "authored rules must not change");
    assert!(
        replacement.is_some(),
        "C16_PREPARATION_REPLACEMENT_REQUIRED: restore the package's pre-widening include"
    );
    let replacement = replacement.unwrap();
    assert_eq!(replacement.path, C16_PACKAGE_CONFIG);
    let original = crate::jsonc::parse_jsonc(&inputs.config[1].bytes).unwrap();
    let config = crate::jsonc::parse_jsonc(&replacement.bytes).unwrap();
    let mut expected = original.clone();
    // The pattern still originates at the root, not at the inheriting package.
    expected["include"] = json!(["../../packages/a/types/**/*.d.ts"]);
    assert_eq!(config, expected, "only the inherited include may change");
    assert_eq!(replacement.bytes, serde_json::to_vec(&expected).unwrap());
    assert_eq!(config["extends"], original["extends"]);
    assert_eq!(config["files"], json!([]));
    assert_eq!(config["references"], original["references"]);
    assert!(
        config.get("compilerOptions").is_none(),
        "baseUrl and paths must retain their root-config origin through extends"
    );
    let root = crate::jsonc::parse_jsonc(&inputs.config[0].bytes).unwrap();
    assert_eq!(root["compilerOptions"]["baseUrl"], "./config");
    assert_eq!(
        root["compilerOptions"]["paths"],
        json!({"@shared/*": ["../shared/*"]})
    );
}

fn c16_write(root: &Path, file: &RootInput) {
    let destination = root.join(&file.path);
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    fs::write(destination, &file.bytes).unwrap();
}

fn run_c16_oracle(required: bool) {
    use super::detect::{self, Declared, Environment, UnavailableKind};

    // Resolve against the lease's declaration before isolating the child HOME.
    let environment = Environment::from_process().expect("valid producer environment declaration");
    let declared = Declared::new(&environment).expect("valid declared producer paths");
    let target = Target::Real(ProducerName::ScipTypescript);
    let pin = target.pin().expect("existing scip-typescript pin");
    assert_eq!(pin.version, "0.4.0");
    let resolution = match detect::resolve_base(target, &pin, &declared, None, None) {
        Ok(resolution) => resolution,
        Err(error) if !required && error.1 == UnavailableKind::Missing => {
            println!("SKIP producer_unavailable: scip-typescript: {error}");
            return;
        }
        Err(error) => panic!("C16 oracle requires the verified pinned producer: {error}"),
    };
    assert_eq!(resolution.verification.observed, "0.4.0");
    let package = detect::scip_typescript_package(&resolution.launcher)
        .expect("verified scip-typescript package directory");
    let node = resolution.node.expect("verified native Node prerequisite");
    assert_eq!(fs::canonicalize(&node.path).unwrap(), node.path);

    let (inputs, sources) = c16_fixture();
    let rules = c16_authored_rules(&inputs);
    let retained_before = inputs.clone();
    let authored_before = rules.clone();
    let replacement =
        tsconfig::prepare_package_config_overlay(&inputs, &rules, C16_PACKAGE_CONFIG).unwrap();
    assert_eq!(inputs, retained_before);
    assert_eq!(rules, authored_before);

    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    fs::create_dir(&home).unwrap();
    for name in ["original", "widened", "prepared"] {
        let view = scratch.path().join(name);
        for file in inputs
            .config
            .iter()
            .chain(&inputs.dependencies)
            .chain(&sources)
        {
            c16_write(&view, file);
        }
        if name != "original" {
            for generated in rules.generated.iter().filter(|file| !file.default_only) {
                let path = generated.path.strip_prefix("worktree/").unwrap();
                c16_write(
                    &view,
                    &RootInput {
                        path: path.to_owned(),
                        bytes: generated.bytes.clone(),
                    },
                );
            }
        }
        if name == "prepared"
            && let Some(replacement) = &replacement
        {
            assert_eq!(replacement.path, C16_PACKAGE_CONFIG);
            c16_write(&view, replacement);
        }
    }

    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(&node.path)
        .arg(repo.join("tests/fixtures/scip-typescript-packages/inheritance-oracle.cjs"))
        .arg(package)
        .arg(scratch.path())
        .current_dir(scratch.path())
        .env("PATH", &environment.path)
        .env("HOME", &home)
        .env_remove("TRELLIS_SEARCH_MODEL")
        .env_remove("TRELLIS_SEARCH_BACKEND")
        .env_remove("TRELLIS_INDEX_DIAGNOSTICS")
        .output()
        .expect("execute pinned TypeScript inheritance oracle");
    println!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "C16 inheritance oracle failed ({:?}):\n{}\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn c16_inheritance_typescript_oracle() {
    run_c16_oracle(false);
}

#[test]
#[ignore = "strict real-producer evidence: requires scip-typescript 0.4.0 and TypeScript 5.9.3"]
fn c16_inheritance_typescript_oracle_strict() {
    run_c16_oracle(true);
}

fn planner_inputs(files: &[(&str, &str)]) -> RetainedInputs {
    RetainedInputs {
        config: files
            .iter()
            .map(|(path, text)| RootInput {
                path: (*path).into(),
                bytes: text.as_bytes().to_vec(),
            })
            .collect(),
        dependencies: vec![],
    }
}

fn planner_authored(
    inputs: &RetainedInputs,
    workspace: &Path,
    choice: Option<super::settings::TsProject>,
) -> (Rules, super::settings::Setting, super::settings::Setting) {
    let row = profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Trusted,
    )
    .unwrap();
    let mut rules = profiles::rules(&row);
    let project = tsconfig::apply(&mut rules, inputs, workspace, choice).unwrap();
    let references = tsconfig::references(inputs, &project).unwrap();
    tsconfig::cover_entry_projects(&mut rules, inputs, &project, &references).unwrap();
    (rules, project, references)
}

fn planner_prepare(inputs: &RetainedInputs, workspace: &Path) -> package_projects::Plan {
    let (rules, project, references) = planner_authored(inputs, workspace, None);
    let retained_before = inputs.clone();
    let authored_before = rules.clone();
    let plan = package_projects::prepare(
        inputs,
        &rules,
        &project,
        &references,
        workspace,
        "0.4.0",
        &mut package_projects::Preparation {
            scripts: &[],
            check: &mut || Ok(()),
        },
    )
    .unwrap();
    assert_eq!(*inputs, retained_before);
    assert_eq!(rules, authored_before);
    plan
}

fn planner_file(workspace: &Path, path: &str, text: &str) {
    c16_write(
        workspace,
        &RootInput {
            path: path.into(),
            bytes: text.as_bytes().to_vec(),
        },
    );
}

fn planner_overlay<'a>(plan: &'a package_projects::Plan, path: &str) -> &'a [u8] {
    &plan
        .overlay
        .iter()
        .find(|file| file.entry.to == path)
        .unwrap_or_else(|| panic!("missing overlay {path}: {:?}", plan.overlay))
        .bytes
}

#[test]
fn b02_package_identity_uses_only_nearest_captured_script_manifests() {
    let workspace = tempfile::tempdir().unwrap();
    let base = planner_inputs(&[
        ("package.json", r#"{"name":"root","workspaces":["a","b"]}"#),
        ("tsconfig.json", r#"{"include":["root.ts"]}"#),
        ("a/package.json", r#"{"name":"a"}"#),
        ("a/tsconfig.json", "{}"),
        ("b/package.json", r#"{"name":"b"}"#),
        ("b/tsconfig.json", "{}"),
    ]);
    let scripts = ["root.ts", "a/one.ts", "b/inner/deep/use.ts"].map(str::to_owned);
    let prepare = |inputs: &RetainedInputs| {
        let (rules, project, references) = planner_authored(inputs, workspace.path(), None);
        package_projects::prepare(
            inputs,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &scripts,
                check: &mut || Ok(()),
            },
        )
        .unwrap()
    };
    for bad in [
        b"{\"name\":\"legacy\",\"version\":\"2\",\"author\":\"Jos\xe9\"}".as_slice(),
        br#"{"name":"b","description":"\ud83d"}"#,
        br#"{"name":"b","description":"\udc00"}"#,
        br#"{"name":"a  b"}"#,
        br#"{"name":"b","version":"1  2"}"#,
        crate::skipped_config::PLACEHOLDER,
    ] {
        for path in [
            "b/package.json",
            "b/inner/package.json",
            "b/inner/deep/package.json",
        ] {
            let mut inputs = base.clone();
            if let Some(file) = inputs.config.iter_mut().find(|file| file.path == path) {
                file.bytes = bad.to_vec();
            } else {
                inputs.config.push(RootInput {
                    path: path.into(),
                    bytes: bad.to_vec(),
                });
            }
            // An invalid manifest without a captured script below it is irrelevant.
            inputs.config.push(RootInput {
                path: "a/unused/package.json".into(),
                bytes: bad.to_vec(),
            });
            let plan = prepare(&inputs);
            assert_eq!(plan.candidates, ["a"], "{path}: {plan:?}");
            assert_eq!(plan.skipped[0].reason, SkipReason::Config);
            assert_eq!(
                package_projects::owner(&plan.members, &scripts[2]),
                Some("b")
            );
            // A nearer compatible captured boundary replaces the bad ancestor's identity.
            if path != "b/inner/deep/package.json" {
                inputs.config.push(RootInput {
                    path: "b/inner/deep/package.json".into(),
                    bytes: br#"{"name":"nested"}"#.to_vec(),
                });
                assert_eq!(prepare(&inputs).candidates, ["a", "b"]);
            }
        }
    }
    for compatible in [
        "{}",
        "{",
        r#"{"name":null}"#,
        r#"{"name":""}"#,
        r#"{"name":".","version":"."}"#,
        r#"{"name":"b"}"#,
        r#"{"name":"b","version":""}"#,
        r#"{"name":"b","description":"\ud83d\ude00"}"#,
        r#"{"name":"b","description":"\\ud83d"}"#,
    ] {
        let mut inputs = base.clone();
        inputs
            .config
            .iter_mut()
            .find(|file| file.path == "b/package.json")
            .unwrap()
            .bytes = compatible.as_bytes().to_vec();
        assert_eq!(prepare(&inputs).candidates, ["a", "b"], "{compatible}");
    }
    let mut authored = base;
    authored
        .config
        .iter_mut()
        .find(|file| file.path == "package.json")
        .unwrap()
        .bytes = br#"{"name":"root  identity","workspaces":["a","b"]}"#.to_vec();
    assert_eq!(
        prepare(&authored).candidates,
        ["a", "b"],
        "authored-only manifest behavior is stock"
    );
}

#[test]
fn b02_recursion_limit_skips_only_the_affected_package() {
    let workspace = tempfile::tempdir().unwrap();
    let base = planner_inputs(&[
        ("package.json", r#"{"name":"root","workspaces":["a","b"]}"#),
        ("tsconfig.json", r#"{"include":["root.ts"]}"#),
        ("a/package.json", r#"{"name":"a"}"#),
        ("a/tsconfig.json", "{}"),
        ("b/package.json", r#"{"name":"b"}"#),
        ("b/tsconfig.json", "{}"),
    ]);
    let nested = format!("{}0{}", "[".repeat(140), "]".repeat(140));
    let deep = format!(r#"{{"name":"legacy","version":"2","metadata":{nested}}}"#);
    let error = serde_json::from_slice::<Value>(deep.as_bytes()).unwrap_err();
    assert_eq!(error.classify(), serde_json::error::Category::Syntax);
    assert!(
        error
            .to_string()
            .starts_with("recursion limit exceeded at line ")
    );
    let scripts = ["root.ts", "a/entry.ts", "b/entry.ts"].map(str::to_owned);
    // The fallback parser must retain its bound too, even when another incompatibility is
    // encountered before the nesting in the strict parse.
    for extra in [
        b"".as_slice(),
        b",\"author\":\"Jos\xe9\"",
        br#","description":"\ud83d""#,
    ] {
        let mut bytes = br#"{"name":"legacy","version":"2""#.to_vec();
        bytes.extend_from_slice(extra);
        bytes.extend_from_slice(format!(r#","metadata":{nested}}}"#).as_bytes());
        let mut inputs = base.clone();
        inputs
            .config
            .iter_mut()
            .find(|file| file.path == "b/package.json")
            .unwrap()
            .bytes = bytes;
        let (rules, project, references) = planner_authored(&inputs, workspace.path(), None);
        let plan = package_projects::prepare(
            &inputs,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &scripts,
                check: &mut || Ok(()),
            },
        )
        .unwrap();
        assert_eq!(plan.candidates, ["a"]);
        assert_eq!(plan.skipped.len(), 1);
        assert_eq!(plan.skipped[0].path, "b");
        assert_eq!(plan.skipped[0].reason, SkipReason::Config);
        assert_eq!(
            package_projects::owner(&plan.members, "b/entry.ts"),
            Some("b")
        );
    }
}

#[test]
fn n03_package_planning_cooperatively_stops_without_a_partial_plan() {
    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["a","b"]}"#),
        ("tsconfig.json", r#"{"include":["root.ts"]}"#),
        ("a/package.json", "{}"),
        (
            "a/tsconfig.json",
            r#"{"files":["entry.ts"],"references":[{"path":"./tsconfig.lib.json"}]}"#,
        ),
        ("a/tsconfig.lib.json", r#"{"files":["lib.ts"]}"#),
        ("b/package.json", "{}"),
        (
            "b/tsconfig.json",
            r#"{"extends":"../a/tsconfig.json","files":[]}"#,
        ),
    ]);
    let (rules, project, references) = planner_authored(&inputs, workspace.path(), None);
    let mut checks = 0;
    let expected = package_projects::prepare(
        &inputs,
        &rules,
        &project,
        &references,
        workspace.path(),
        "0.4.0",
        &mut package_projects::Preparation {
            scripts: &[],
            check: &mut || {
                checks += 1;
                Ok(())
            },
        },
    )
    .unwrap();
    assert_eq!(expected.candidates, ["a", "b"]);
    for stop in [1, checks / 2, checks - 1] {
        let token = super::run::SupersedeToken::default();
        let mut visited = 0;
        let error = package_projects::prepare(
            &inputs,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &[],
                check: &mut || {
                    visited += 1;
                    if visited == stop {
                        token.request();
                    }
                    anyhow::ensure!(!token.is_requested(), "cancelled: superseded");
                    Ok(())
                },
            },
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "cancelled: superseded");
        assert_eq!(
            visited, stop,
            "cancellation cannot become a package skip or continue work"
        );
        assert!(!token.started());
    }
}

#[test]
fn n03_preslot_supersession_keeps_the_existing_automatic_disposition() {
    use super::import::{ImportScheduler, SchedulerPhase};
    use super::run::{ProducerOwner, RunContext, RunRequest, SupersedeToken};
    struct NoImport;
    impl ImportScheduler for NoImport {
        fn phase(&self) -> SchedulerPhase {
            panic!("cancelled preparation must not query the scheduler")
        }
        fn state_version(&self) -> u64 {
            panic!("cancelled preparation must not query the scheduler")
        }
        fn wait_state_change(&self, _: u64, _: std::time::Duration) {
            panic!("cancelled preparation must not wait")
        }
        fn enqueue_generated_semantic_import(
            &self,
            _: &crate::store::requests::GeneratedImportOptions,
            _: uuid::Uuid,
        ) -> anyhow::Result<crate::store::requests::Request> {
            panic!("cancelled preparation must not enqueue")
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let store = crate::testing::retry_admission(|| {
        crate::store::Store::open_for_tests(&temp.path().join("state"), &workspace)
    });
    let owner = ProducerOwner::default();
    let token = SupersedeToken::default();
    assert_eq!(owner.supersede(&token), super::run::AutoCancel::NoAutoRun);
    let request = RunRequest::automatic(
        super::plan::PlanRequest {
            version: 1,
            producer: "scip-typescript".into(),
            trust_profile: TrustProfile::Restricted,
            limits: super::plan::LimitsRequest {
                timeout_secs: 1800,
                memory_mib: 8192,
            },
            executable: None,
            environment: Default::default(),
            settings: Default::default(),
        },
        "0".repeat(64),
        token.clone(),
    );
    let reply = owner
        .start_run(
            &RunContext {
                store: &store,
                scheduler: &NoImport,
                stub: None,
                resident: None,
            },
            &request,
        )
        .unwrap();
    assert_eq!(reply["state"], "cancelled");
    assert_eq!(reply["errorCode"], "cancelled: superseded");
    assert!(matches!(
        super::auto::run_ended(&reply, "basis"),
        super::auto::LaunchOutcome::Finished {
            run_id: None,
            outcome: super::auto::AutoOutcome::Superseded,
        }
    ));
    let (_, identity) = store.state_topology();
    let approval = super::approval::Approval {
        producer: request.plan.producer.clone(),
        trust_profile: request.plan.trust_profile,
        request: super::approval::ApprovalRequest {
            limits: request.plan.limits,
            executable: None,
            environment: super::detect::Environment {
                home: workspace.to_str().unwrap().into(),
                ..Default::default()
            },
        },
        template_sha256: "0".repeat(64),
        root_record_id: identity.record_id.clone(),
        root_inode: identity.inode,
        approved_at: 0,
    };
    assert_eq!(
        super::approval::run_request(&store, &approval, None, "basis", token.clone()).unwrap_err(),
        super::approval::Refusal::HeadMoved
    );
    let mut invalid = approval;
    invalid.producer = "not-a-producer".into();
    assert_eq!(
        super::approval::run_request(&store, &invalid, None, "basis", SupersedeToken::default())
            .unwrap_err(),
        super::approval::Refusal::Failed("invalid_request".into())
    );
    assert!(!token.started());
    assert!(owner.status().is_null());
    let (roots, identity) = store.state_topology();
    if let Some(state) = super::state::StateDir::existing(roots, identity).unwrap() {
        assert!(state.runs().unwrap().is_empty());
    }
}

#[test]
#[ignore = "manual package-planning-only timing; run under the approved serial lease"]
fn n03_package_planning_256_files_list_timing() {
    const TOTAL_SCRIPTS: usize = 10_000;
    const PACKAGES: usize = 256;
    let workspace = tempfile::tempdir().unwrap();
    let mut inputs = planner_inputs(&[
        (
            "package.json",
            r#"{"name":"root","workspaces":["packages/*"]}"#,
        ),
        ("tsconfig.json", r#"{"include":["root.ts"]}"#),
    ]);
    let mut scripts = vec!["root.ts".to_owned()];
    planner_file(workspace.path(), "root.ts", "export const root = 1;\n");
    for number in 0..PACKAGES {
        let member = format!("packages/p{number:03}");
        for (name, value) in [
            ("package.json", json!({"name":format!("p{number:03}")})),
            ("tsconfig.json", json!({"files":["entry.ts"]})),
        ] {
            let path = format!("{member}/{name}");
            let text = value.to_string();
            planner_file(workspace.path(), &path, &text);
            inputs.config.push(RootInput {
                path,
                bytes: text.into_bytes(),
            });
        }
        let count =
            (TOTAL_SCRIPTS - 1) / PACKAGES + usize::from(number < (TOTAL_SCRIPTS - 1) % PACKAGES);
        for file in 0..count {
            let name = if file == 0 {
                "entry.ts".to_owned()
            } else {
                format!("extra{file:02}.ts")
            };
            let path = format!("{member}/{name}");
            planner_file(workspace.path(), &path, "export const entry = 1;\n");
            scripts.push(path);
        }
    }
    assert_eq!(scripts.len(), TOTAL_SCRIPTS);
    assert_eq!(
        scripts
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        TOTAL_SCRIPTS
    );
    assert_eq!(inputs.config.len(), 2 + 2 * PACKAGES);
    for file in &inputs.config {
        c16_write(workspace.path(), file);
    }
    let (rules, project, references) = planner_authored(&inputs, workspace.path(), None);
    let mut preparation = package_projects::Preparation {
        scripts: &scripts,
        check: &mut || Ok(()),
    };
    let start = std::time::Instant::now();
    let plan = package_projects::prepare(
        &inputs,
        &rules,
        &project,
        &references,
        workspace.path(),
        "0.4.0",
        &mut preparation,
    )
    .unwrap();
    let elapsed = start.elapsed();
    println!(
        "N03_PACKAGE_PLANNING_256_FILES_LIST elapsed_seconds={:.6}",
        elapsed.as_secs_f64()
    );
    assert_eq!(plan.candidates.len(), 256);
    assert_eq!(plan.charged_configs.len(), 256);
    assert!(plan.skipped.is_empty());
    assert_eq!(plan.overlay.len(), 256);
}

#[test]
fn c03_table_configs_exclude_nonmember_configs() {
    let workspace = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", r#"{"include":["root.ts"]}"#),
        ("root.ts", "export const root = 1;\n"),
        ("packages/a/package.json", r#"{"name":"a"}"#),
        (
            "packages/a/tsconfig.json",
            r#"{"extends":"../../scripts/tsconfig.json","include":["src"]}"#,
        ),
        ("packages/a/src/index.ts", "export const member = 1;\n"),
        (
            "scripts/tsconfig.json",
            r#"{"compilerOptions":{"strict":true}}"#,
        ),
        ("scripts/check.ts", "export const check = true;\n"),
    ] {
        planner_file(workspace.path(), path, text);
    }
    let capture = crate::capture::Capture::admit(
        &crate::model::IndexOptions::new(workspace.path().to_owned()),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        &|_| {},
    )
    .unwrap();
    assert!(
        capture
            .files
            .iter()
            .any(|file| file.path == "scripts/check.ts")
    );
    let config = capture
        .admitted_inputs()
        .filter_map(|(path, bytes)| {
            let relative = path.strip_prefix(capture.physical_root()).ok()?.to_str()?;
            let bytes = bytes?;
            (relative.ends_with("package.json") || relative.ends_with("tsconfig.json")).then(|| {
                RootInput {
                    path: relative.into(),
                    bytes: bytes.to_vec(),
                }
            })
        })
        .collect();
    let inputs = RetainedInputs {
        config,
        dependencies: vec![],
    };
    assert!(
        inputs
            .config
            .iter()
            .any(|file| file.path == "scripts/tsconfig.json")
    );
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["packages/a"]);
    assert!(plan.skipped.is_empty());
    assert_eq!(plan.table().configs, ["packages/a/tsconfig.json"]);
    assert_eq!(
        plan.charged_configs,
        std::collections::BTreeSet::from(["packages/a/tsconfig.json".into()])
    );
}

#[test]
fn c21_workspace_declarations_and_unreadable_reporting() {
    for (declaration_path, declaration) in [
        (
            "package.json",
            r#"{"workspaces":["packages/**","!packages/excluded"]}"#,
        ),
        (
            "package.json",
            r#"{"workspaces":{"packages":["packages/**","!packages/excluded"]}}"#,
        ),
        (
            "pnpm-workspace.yaml",
            "packages:\n  - packages/**\n  - '!packages/excluded'\n",
        ),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let inputs = planner_inputs(&[
            ("tsconfig.json", "{}"),
            (declaration_path, declaration),
            ("packages/a/package.json", "{broken"),
            ("packages/a/tsconfig.json", "{}"),
            ("packages/a/nested/package.json", "{}"),
        ]);
        // A captured, unusable manifest is still an ownership boundary.
        let mut inputs = inputs;
        inputs.config.last_mut().unwrap().bytes = crate::skipped_config::PLACEHOLDER.to_vec();
        inputs.config.extend(
            planner_inputs(&[
                ("packages/a/nested/tsconfig.json", "{broken"),
                ("packages/excluded/package.json", "{}"),
                ("packages/excluded/tsconfig.json", "{}"),
                ("packages/no-manifest/tsconfig.json", "{}"),
            ])
            .config,
        );
        let plan = planner_prepare(&inputs, workspace.path());
        assert_eq!(plan.members, ["packages/a", "packages/a/nested"]);
        assert_eq!(plan.candidates, ["packages/a"]);
        assert_eq!(plan.skipped[0].reason, SkipReason::Config);
        assert_eq!(
            package_projects::owner(&plan.members, "packages/a/nested/src/index.ts"),
            Some("packages/a/nested")
        );
        assert_eq!(
            package_projects::owner(&plan.members, "packages/ab/index.ts"),
            None
        );
        assert!(plan.reason.is_none());
    }
    for (path, bytes) in [
        ("package.json", r#"{"workspaces":7}"#.to_owned()),
        ("package.json", "{broken".into()),
        ("pnpm-workspace.yaml", "packages: [\n".into()),
        ("pnpm-workspace.yaml", "packages:\n  - &anchor x\n".into()),
        (
            "package.json",
            json!({"workspaces": vec!["packages/*"; 257]}).to_string(),
        ),
        (
            "package.json",
            json!({"workspaces": ["a".repeat(513)]}).to_string(),
        ),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let inputs = planner_inputs(&[
            ("tsconfig.json", "{}"),
            (path, &bytes),
            ("packages/a/package.json", "{}"),
            ("packages/a/tsconfig.json", "{}"),
        ]);
        let plan = planner_prepare(&inputs, workspace.path());
        assert!(plan.members.is_empty(), "{path}: {bytes}");
        assert!(plan.candidates.is_empty());
        assert!(plan.reason.as_deref().unwrap().contains("cannot be read"));
        assert!(plan.charged_configs.is_empty());
    }
}

#[test]
fn c03_package_references_follow_listed_order_and_exact_eligibility() {
    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        (
            "tsconfig.json",
            r#"{"references":[{"path":"packages/a/tsconfig.build.json"}]}"#,
        ),
        ("packages/a/package.json", "{}"),
        ("packages/a/tsconfig.build.json", "{}"),
        (
            "packages/a/tsconfig.json",
            r#"{"references":[{"path":"./tsconfig.first.json"},{"path":"./tsconfig.second.json"},{"path":"../b"}]}"#,
        ),
        (
            "packages/a/tsconfig.first.json",
            r#"{"references":[{"path":"./tsconfig.json"},{"path":"./tsconfig.shared.json"}]}"#,
        ),
        ("packages/a/tsconfig.shared.json", "{}"),
        ("packages/a/tsconfig.second.json", "{broken"),
        ("packages/b/package.json", "{}"),
    ]);
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(
        plan.slots,
        ["packages/a"],
        "an authored sibling config must not exclude the own config"
    );
    assert_eq!(plan.skipped[0].reason, SkipReason::Config);
    assert_eq!(plan.charged_configs.len(), 4);
    assert!(!plan.charged_configs.contains("packages/b/tsconfig.json"));
    assert!(
        !plan
            .charged_configs
            .contains("packages/a/tsconfig.build.json")
    );
    let mut valid = inputs.clone();
    valid
        .config
        .iter_mut()
        .find(|file| file.path == "packages/a/tsconfig.second.json")
        .unwrap()
        .bytes =
        br#"{"references":[{"path":"./tsconfig.shared.json"},{"path":"./tsconfig.shared.json"}]}"#
            .to_vec();
    let plan = planner_prepare(&valid, workspace.path());
    assert_eq!(
        plan.candidates,
        ["packages/a"],
        "a reference to another member with no config is ignored"
    );
    assert_eq!(plan.charged_configs.len(), 4);
    for reference in [
        "../../scripts",
        "./tsconfig.absent.json",
        "../../../../outside",
        "/outside/tsconfig.json",
    ] {
        let mut invalid = valid.clone();
        invalid
            .config
            .iter_mut()
            .find(|file| file.path == "packages/a/tsconfig.json")
            .unwrap()
            .bytes = json!({"references":[{"path":"./tsconfig.first.json"},{"path":reference}]})
            .to_string()
            .into_bytes();
        let plan = planner_prepare(&invalid, workspace.path());
        assert_eq!(plan.skipped[0].reason, SkipReason::Reference, "{reference}");
        assert!(
            plan.charged_configs
                .contains("packages/a/tsconfig.shared.json"),
            "earlier references must be charged before the later failure"
        );
    }
    let mut authored_own = valid;
    authored_own
        .config
        .iter_mut()
        .find(|file| file.path == "tsconfig.json")
        .unwrap()
        .bytes = br#"{"references":[{"path":"packages/a"}]}"#.to_vec();
    // The authored traversal has a different policy: make its child valid and reference-free.
    authored_own
        .config
        .iter_mut()
        .find(|file| file.path == "packages/a/tsconfig.json")
        .unwrap()
        .bytes = b"{}".to_vec();
    assert!(
        planner_prepare(&authored_own, workspace.path())
            .slots
            .is_empty()
    );
}

#[test]
fn c16_package_entry_widening_stays_local_to_each_project() {
    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        (
            "packages/a/tsconfig.json",
            r#"{"files":["src/entry.ts"],"include":["types/**/*.d.ts"],"references":[{"path":"./tsconfig.child.json"}],"compilerOptions":{"baseUrl":"./config"}}"#,
        ),
        (
            "packages/a/tsconfig.child.json",
            r#"{"extends":"./tsconfig.json","files":[]}"#,
        ),
    ]);
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["packages/a"]);
    let parent: Value =
        serde_json::from_slice(planner_overlay(&plan, "packages/a/tsconfig.json")).unwrap();
    let child: Value =
        serde_json::from_slice(planner_overlay(&plan, "packages/a/tsconfig.child.json")).unwrap();
    assert_eq!(parent["include"], json!(["types/**/*.d.ts", "**/*"]));
    assert_eq!(parent["files"], json!(["src/entry.ts"]));
    assert_eq!(
        parent["references"],
        json!([{"path":"./tsconfig.child.json"}])
    );
    assert_eq!(parent["compilerOptions"]["baseUrl"], "./config");
    assert_eq!(
        child,
        json!({"extends":"./tsconfig.json","files":[],"include":["types/**/*.d.ts"]})
    );
}

#[test]
fn c15_package_presets_preserve_origin_layout_and_failures() {
    use std::os::unix::fs::symlink;
    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        ("packages/a/tsconfig.json", r#"{"extends":"preset"}"#),
        ("packages/b/package.json", "{}"),
        ("packages/b/tsconfig.json", r#"{"extends":"preset"}"#),
    ]);
    planner_file(
        workspace.path(),
        "packages/a/node_modules/preset/tsconfig.json",
        r#"{"compilerOptions":{"target":"es2020"}}"#,
    );
    planner_file(
        workspace.path(),
        "packages/b/node_modules/preset/tsconfig.json",
        r#"{"compilerOptions":{"target":"es2022"}}"#,
    );
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["packages/a", "packages/b"]);
    assert!(
        plan.replaces.is_empty(),
        "preset lookup must not rewrite captured configs"
    );
    assert_ne!(
        planner_overlay(&plan, "packages/a/node_modules/preset/tsconfig.json"),
        planner_overlay(&plan, "packages/b/node_modules/preset/tsconfig.json")
    );
    let frozen = plan.clone();
    planner_file(
        workspace.path(),
        "packages/a/node_modules/preset/tsconfig.json",
        "{}",
    );
    assert_eq!(plan, frozen);
    assert_ne!(
        planner_prepare(&inputs, workspace.path()).overlay,
        frozen.overlay
    );

    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        (
            "packages/a/tsconfig.json",
            r#"{"extends":"../../configs/tsconfig.json"}"#,
        ),
        ("configs/tsconfig.json", r#"{"extends":"preset/node"}"#),
    ]);
    planner_file(
        workspace.path(),
        "node_modules/preset/package.json",
        r#"{"exports":{"./node":"./configs/node.json"}}"#,
    );
    planner_file(
        workspace.path(),
        "node_modules/preset/configs/node.json",
        r#"{"compilerOptions":{"baseUrl":"./relative"}}"#,
    );
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["packages/a"]);
    assert!(
        !plan
            .table()
            .configs
            .contains(&"configs/tsconfig.json".into())
    );
    let forward: Value =
        serde_json::from_slice(planner_overlay(&plan, "node_modules/preset/node.json")).unwrap();
    assert_eq!(forward["extends"], "./configs/node.json");
    assert_eq!(
        planner_overlay(&plan, "node_modules/preset/configs/node.json"),
        br#"{"compilerOptions":{"baseUrl":"./relative"}}"#
    );

    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        (
            "packages/a/tsconfig.json",
            r#"{"extends":["preset","../../node_modules/preset/relative.json"]}"#,
        ),
    ]);
    let real = "node_modules/.pnpm/preset/node_modules/preset";
    planner_file(
        workspace.path(),
        &format!("{real}/tsconfig.json"),
        r#"{"extends":"dep","compilerOptions":{"baseUrl":"./npm-origin"}}"#,
    );
    planner_file(
        workspace.path(),
        &format!("{real}/relative.json"),
        r#"{"extends":"dep","compilerOptions":{"baseUrl":"./lexical-origin"}}"#,
    );
    planner_file(
        workspace.path(),
        "node_modules/.pnpm/preset/node_modules/dep/tsconfig.json",
        r#"{"compilerOptions":{"strict":true}}"#,
    );
    planner_file(
        workspace.path(),
        "node_modules/dep/tsconfig.json",
        r#"{"compilerOptions":{"strict":false}}"#,
    );
    symlink(
        ".pnpm/preset/node_modules/preset",
        workspace.path().join("node_modules/preset"),
    )
    .unwrap();
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["packages/a"]);
    let npm: Value =
        serde_json::from_slice(planner_overlay(&plan, &format!("{real}/tsconfig.json"))).unwrap();
    let lexical: Value =
        serde_json::from_slice(planner_overlay(&plan, "node_modules/preset/relative.json"))
            .unwrap();
    assert_eq!(npm["compilerOptions"]["baseUrl"], "./npm-origin");
    assert_eq!(lexical["compilerOptions"]["baseUrl"], "./lexical-origin");
    assert_eq!(
        planner_overlay(
            &plan,
            "node_modules/.pnpm/preset/node_modules/dep/tsconfig.json"
        ),
        br#"{"compilerOptions":{"strict":true}}"#
    );
    assert_eq!(
        planner_overlay(&plan, "node_modules/dep/tsconfig.json"),
        br#"{"compilerOptions":{"strict":false}}"#
    );
    assert_eq!(
        serde_json::from_slice::<Value>(planner_overlay(
            &plan,
            "node_modules/preset/tsconfig.json"
        ))
        .unwrap()["extends"],
        "../.pnpm/preset/node_modules/preset/tsconfig.json"
    );

    for kind in [
        "missing",
        "invalid-nearest",
        "outside-nearest",
        "foreign-nearest",
        "workspace",
        "missing-base",
        "cycle",
        "files",
        "probes",
        "bytes",
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut inputs = planner_inputs(&[
            ("package.json", r#"{"workspaces":["packages/*"]}"#),
            ("tsconfig.json", "{}"),
            ("packages/a/package.json", "{}"),
            ("packages/a/tsconfig.json", r#"{"extends":"preset"}"#),
        ]);
        let nearest = workspace.path().join("packages/a/node_modules/preset");
        match kind {
            "missing" => {}
            "invalid-nearest" => {
                planner_file(workspace.path(), "node_modules/preset/tsconfig.json", "{}");
                planner_file(
                    workspace.path(),
                    "packages/a/node_modules/preset/tsconfig.json",
                    "{broken",
                );
            }
            "outside-nearest" | "foreign-nearest" | "workspace" => {
                planner_file(workspace.path(), "node_modules/preset/tsconfig.json", "{}");
                let target = if kind == "workspace" {
                    planner_file(workspace.path(), "packages/preset/tsconfig.json", "{}");
                    inputs
                        .config
                        .extend(planner_inputs(&[("packages/preset/package.json", "{}")]).config);
                    workspace.path().join("packages/preset")
                } else if kind == "foreign-nearest" {
                    planner_file(
                        workspace.path(),
                        "foreign/node_modules/preset/tsconfig.json",
                        "{}",
                    );
                    inputs.config.extend(
                        planner_inputs(&[("foreign/tsconfig.json", r#"{"extends":"preset"}"#)])
                            .config,
                    );
                    inputs
                        .config
                        .iter_mut()
                        .find(|file| file.path == "packages/a/tsconfig.json")
                        .unwrap()
                        .bytes =
                        br#"{"extends":["../../foreign/tsconfig.json","preset"]}"#.to_vec();
                    workspace.path().join("foreign/node_modules/preset")
                } else {
                    planner_file(outside.path(), "tsconfig.json", "{}");
                    outside.path().to_owned()
                };
                fs::create_dir_all(nearest.parent().unwrap()).unwrap();
                symlink(target, &nearest).unwrap();
            }
            "missing-base" => {
                inputs.config.last_mut().unwrap().bytes =
                    br#"{"extends":"../../missing/tsconfig.json"}"#.to_vec()
            }
            "cycle" => planner_file(
                workspace.path(),
                "packages/a/node_modules/preset/tsconfig.json",
                r#"{"extends":"./tsconfig.json"}"#,
            ),
            "files" => {
                for number in 0..17 {
                    let path = if number == 0 {
                        "tsconfig.json".into()
                    } else {
                        format!("{number}.json")
                    };
                    let text = if number == 16 {
                        "{}".into()
                    } else {
                        json!({"extends":format!("./{}.json",number+1)}).to_string()
                    };
                    planner_file(
                        workspace.path(),
                        &format!("packages/a/node_modules/preset/{path}"),
                        &text,
                    );
                }
            }
            "probes" => {
                let paths: Vec<_> = (0..257).map(|n| format!("./absent-{n}.json")).collect();
                planner_file(
                    workspace.path(),
                    "packages/a/node_modules/preset/package.json",
                    &json!({"exports":{".":paths}}).to_string(),
                );
            }
            "bytes" => planner_file(
                workspace.path(),
                "packages/a/node_modules/preset/tsconfig.json",
                &" ".repeat(tsconfig::MAX_FILE_BYTES as usize + 1),
            ),
            _ => unreachable!(),
        }
        let plan = planner_prepare(&inputs, workspace.path());
        assert!(plan.candidates.is_empty(), "{kind}: {plan:?}");
        assert!(plan.overlay.is_empty(), "{kind}");
        assert_eq!(plan.skipped.len(), 1, "{kind}");
        let expected = match kind {
            "missing-base" => SkipReason::Config,
            "files" | "probes" | "bytes" => SkipReason::Limit,
            _ => SkipReason::Preset,
        };
        assert_eq!(
            plan.skipped[0].reason, expected,
            "{kind}: {:?}",
            plan.skipped
        );
    }
}

#[test]
fn overlay_conflict_keeps_prior_entries() {
    let file = |path: &str, bytes: &[u8]| RootInput {
        path: path.into(),
        bytes: bytes.to_vec(),
    };
    let mut accepted = BTreeMap::new();
    package_projects::adopt_overlay(
        &mut accepted,
        &[file("node_modules/preset/tsconfig.json", b"{}")],
        32,
    )
    .unwrap();
    let before = accepted.clone();
    package_projects::adopt_overlay(
        &mut accepted,
        &[file("node_modules/preset/tsconfig.json", b"{}")],
        32,
    )
    .unwrap();
    assert_eq!(accepted, before);
    let error = package_projects::adopt_overlay(
        &mut accepted,
        &[
            file("node_modules/new/tsconfig.json", b"{}"),
            file("node_modules/preset/tsconfig.json", b"[]"),
        ],
        32,
    )
    .unwrap_err();
    assert_eq!(error.reason, SkipReason::Preset);
    assert_eq!(accepted, before, "the entire later package must roll back");
    let error = package_projects::adopt_overlay(
        &mut accepted,
        &[file("node_modules/new/tsconfig.json", &[b' '; 32])],
        32,
    )
    .unwrap_err();
    assert_eq!(error.reason, SkipReason::Limit);
    assert_eq!(accepted, before);
    assert_eq!(package_projects::MAX_OVERLAY_BYTES, 16 * 1024 * 1024);
}

#[test]
fn c18_slots_config_budget_and_merged_skip_report() {
    let workspace = tempfile::tempdir().unwrap();
    let mut inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
    ]);
    for number in 0..257 {
        inputs.config.push(RootInput {
            path: format!("packages/p{number:03}/package.json"),
            bytes: b"{}".to_vec(),
        });
        inputs.config.push(RootInput {
            path: format!("packages/p{number:03}/tsconfig.json"),
            bytes: if number == 0 {
                b"{broken".to_vec()
            } else {
                b"{}".to_vec()
            },
        });
    }
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.slots.len(), 256);
    assert_eq!(plan.candidates.len(), 255);
    assert!(!plan.slots.contains(&"packages/p256".into()));
    assert_eq!(
        plan.skipped
            .iter()
            .map(|skip| skip.reason)
            .collect::<Vec<_>>(),
        [SkipReason::Config, SkipReason::Limit]
    );
    assert_eq!(plan.charged_configs.len(), 256);
    assert_eq!(plan.skipped_configs.len(), 1);
    assert_eq!(plan.table().configs_left, 255);
    assert!(!plan.charged_configs.contains("packages/p256/tsconfig.json"));

    let mut bounded = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        ("packages/b/package.json", "{}"),
        ("packages/b/tsconfig.json", "{}"),
    ]);
    let refs: Vec<_> = (0..256)
        .map(|n| json!({"path":format!("./tsconfig.{n:03}.json")}))
        .collect();
    bounded.config.push(RootInput {
        path: "packages/a/tsconfig.json".into(),
        bytes: json!({"references":refs}).to_string().into_bytes(),
    });
    for number in 0..256 {
        bounded.config.push(RootInput {
            path: format!("packages/a/tsconfig.{number:03}.json"),
            bytes: b"{}".to_vec(),
        });
    }
    let plan = planner_prepare(&bounded, workspace.path());
    assert!(plan.candidates.is_empty());
    assert_eq!(plan.charged_configs.len(), 256);
    assert!(
        !plan
            .charged_configs
            .contains("packages/a/tsconfig.255.json")
    );
    assert!(!plan.charged_configs.contains("packages/b/tsconfig.json"));
    assert_eq!(plan.table().configs_left, 0);
    assert!(
        plan.skipped
            .iter()
            .all(|skip| skip.reason == SkipReason::Limit)
    );

    let mut all_skipped = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
    ]);
    for number in 0..21 {
        all_skipped.config.push(RootInput {
            path: format!("packages/p{number:02}/package.json"),
            bytes: b"{}".to_vec(),
        });
        all_skipped.config.push(RootInput {
            path: format!("packages/p{number:02}/tsconfig.json"),
            bytes: b"{broken".to_vec(),
        });
    }
    let plan = planner_prepare(&all_skipped, workspace.path());
    assert!(plan.candidates.is_empty());
    let summary = plan.summary(None);
    assert_eq!(summary.configs, 21);
    assert_eq!(summary.skip_totals[&SkipReason::Config], 21);
    assert_eq!(summary.skipped.len(), 20);
    assert_eq!(summary.skipped.last().unwrap().path, "packages/p19");
    assert_eq!(plan.setting_value()["skipTotals"]["config"], 21);
    let report = Report {
        version: 1,
        authored: AuthoredOutcome::Documents,
        tried: 1,
        configs: 2,
        nothing_to_add: 0,
        ran: vec![],
        skipped: vec![("packages/z".into(), SkipReason::Preset, "é".repeat(300))],
    };
    let merged = plan.summary(Some(&report));
    assert_eq!(merged.skip_totals[&SkipReason::Preset], 1);
    assert_eq!(merged.configs, 23);
    let empty = package_projects::Plan::default().summary(Some(&report));
    assert_eq!(empty.skipped[0].detail.chars().count(), 200);
}

#[test]
fn c15_later_package_conflict_is_transactional_and_equal_presets_coalesce() {
    use std::os::unix::fs::symlink;
    let workspace = tempfile::tempdir().unwrap();
    let mut inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        ("packages/a/tsconfig.json", r#"{"extends":"preset"}"#),
        ("packages/b/package.json", "{}"),
        ("packages/b/tsconfig.json", r#"{"extends":"preset"}"#),
    ]);
    planner_file(
        workspace.path(),
        "node_modules/.pnpm/preset/node_modules/preset/tsconfig.json",
        r#"{"extends":"dep"}"#,
    );
    planner_file(
        workspace.path(),
        "node_modules/.pnpm/preset/node_modules/dep/tsconfig.json",
        r#"{"compilerOptions":{"strict":true}}"#,
    );
    planner_file(
        workspace.path(),
        "node_modules/dep/tsconfig.json",
        r#"{"compilerOptions":{"strict":false}}"#,
    );
    symlink(
        ".pnpm/preset/node_modules/preset",
        workspace.path().join("node_modules/preset"),
    )
    .unwrap();
    let coalesced = planner_prepare(&inputs, workspace.path());
    assert_eq!(coalesced.candidates, ["packages/a", "packages/b"]);
    assert_eq!(coalesced.overlay.len(), 3);
    let mut earlier = inputs.clone();
    earlier
        .config
        .retain(|file| file.path != "packages/b/tsconfig.json");
    let earlier = planner_prepare(&earlier, workspace.path());
    assert_eq!(earlier.overlay, coalesced.overlay);
    inputs
        .config
        .iter_mut()
        .find(|file| file.path == "packages/b/tsconfig.json")
        .unwrap()
        .bytes = br#"{"extends":"../../node_modules/preset/tsconfig.json"}"#.to_vec();
    let conflict = planner_prepare(&inputs, workspace.path());
    assert_eq!(conflict.candidates, ["packages/a"]);
    assert_eq!(conflict.skipped[0].path, "packages/b");
    assert_eq!(conflict.skipped[0].reason, SkipReason::Preset);
    assert_eq!(conflict.overlay, earlier.overlay);
    assert_eq!(conflict.table().configs_left, 255);
}

#[test]
fn c15_captured_bases_reached_from_presets_and_export_fallback() {
    let workspace = tempfile::tempdir().unwrap();
    let mut inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        ("packages/a/tsconfig.json", r#"{"extends":"preset"}"#),
        ("configs/tsconfig.json", r#"{"extends":"dep"}"#),
    ]);
    planner_file(
        workspace.path(),
        "node_modules/preset/tsconfig.json",
        r#"{"extends":"../../configs/tsconfig.json"}"#,
    );
    planner_file(
        workspace.path(),
        "node_modules/dep/tsconfig.json",
        r#"{"compilerOptions":{"strict":true}}"#,
    );
    // The nearest package exists but exports no config for the requested name. Like #1986,
    // this passes outward rather than trying its unexported file.
    planner_file(
        workspace.path(),
        "packages/a/node_modules/preset/package.json",
        r#"{"exports":{"./other":"./other.json"}}"#,
    );
    planner_file(
        workspace.path(),
        "packages/a/node_modules/preset/tsconfig.json",
        "{broken",
    );
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["packages/a"]);
    assert_eq!(plan.charged_configs.len(), 1);
    assert_eq!(plan.table().configs, ["packages/a/tsconfig.json"]);
    assert_eq!(plan.overlay.len(), 2);
    assert_eq!(
        planner_overlay(&plan, "node_modules/preset/tsconfig.json"),
        br#"{"extends":"../../configs/tsconfig.json"}"#
    );
    inputs
        .config
        .iter_mut()
        .find(|file| file.path == "configs/tsconfig.json")
        .unwrap()
        .bytes = br#"{"extends":"preset"}"#.to_vec();
    let cycle = planner_prepare(&inputs, workspace.path());
    assert_eq!(cycle.skipped[0].reason, SkipReason::Config);
    assert!(cycle.overlay.is_empty());
    inputs
        .config
        .retain(|file| file.path != "configs/tsconfig.json");
    let missing = planner_prepare(&inputs, workspace.path());
    assert_eq!(missing.skipped[0].reason, SkipReason::Config);
}

struct PlannerSource(RetainedInputs);

impl super::worktree::RetainedSource for PlannerSource {
    fn each_document(
        &self,
        visit: &mut dyn FnMut(&str, Vec<u8>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        visit("root.ts", b"export const root = 1;\n".to_vec())?;
        visit("root.js", b"export const root = 1;\n".to_vec())
    }

    fn components(&self) -> anyhow::Result<(Vec<Value>, Vec<Value>)> {
        let present = |files: &[RootInput]| {
            files.iter().map(|file| json!({
            "path": file.path, "type": "present", "bytes": hex::encode(&file.bytes), "byteLength": file.bytes.len(),
        })).collect()
        };
        Ok((present(&self.0.config), present(&self.0.dependencies)))
    }
}

fn planner_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut result = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                result.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    result
}

#[test]
fn c08_no_candidate_planning_preserves_stock_materialization_and_command() {
    use super::detect::{self, Declared, Environment};
    use std::os::unix::fs::{PermissionsExt, symlink};
    let toolchain = tempfile::tempdir().unwrap();
    let launcher = toolchain
        .path()
        .join("node_modules/@sourcegraph/scip-typescript/dist/src/main.js");
    planner_file(
        toolchain.path(),
        "node_modules/@sourcegraph/scip-typescript/package.json",
        r#"{"name":"@sourcegraph/scip-typescript","version":"0.4.0"}"#,
    );
    planner_file(
        toolchain.path(),
        "node_modules/@sourcegraph/scip-typescript/dist/src/main.js",
        "// not executed\n",
    );
    fs::create_dir(toolchain.path().join("bin")).unwrap();
    symlink(&launcher, toolchain.path().join("bin/scip-typescript")).unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    // Detection reads the native magic and hash only; this fixture must never be executed.
    fs::write(
        toolchain.path().join("bin/node"),
        [0x7f, b'E', b'L', b'F', 0, 0, 0, 0],
    )
    .unwrap();
    fs::set_permissions(
        toolchain.path().join("bin/node"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let declared = Declared::new(&Environment {
        path: toolchain.path().join("bin").to_str().unwrap().into(),
        home: toolchain.path().join("home").to_str().unwrap().into(),
        ..Environment::default()
    })
    .unwrap();
    let target = Target::Real(ProducerName::ScipTypescript);
    let pin = target.pin().unwrap();
    let resolution = detect::resolve_base(target, &pin, &declared, None, None).unwrap();
    assert_eq!(resolution.verification.observed, "0.4.0");
    let row = profiles::row(target, TrustProfile::Trusted).unwrap();
    for case in [
        "typescript",
        "javascript",
        "widening",
        "preset",
        "generated",
        "explicit-generated",
        "missing-preset",
        "all-skipped",
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let mut inputs = planner_inputs(&[("package.json", r#"{"workspaces":["packages/*"]}"#)]);
        let config = match case {
            "typescript" | "all-skipped" => Some(("tsconfig.json", r#"{"include":["root.ts"]}"#)),
            "javascript" => Some(("jsconfig.json", r#"{"include":["root.js"]}"#)),
            "widening" => Some(("tsconfig.json", r#"{"files":["root.ts"]}"#)),
            "explicit-generated" => Some(("tsconfig.json", r#"{"files":["root.ts"]}"#)),
            "missing-preset" => Some(("tsconfig.json", r#"{"extends":"missing"}"#)),
            "preset" => {
                planner_file(
                    workspace.path(),
                    "node_modules/preset/tsconfig.json",
                    r#"{"compilerOptions":{"strict":true}}"#,
                );
                Some(("tsconfig.json", r#"{"extends":"preset"}"#))
            }
            "generated" => None,
            _ => unreachable!(),
        };
        if let Some((path, text)) = config {
            inputs.config.extend(planner_inputs(&[(path, text)]).config);
        }
        if matches!(
            case,
            "all-skipped" | "generated" | "explicit-generated" | "missing-preset"
        ) {
            inputs.config.extend(
                planner_inputs(&[
                    ("packages/a/package.json", "{}"),
                    ("packages/a/tsconfig.json", r#"{"extends":"missing"}"#),
                ])
                .config,
            );
        }
        let choice =
            (case == "explicit-generated").then_some(super::settings::TsProject::Generated);
        let (rules, project, references) = planner_authored(&inputs, workspace.path(), choice);
        let baseline_rules = rules.clone();
        let baseline_command = profiles::command(
            &row,
            &resolution,
            &declared,
            None,
            &pin,
            &rules,
            "/run",
            1024,
        );
        let baseline_layout = super::worktree::layout(&inputs, &rules);
        let source = PlannerSource(inputs.clone());
        let baseline = tempfile::tempdir().unwrap();
        let after = tempfile::tempdir().unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        super::worktree::materialize(&source, &rules, baseline.path(), &cancel).unwrap();
        let plan = package_projects::prepare(
            &inputs,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &[],
                check: &mut || Ok(()),
            },
        )
        .unwrap();
        assert!(plan.candidates.is_empty(), "{case}");
        assert!(plan.overlay.is_empty(), "{case}");
        assert_eq!(rules, baseline_rules, "{case}");
        assert_eq!(
            super::worktree::layout(&inputs, &rules),
            baseline_layout,
            "{case}"
        );
        assert_eq!(
            profiles::command(
                &row,
                &resolution,
                &declared,
                None,
                &pin,
                &rules,
                "/run",
                1024
            ),
            baseline_command,
            "{case}"
        );
        super::worktree::materialize(&source, &rules, after.path(), &cancel).unwrap();
        assert_eq!(
            planner_tree(&after.path().join("worktree")),
            planner_tree(&baseline.path().join("worktree")),
            "{case}"
        );
        if case == "all-skipped" {
            assert_eq!(plan.skipped[0].reason, SkipReason::Preset);
        }
    }
}

#[test]
fn v2_report_protocol_and_retained_counts() {
    let fixture: Value = serde_json::from_str(LINK_REPORTS).unwrap();
    let report: v2::Report =
        serde_json::from_value(fixture["reports"]["v2-active"].clone()).unwrap();
    assert_eq!(
        fixture["countUnit"],
        json!(["project", "folder", "text", "mode"])
    );
    let mut decisions = BTreeMap::new();
    for decision in fixture["retainedDecisions"].as_array().unwrap() {
        if decision["retained"] == false {
            continue;
        }
        let text = |field: &str| decision[field].as_str().unwrap().to_owned();
        let key = (text("project"), text("folder"), text("text"), text("mode"));
        let outcome = text("outcome");
        if let Some(previous) = decisions.insert(key, outcome.clone()) {
            assert_eq!(
                previous, outcome,
                "a decision cannot be both bound and refused"
            );
        }
    }
    let mut bound = 0;
    let mut refused = BTreeMap::new();
    for ((_, folder, text, _), outcome) in decisions {
        if outcome == "bound" {
            bound += 1;
        } else {
            let reason: v2::RefusalReason = serde_json::from_value(json!(outcome)).unwrap();
            *refused.entry((reason, text, folder)).or_insert(0) += 1;
        }
    }
    let refused: Vec<_> = refused
        .into_iter()
        .map(|((reason, text, folder), count)| (reason, text, folder, count))
        .collect();
    assert_eq!(report.links.bound, bound);
    assert_eq!(report.links.refused, refused);
    assert_eq!(
        report.links.refused_totals,
        BTreeMap::from([
            (v2::RefusalReason::Imports, 3),
            (v2::RefusalReason::OtherPackageMiss, 1),
        ])
    );
    assert_eq!(report.links.projects_without, 1);
    assert_eq!(report.links.without_links, ["packages/a"]);
    assert_sorted_unique(&report.links.refused);
    assert_sorted_unique(&report.links.relied_on);
    assert_sorted_unique(&report.links.without_links);
    assert_eq!(
        report.links.relied_on,
        vec![
            ("packages/b/.ts".into(), v2::PathKind::File),
            ("packages/b/index.web".into(), v2::PathKind::Folder),
            ("packages/b/x_types.gen".into(), v2::PathKind::File),
            ("packages/b/x_types.gen".into(), v2::PathKind::Folder),
        ]
    );
    for (path, _) in &report.links.relied_on {
        assert!(!path.split('/').any(|part| part == "node_modules"));
    }
}

#[test]
fn v2_complete_identity_and_limit_report_fixtures() {
    let fixture: Value = serde_json::from_str(LINK_REPORTS).unwrap();
    for (name, rejected) in [
        ("v2-identity", v2::Rejection::Identity),
        ("v2-limit", v2::Rejection::Limit),
    ] {
        let report: v2::Report = serde_json::from_value(fixture["reports"][name].clone()).unwrap();
        assert_eq!(report.authored, AuthoredOutcome::Documents, "{name}");
        assert_eq!(report.links.rejected, Some(rejected), "{name}");
        assert_eq!(fixture["completeRejections"][name]["exit"], 0, "{name}");
        assert_eq!(
            fixture["completeRejections"][name]["repeatWithoutLinks"],
            true
        );
        match rejected {
            v2::Rejection::Identity => {
                assert_eq!(report.tried, 0);
                assert_eq!(report.configs, 0);
                assert_eq!(report.nothing_to_add, 0);
                assert!(report.ran.is_empty());
                assert!(report.skipped.is_empty());
                assert!(report.links.without_links.is_empty());
                assert_eq!(fixture["completeRejections"][name]["beforePackages"], true);
            }
            v2::Rejection::Limit => {
                assert!(report.links.relied_on.is_empty());
                assert_eq!(fixture["completeRejections"][name]["emptyReliedOn"], true);
            }
        }
    }
    let fixture: Value = serde_json::from_str(LINK_REJECTIONS).unwrap();
    assert_eq!(fixture["limits"]["reliedOn"]["maximum"], json!(262_144));
    assert_eq!(fixture["limits"]["reliedOn"]["at"], "admit");
    assert_eq!(fixture["limits"]["reliedOn"]["above"], "completeRejection");
    assert_eq!(fixture["limits"]["reliedOn"]["reason"], "limit");
    assert_eq!(fixture["limits"]["refusedDisplay"], 20);
    for name in ["fatal", "incompleteReport", "malformedTable"] {
        assert_eq!(
            fixture["consumerOutcomes"][name]["repeatWithoutLinks"],
            false
        );
    }
    assert_eq!(fixture["consumerOutcomes"]["malformedTable"]["exit"], 2);
    assert_eq!(
        fixture["consumerOutcomes"]["malformedTable"]["output"],
        false
    );
    assert_eq!(
        fixture["consumerOutcomes"]["failedReliedOn"]["repeatWithoutLinks"],
        true
    );
    assert_eq!(
        fixture["consumerOutcomes"]["failedReliedOn"]["summaryReason"],
        "reliedOn"
    );
}

fn changed_fixture(mut value: Value, case: &Value) -> Value {
    let pointer = case["remove"]
        .as_str()
        .or_else(|| case["pointer"].as_str())
        .unwrap();
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    let key = key.replace("~1", "/").replace("~0", "~");
    let fields = value.pointer_mut(parent).unwrap().as_object_mut().unwrap();
    if case.get("remove").is_some() {
        assert!(fields.remove(&key).is_some());
    } else {
        fields.insert(key, case["value"].clone());
    }
    value
}

#[test]
fn v2_rejection_fixtures_separate_shape_from_consumer_admission() {
    let tables: Value = serde_json::from_str(LINK_TABLES).unwrap();
    let reports: Value = serde_json::from_str(LINK_REPORTS).unwrap();
    let fixture: Value = serde_json::from_str(LINK_REJECTIONS).unwrap();
    // Correctly typed bad versions, paths and ordering still need consumer admission.
    for case in fixture["table"].as_array().unwrap() {
        let value = changed_fixture(tables["tables"]["v2-active"].clone(), case);
        assert_eq!(
            serde_json::from_value::<v2::Table>(value).is_ok(),
            case["deserializes"].as_bool().unwrap(),
            "table: {}",
            case["id"]
        );
    }
    for case in fixture["report"].as_array().unwrap() {
        let value = changed_fixture(reports["reports"]["v2-active"].clone(), case);
        assert_eq!(
            serde_json::from_value::<v2::Report>(value).is_ok(),
            case["deserializes"].as_bool().unwrap(),
            "report: {}",
            case["id"]
        );
    }
    for value in fixture["reasons"]["driver"].as_array().unwrap() {
        let reason: v2::RefusalReason = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(reason).unwrap(), *value);
    }
    for value in fixture["reasons"]["rejected"].as_array().unwrap() {
        let reason: v2::Rejection = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(reason).unwrap(), *value);
    }
    for scope in ["plan", "pair", "driver", "rejected"] {
        let reasons = fixture["reasons"][scope].as_array().unwrap();
        let unique: std::collections::BTreeSet<_> = reasons
            .iter()
            .map(|reason| reason.as_str().unwrap())
            .collect();
        assert_eq!(unique.len(), reasons.len(), "{scope}");
    }
}

#[test]
fn nonmember_config_and_schema_9_contract_fixture() {
    let fixture: Value = serde_json::from_str(LINK_TABLES).unwrap();
    let files: BTreeMap<String, String> = serde_json::from_value(fixture["files"].clone()).unwrap();
    let table: v2::Table = serde_json::from_value(fixture["tables"]["v2-active"].clone()).unwrap();
    assert!(files.contains_key("scripts/tsconfig.json"));
    assert!(
        !table
            .configs
            .iter()
            .any(|path| path == "scripts/tsconfig.json")
    );
    let root: Value = serde_json::from_str(&files["tsconfig.json"]).unwrap();
    assert_eq!(
        root["references"],
        json!([{"path": "scripts/tsconfig.json"}])
    );
    for config in &table.configs {
        assert!(files.contains_key(config), "{config}");
        assert!(
            table
                .members
                .iter()
                .any(|member| config.starts_with(&format!("{member}/")))
        );
    }
    assert_eq!(files[".yarnrc.yml"], "nodeLinker: node-modules\n");
    assert!(files["yarn.lock"].starts_with("__metadata:\n  version: 9\n"));
    assert!(files["yarn.lock"].contains("\"@acme/b@workspace:*, @acme/b@workspace:packages/b\":"));
    let member: Value = serde_json::from_str(&files["packages/b/package.json"]).unwrap();
    assert_eq!(member["name"], "@acme/b");
    assert!(files.contains_key(&format!("packages/b/{}", member["types"].as_str().unwrap())));
}

#[test]
fn workspace_links_approved_amendment_is_preserved() {
    let amendment =
        include_str!("../../docs/amendments/producer-provisioning/1978-workspace-links.md");
    // The approved text is the quoted part. The header above it may change, for example its version.
    let approved = &amendment[amendment.find("\n\n>").unwrap() + 2..];
    assert_eq!(
        hex::encode(Sha256::digest(approved)),
        "ba9174cb08d3cf682c80d30e85a0336567d5e181ae731166ce2657b858ce8c5d"
    );
}

#[test]
fn plugin_disk_rewrite_limit_is_documented() {
    let amendment =
        include_str!("../../docs/amendments/producer-provisioning/1978-workspace-links.md");
    assert!(amendment.contains(
        "A Yarn plugin or an install script can change the installed packages without a trace in the lockfile."
    ));
    assert!(
        amendment.contains("Trellis doesn't detect that, and plugins don't turn this feature off.")
    );
}

#[test]
fn unused_links_full_batch_cost_is_documented() {
    let amendment =
        include_str!("../../docs/amendments/producer-provisioning/1978-workspace-links.md");
    assert!(amendment.contains("A run with links is always a full batch run."));
    assert!(amendment.contains("even if the links bring no new target"));
    assert!(amendment.contains(
        "An import counts once per project, importing folder, full import text and resolution mode."
    ));
}

#[test]
fn c10_only_selected_captured_projects_enable_packages() {
    let workspace = tempfile::tempdir().unwrap();
    let inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("jsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        ("packages/a/tsconfig.json", "{}"),
    ]);
    assert_eq!(
        planner_prepare(&inputs, workspace.path()).candidates,
        ["packages/a"]
    );
    let (rules, project, references) = planner_authored(
        &inputs,
        workspace.path(),
        Some(super::settings::TsProject::Generated),
    );
    assert!(
        package_projects::prepare(
            &inputs,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &[],
                check: &mut || Ok(())
            },
        )
        .unwrap()
        .candidates
        .is_empty()
    );
    let (rules, project, references) = planner_authored(&inputs, workspace.path(), None);
    let wrong_version = package_projects::prepare(
        &inputs,
        &rules,
        &project,
        &references,
        workspace.path(),
        "0.5.0",
        &mut package_projects::Preparation {
            scripts: &[],
            check: &mut || Ok(()),
        },
    )
    .unwrap();
    assert!(wrong_version.candidates.is_empty());
    assert!(wrong_version.reason.unwrap().contains("0.4.0"));
    let mut fallback = inputs;
    fallback.config.push(RootInput {
        path: "tsconfig.json".into(),
        bytes: br#"{"extends":"missing"}"#.to_vec(),
    });
    let (rules, project, references) = planner_authored(&fallback, workspace.path(), None);
    assert_eq!(project.value, "generated");
    assert!(
        package_projects::prepare(
            &fallback,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &[],
                check: &mut || Ok(())
            },
        )
        .unwrap()
        .candidates
        .is_empty()
    );
}

struct CrossMemberFixture {
    name: &'static str,
    inputs: RetainedInputs,
    sources: Vec<RootInput>,
    parent: String,
    child: String,
    preserved_include: &'static str,
}

impl super::worktree::RetainedSource for CrossMemberFixture {
    fn each_document(
        &self,
        visit: &mut dyn FnMut(&str, Vec<u8>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        for file in &self.sources {
            visit(&file.path, file.bytes.clone())?;
        }
        Ok(())
    }

    fn components(&self) -> anyhow::Result<(Vec<Value>, Vec<Value>)> {
        super::worktree::RetainedSource::components(&PlannerSource(self.inputs.clone()))
    }
}

fn cross_member_fixtures() -> Vec<CrossMemberFixture> {
    [
        (
            "nested",
            "packages/a",
            "packages/a/nested",
            "../tsconfig.json",
            "nested/types/**/*.d.ts",
            "../nested/types/**/*.d.ts",
        ),
        (
            "child-first",
            "packages/z-parent",
            "packages/a-child",
            "../z-parent/tsconfig.json",
            "../a-child/types/**/*.d.ts",
            "../z-parent/../a-child/types/**/*.d.ts",
        ),
    ]
    .into_iter()
    .map(
        |(name, parent, child, extends, include, preserved_include)| {
            let mut inputs = planner_inputs(&[
                ("package.json", r#"{"workspaces":["packages/**"]}"#),
                ("tsconfig.json", r#"{"include":["root.ts"]}"#),
            ]);
            inputs.config.extend([
                RootInput {
                    path: format!("{parent}/package.json"),
                    bytes: b"{}".to_vec(),
                },
                RootInput {
                    path: format!("{child}/package.json"),
                    bytes: b"{}".to_vec(),
                },
                RootInput {
                    path: format!("{parent}/tsconfig.json"),
                    bytes: json!({
                        "files": ["entry.ts"],
                        "include": [include],
                        "compilerOptions": {
                            "baseUrl": "./config",
                            "paths": {"@shared/*": ["../shared/*"]}
                        }
                    })
                    .to_string()
                    .into_bytes(),
                },
                RootInput {
                    path: format!("{child}/tsconfig.json"),
                    bytes: json!({"extends": extends, "files": []})
                        .to_string()
                        .into_bytes(),
                },
            ]);
            let sources = [
                ("root.ts".into(), "export const root = 1;\n"),
                (format!("{parent}/entry.ts"), "export const entry = 1;\n"),
                (
                    format!("{parent}/src/extra.ts"),
                    "export const parentExtra = 1;\n",
                ),
                (
                    format!("{child}/types/public.d.ts"),
                    "export interface Public { value: string; }\n",
                ),
                (format!("{child}/src/extra.ts"), "export const extra = 1;\n"),
                (
                    format!("{parent}/config/origin.ts"),
                    "export const origin = 1;\n",
                ),
                (
                    format!("{parent}/shared/value.ts"),
                    "export interface Shared { value: string; }\n",
                ),
            ]
            .into_iter()
            .map(|(path, text)| RootInput {
                path,
                bytes: text.as_bytes().to_vec(),
            })
            .collect();
            CrossMemberFixture {
                name,
                inputs,
                sources,
                parent: parent.into(),
                child: child.into(),
                preserved_include,
            }
        },
    )
    .collect()
}

#[test]
fn c16_nested_member_inherits_package_entry_widening() {
    for fixture in cross_member_fixtures() {
        let workspace = tempfile::tempdir().unwrap();
        let plan = planner_prepare(&fixture.inputs, workspace.path());
        assert_eq!(plan.candidates.len(), 2, "{}", fixture.name);
        assert!(plan.skipped.is_empty(), "{}", fixture.name);
        assert_eq!(plan.charged_configs.len(), 2);
        assert!(plan.skipped_configs.is_empty());
        assert_eq!(plan.table().configs_left, 256);
        let child_path = format!("{}/tsconfig.json", fixture.child);
        assert!(
            plan.overlay.iter().any(|file| file.entry.to == child_path),
            "PLANNER_1_PROTECTIVE_REPLACEMENT_REQUIRED: {}",
            fixture.name
        );
        assert_eq!(plan.replaces.len(), 2);
        let child: Value = serde_json::from_slice(planner_overlay(&plan, &child_path)).unwrap();
        let original = fixture
            .inputs
            .config
            .iter()
            .find(|file| file.path == child_path)
            .unwrap();
        let mut expected: Value = serde_json::from_slice(&original.bytes).unwrap();
        expected["include"] = json!([fixture.preserved_include]);
        assert_eq!(
            child, expected,
            "relative options must still originate at the base"
        );
        let parent: Value = serde_json::from_slice(planner_overlay(
            &plan,
            &format!("{}/tsconfig.json", fixture.parent),
        ))
        .unwrap();
        assert!(
            parent["include"]
                .as_array()
                .unwrap()
                .iter()
                .any(|pattern| pattern == "**/*")
        );
        assert_eq!(parent["files"], json!(["entry.ts"]));
        let mut reordered = fixture.inputs.clone();
        reordered.config.reverse();
        reordered.dependencies.reverse();
        assert_eq!(plan, planner_prepare(&reordered, workspace.path()));
    }
}

#[test]
fn c16_cross_member_preservation_work_bound_keeps_prior_package() {
    let workspace = tempfile::tempdir().unwrap();
    let mut fixture = cross_member_fixtures().pop().unwrap();
    fixture
        .inputs
        .config
        .iter_mut()
        .find(|file| file.path == format!("{}/tsconfig.json", fixture.child))
        .unwrap()
        .bytes = br#"{"extends":"../../bases/tsconfig.00.json","files":[]}"#.to_vec();
    for number in 0..tsconfig::MAX_PROBES {
        let extends = if number + 1 == tsconfig::MAX_PROBES {
            "../packages/z-parent/tsconfig.json".to_owned()
        } else {
            format!("./tsconfig.{:02}.json", number + 1)
        };
        fixture.inputs.config.push(RootInput {
            path: format!("bases/tsconfig.{number:02}.json"),
            bytes: json!({"extends": extends}).to_string().into_bytes(),
        });
    }
    let plan = planner_prepare(&fixture.inputs, workspace.path());
    assert_eq!(plan.candidates, [fixture.child]);
    assert_eq!(plan.skipped.len(), 1);
    assert_eq!(plan.skipped[0].path, fixture.parent);
    assert_eq!(plan.skipped[0].reason, SkipReason::Limit);
    assert!(
        plan.overlay.is_empty(),
        "the rejected widening and tentative protections must not leak"
    );
    assert!(plan.replaces.is_empty());
    assert_eq!(
        plan.charged_configs.len(),
        2,
        "captured bases are not attempted package projects"
    );
    assert_eq!(plan.skipped_configs.len(), 1);
    assert_eq!(plan.table().configs_left, 255);
    assert_eq!(plan.summary(None).skip_totals[&SkipReason::Limit], 1);
}

#[test]
fn n01_captured_chain_and_repeats_do_not_charge_installed_preset_files() {
    let workspace = tempfile::tempdir().unwrap();
    let mut fixture = cross_member_fixtures().pop().unwrap();
    fixture
        .inputs
        .config
        .iter_mut()
        .find(|file| file.path == format!("{}/tsconfig.json", fixture.child))
        .unwrap()
        .bytes = br#"{"extends":"../../bases/tsconfig.00.json","files":[]}"#.to_vec();
    for number in 0..24 {
        let extends = if number == 23 {
            "../packages/z-parent/tsconfig.json".to_owned()
        } else {
            format!("./tsconfig.{:02}.json", number + 1)
        };
        fixture.inputs.config.push(RootInput {
            path: format!("bases/tsconfig.{number:02}.json"),
            bytes: json!({"extends": extends}).to_string().into_bytes(),
        });
    }
    let plan = planner_prepare(&fixture.inputs, workspace.path());
    assert_eq!(
        plan.candidates,
        [fixture.child.clone(), fixture.parent.clone()]
    );
    assert!(plan.skipped.is_empty());
    assert_eq!(plan.charged_configs.len(), 2);
    let child: Value = serde_json::from_slice(planner_overlay(
        &plan,
        &format!("{}/tsconfig.json", fixture.child),
    ))
    .unwrap();
    assert_eq!(child["extends"], "../../bases/tsconfig.00.json");
    let includes = child["include"].as_array().unwrap();
    assert_eq!(includes.len(), 1);
    assert!(includes[0].as_str().unwrap().ends_with("types/**/*.d.ts"));
    let parent: Value = serde_json::from_slice(planner_overlay(
        &plan,
        &format!("{}/tsconfig.json", fixture.parent),
    ))
    .unwrap();
    assert_eq!(
        parent["compilerOptions"],
        json!({"baseUrl":"./config","paths":{"@shared/*":["../shared/*"]}})
    );
    assert!(
        parent["include"]
            .as_array()
            .unwrap()
            .contains(&json!("**/*"))
    );

    let mut inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["a"]}"#),
        ("tsconfig.json", r#"{"include":["root.ts"]}"#),
        ("a/package.json", r#"{"name":"a"}"#),
        (
            "a/tsconfig.base.json",
            r#"{"compilerOptions":{"strict":true}}"#,
        ),
    ]);
    planner_file(
        workspace.path(),
        "a/node_modules/preset/tsconfig.json",
        r#"{"compilerOptions":{"baseUrl":"./origin"}}"#,
    );
    let extends: Vec<_> = (0..24)
        .flat_map(|_| ["./tsconfig.base.json", "preset/tsconfig.json"])
        .collect();
    inputs.config.push(RootInput {
        path: "a/tsconfig.json".into(),
        bytes: json!({"files":["entry.ts"],"extends":extends})
            .to_string()
            .into_bytes(),
    });
    let plan = planner_prepare(&inputs, workspace.path());
    assert_eq!(plan.candidates, ["a"]);
    assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
    let config: Value = serde_json::from_slice(planner_overlay(&plan, "a/tsconfig.json")).unwrap();
    assert_eq!(config["include"], json!(["**/*"]));

    // The actual installed-file bound is still sixteen, excluding captured bases and repeats.
    for number in 0..16 {
        let value = if number == 15 {
            json!({"compilerOptions":{"strict":true}})
        } else {
            json!({"extends": format!("./{:02}.json", number + 1)})
        };
        planner_file(
            workspace.path(),
            &format!("a/node_modules/chain/{number:02}.json"),
            &value.to_string(),
        );
    }
    inputs
        .config
        .iter_mut()
        .find(|file| file.path == "a/tsconfig.json")
        .unwrap()
        .bytes = br#"{"extends":"chain/00.json","files":["entry.ts"]}"#.to_vec();
    assert_eq!(planner_prepare(&inputs, workspace.path()).candidates, ["a"]);
    planner_file(
        workspace.path(),
        "a/node_modules/chain/15.json",
        r#"{"extends":"./16.json"}"#,
    );
    planner_file(workspace.path(), "a/node_modules/chain/16.json", "{}");
    let limited = planner_prepare(&inputs, workspace.path());
    assert!(limited.candidates.is_empty());
    assert_eq!(limited.skipped[0].reason, SkipReason::Limit);
    assert!(limited.overlay.is_empty());
}

#[test]
fn c15_forward_alias_collision_rejects_package_without_clobbering() {
    let workspace = tempfile::tempdir().unwrap();
    let mut inputs = planner_inputs(&[
        ("package.json", r#"{"workspaces":["packages/*"]}"#),
        ("tsconfig.json", "{}"),
        ("packages/a/package.json", "{}"),
        (
            "packages/a/tsconfig.json",
            r#"{"files":["entry.ts"],"include":[]}"#,
        ),
        ("packages/b/package.json", "{}"),
        ("packages/b/tsconfig.json", "{}"),
    ]);
    let mut earlier = inputs.clone();
    earlier
        .config
        .retain(|file| file.path != "packages/b/tsconfig.json");
    let earlier = planner_prepare(&earlier, workspace.path());
    assert_eq!(earlier.candidates, ["packages/a"]);
    assert!(!earlier.overlay.is_empty());
    planner_file(
        workspace.path(),
        "packages/b/node_modules/preset/one.json",
        r#"{"compilerOptions":{"strict":true}}"#,
    );
    planner_file(
        workspace.path(),
        "packages/b/node_modules/preset/two.json",
        r#"{"compilerOptions":{"strict":false}}"#,
    );
    for specifiers in [
        ["preset/node", "preset/node.json", "preset/node"],
        ["preset/node.json", "preset/node", "preset/node.json"],
    ] {
        inputs
            .config
            .iter_mut()
            .find(|file| file.path == "packages/b/tsconfig.json")
            .unwrap()
            .bytes = json!({"extends": specifiers}).to_string().into_bytes();
        planner_file(
            workspace.path(),
            "packages/b/node_modules/preset/package.json",
            r#"{"exports":{"./node":"./one.json","./node.json":"./two.json"}}"#,
        );
        let conflict = planner_prepare(&inputs, workspace.path());
        assert_eq!(
            conflict.candidates,
            ["packages/a"],
            "PLANNER_2_CONFLICTING_ALIAS_REJECTED: distinct forward payloads must not clobber"
        );
        assert_eq!(conflict.skipped.len(), 1);
        assert_eq!(conflict.skipped[0].path, "packages/b");
        assert_eq!(conflict.skipped[0].reason, SkipReason::Preset);
        assert_eq!(conflict.overlay, earlier.overlay);
        assert_eq!(conflict.replaces, earlier.replaces);
        assert_eq!(conflict.charged_configs.len(), 2);
        assert_eq!(conflict.skipped_configs.len(), 1);
        assert_eq!(conflict.table().configs_left, 255);

        planner_file(
            workspace.path(),
            "packages/b/node_modules/preset/package.json",
            r#"{"exports":{"./node":"./one.json","./node.json":"./one.json"}}"#,
        );
        let equal = planner_prepare(&inputs, workspace.path());
        assert_eq!(equal.candidates, ["packages/a", "packages/b"]);
        assert!(equal.skipped.is_empty());
        assert_eq!(equal.table().configs_left, 256);
        assert_eq!(equal.overlay.len(), earlier.overlay.len() + 2);
        assert_eq!(
            serde_json::from_slice::<Value>(planner_overlay(
                &equal,
                "packages/b/node_modules/preset/node.json"
            ))
            .unwrap(),
            json!({"extends":"./one.json"})
        );
        assert_eq!(
            planner_overlay(&equal, "packages/b/node_modules/preset/one.json"),
            br#"{"compilerOptions":{"strict":true}}"#
        );
        assert!(
            !equal
                .overlay
                .iter()
                .any(|file| file.entry.to.ends_with("/two.json"))
        );
        for file in &earlier.overlay {
            assert!(
                equal.overlay.contains(file),
                "equal/repeated forwards must preserve prior input"
            );
        }
    }
}

fn run_complete_package_overlay_oracle(required: bool) {
    use super::detect::{self, Declared, Environment, UnavailableKind};
    let environment = Environment::from_process().expect("valid producer environment declaration");
    let declared = Declared::new(&environment).expect("valid declared producer paths");
    let target = Target::Real(ProducerName::ScipTypescript);
    let pin = target.pin().expect("existing scip-typescript pin");
    assert_eq!(pin.version, "0.4.0");
    let resolution = match detect::resolve_base(target, &pin, &declared, None, None) {
        Ok(resolution) => resolution,
        Err(error) if !required && error.1 == UnavailableKind::Missing => {
            println!("SKIP producer_unavailable: scip-typescript: {error}");
            return;
        }
        Err(error) => {
            panic!("complete package-overlay oracle requires the pinned producer: {error}")
        }
    };
    assert_eq!(resolution.verification.observed, "0.4.0");
    let package = detect::scip_typescript_package(&resolution.launcher)
        .expect("verified scip-typescript package directory");
    let node = resolution.node.expect("verified native Node prerequisite");
    assert_eq!(fs::canonicalize(&node.path).unwrap(), node.path);
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    fs::create_dir(&home).unwrap();
    let row = profiles::row(target, TrustProfile::Trusted).unwrap();
    let mut cases = Vec::new();
    for fixture in cross_member_fixtures() {
        let workspace = tempfile::tempdir().unwrap();
        let (rules, project, references) =
            planner_authored(&fixture.inputs, workspace.path(), None);
        let authored_before = rules.clone();
        let retained_before = fixture.inputs.clone();
        let plan = package_projects::prepare(
            &fixture.inputs,
            &rules,
            &project,
            &references,
            workspace.path(),
            "0.4.0",
            &mut package_projects::Preparation {
                scripts: &[],
                check: &mut || Ok(()),
            },
        )
        .unwrap();
        assert_eq!(plan.candidates.len(), 2);
        assert!(plan.skipped.is_empty());
        assert_eq!(rules, authored_before);
        assert_eq!(fixture.inputs, retained_before);
        let child_config = format!("{}/tsconfig.json", fixture.child);
        for name in ["original", "widened", "prepared"] {
            let run = scratch.path().join(fixture.name).join(name);
            fs::create_dir_all(&run).unwrap();
            let original_rules = profiles::rules(&row);
            let selected_rules = if name == "original" {
                &original_rules
            } else {
                &rules
            };
            super::worktree::materialize(
                &fixture,
                selected_rules,
                &run,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            let view = run.join("worktree");
            let authored_files = planner_tree(&view);
            if name != "original" {
                for file in &plan.overlay {
                    if name != "widened" || file.entry.to != child_config {
                        c16_write(
                            &view,
                            &RootInput {
                                path: file.entry.to.clone(),
                                bytes: file.bytes.clone(),
                            },
                        );
                    }
                }
            }
            for (path, bytes) in authored_files {
                if !plan.replaces.contains(&path) {
                    assert_eq!(
                        fs::read(view.join(path)).unwrap(),
                        bytes,
                        "unreplaced authored bytes must not change"
                    );
                }
            }
        }
        cases.push(json!({
            "name": fixture.name,
            "parentConfig": format!("{}/tsconfig.json", fixture.parent),
            "childConfig": child_config,
            "entry": format!("{}/entry.ts", fixture.parent),
            "types": format!("{}/types/public.d.ts", fixture.child),
            "leak": if fixture.name == "nested" { format!("{}/src/extra.ts", fixture.child) } else { format!("{}/src/extra.ts", fixture.parent) },
            "entryExtra": format!("{}/src/extra.ts", fixture.parent),
            "origin": fixture.parent,
        }));
    }
    fs::write(
        scratch.path().join("complete-overlay-cases.json"),
        serde_json::to_vec(&cases).unwrap(),
    )
    .unwrap();
    let output = Command::new(&node.path)
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/scip-typescript-packages/inheritance-oracle.cjs"),
        )
        .arg(package)
        .arg(scratch.path())
        .arg("--complete-package-overlay")
        .current_dir(scratch.path())
        .env("PATH", &environment.path)
        .env("HOME", &home)
        .env_remove("TRELLIS_SEARCH_MODEL")
        .env_remove("TRELLIS_SEARCH_BACKEND")
        .env_remove("TRELLIS_INDEX_DIAGNOSTICS")
        .output()
        .expect("execute complete package-overlay TypeScript oracle");
    println!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "complete package-overlay oracle failed ({:?}):\n{}\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = std::str::from_utf8(&output.stdout).expect("oracle stdout is UTF-8");
    let result: Value =
        serde_json::from_str(stdout.lines().last().expect("complete oracle result")).unwrap();
    assert_eq!(result["marker"], "PLANNER_1_COMPLETE_OVERLAY_ROOTS_MATCH");
    assert_eq!(result["executed"], 2);
    assert_eq!(result["producer"], "0.4.0");
    assert_eq!(result["typescript"], "5.9.3");
}

#[test]
fn c16_complete_package_overlay_typescript_oracle() {
    run_complete_package_overlay_oracle(false);
}

#[test]
#[ignore = "strict real-producer evidence: requires scip-typescript 0.4.0 and TypeScript 5.9.3"]
fn c16_complete_package_overlay_typescript_oracle_strict() {
    run_complete_package_overlay_oracle(true);
}
