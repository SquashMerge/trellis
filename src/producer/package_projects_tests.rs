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
