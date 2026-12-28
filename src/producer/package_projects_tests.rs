use super::package_projects::{AuthoredOutcome, Overlay, Report, SkipReason, Table};
use super::profiles::{self, Rules, Target};
use super::tsconfig;
use super::worktree::{RetainedInputs, RootInput};
use super::{ProducerName, TrustProfile};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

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
