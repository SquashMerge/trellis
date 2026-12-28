use super::package_projects::v2;
use super::package_projects::{AuthoredOutcome, Overlay, Report, SkipReason, Table};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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
            "bound": 0, "refused": [], "projectsWithout": 0,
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
        include_bytes!("../../docs/amendments/producer-provisioning/1978-workspace-links.md");
    assert_eq!(
        hex::encode(Sha256::digest(amendment)),
        "2ecef8d8d45b6e0437ac611f5542d5dc3b1b644d3d44eaec9f8c758c973e71b5"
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
