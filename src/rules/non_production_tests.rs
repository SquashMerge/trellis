//! #1268: `production = false` layers and the reserved rule `$non_production`.
use super::access::NON_PRODUCTION;
use super::access_tests::{check, rows, snapshot};
use super::*;
use crate::references::Snapshot;

/// Two authored apps: `combine-web` under `app/web`, and `combined`, whose spike layer is
/// `production = false`. `spike/tools/` is a directory with an index module.
const APPS: &str = "version=1\n[apps.combine-web]\nroots=['app/web']\n[apps.combined]\nroots=['spike','core']\n[layers.web]\napp='combine-web'\norder=1\npaths=['app/web/**']\n[layers.core]\napp='combined'\norder=1\npaths=['core/**']\n[layers.spike]\napp='combined'\ndisplay='hidden'\nproduction=false\norder=0\npaths=['spike/**']\n";

/// The files of [`combined`].
const FILES: &[(&str, &str)] = &[
    ("spike/helper.ts", "export function helper() {}\n"),
    ("spike/b.ts", "export const b = 1;\n"),
    (
        "spike/a.ts",
        "import { b } from './b';\nimport { core } from '../core/core';\nexport const a = b + core;\n",
    ),
    ("spike/tools/index.ts", "export const tool = 1;\n"),
    ("core/core.ts", "export const core = 1;\n"),
    (
        "app/web/src/main.ts",
        "import { helper } from '../../../spike/helper';\nexport function main() { helper(); }\n",
    ),
    (
        "app/web/src/dir.ts",
        "import { tool } from '../../../spike/tools';\nexport const t = tool;\n",
    ),
    (
        "app/web/src/main.test.ts",
        "import { helper } from '../../../spike/helper';\nhelper();\n",
    ),
    (
        "app/web/src/plain.ts",
        "import { core } from '../../../core/core';\nexport const p = core;\n",
    ),
];

fn combined() -> Snapshot {
    snapshot(FILES)
}

fn instance<'a>(data: &'a Value, rule: &str, source: &str) -> &'a Value {
    data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == rule && row["target"]["path"] == source)
        .unwrap_or_else(|| panic!("no {rule} row from {source}: {data}"))
}

fn owned(rows: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    rows.iter()
        .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
        .collect()
}

/// The located error of an invalid `text`: its kind, line and message.
fn invalid(text: &str) -> (String, usize, String) {
    let error = parse(text).err().expect("expected invalid rules");
    let d = diagnostic(&error).unwrap();
    (
        d["kind"].as_str().unwrap().to_owned(),
        d["line"].as_u64().unwrap() as usize,
        d["message"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn a_production_reference_from_another_app_into_the_layer_deviates() {
    // Acceptance 1: app/web/src/main.ts (app combine-web) imports spike/helper, in a
    // `production = false` layer of app combined.
    let data = check(APPS, &combined());
    let row = instance(&data, NON_PRODUCTION, "app/web/src/main.ts");
    assert_eq!(row["destination"]["path"], "spike/helper.ts");
    assert_eq!(row["status"], "deviates");
    assert_eq!(row["sourceLayer"], "web");
    assert_eq!(row["destinationLayer"], "spike");
    assert_eq!(row["unresolved"], json!([]));
    assert_eq!(row["evidence"].as_array().unwrap().len(), 1, "{row}");
    // `$layers` keeps the #783 ruling-4 verdict for the cross-app pair beside it.
    let layers = instance(&data, "$layers", "app/web/src/main.ts");
    assert_eq!(layers["status"], "unknown");
    assert_eq!(layers["unresolved"], json!(["cross_app"]));
    // The deviation counts under the source's app.
    let web = data["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["name"] == "combine-web")
        .unwrap();
    assert_eq!(web["counts"]["deviates"], 2, "{web}");
}

#[test]
fn a_directory_import_of_the_layer_from_another_app_deviates() {
    // Acceptance 2: `../../../spike/tools` resolves to the directory's index module.
    let data = check(APPS, &combined());
    let row = instance(&data, NON_PRODUCTION, "app/web/src/dir.ts");
    assert_eq!(row["destination"]["path"], "spike/tools/index.ts");
    assert_eq!(row["status"], "deviates");
    assert_eq!(
        instance(&data, "$layers", "app/web/src/dir.ts")["unresolved"],
        json!(["cross_app"])
    );
}

#[test]
fn a_source_in_a_production_false_layer_is_not_evaluated() {
    // Acceptance 3: spike/a.ts -> spike/b.ts gives no instance, nor does a reference from
    // one `production = false` layer into another.
    let text = format!(
        "{APPS}[layers.lab]\napp='combined'\nproduction=false\norder=0\npaths=['lab/**']\n"
    );
    let mut files = vec![(
        "lab/x.ts",
        "import { helper } from '../spike/helper';\nexport const x = helper;\n",
    )];
    files.extend_from_slice(FILES);
    let data = check(&text, &snapshot(&files));
    assert_eq!(
        rows(&data, "instances", NON_PRODUCTION),
        owned(&[
            ("app/web/src/dir.ts", "spike/tools/index.ts", "deviates"),
            ("app/web/src/main.ts", "spike/helper.ts", "deviates"),
        ])
    );
    // The spike's own outgoing references are still checked by `$layers`.
    let layers = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == "$layers"
                && row["target"]["path"] == "spike/a.ts"
                && row["destination"]["path"] == "core/core.ts"
        })
        .unwrap();
    assert_eq!(layers["status"], "conforms");
}

#[test]
fn a_test_site_into_the_layer_is_test_only() {
    // Acceptance 4.
    let data = check(APPS, &combined());
    assert_eq!(
        rows(&data, "testOnly", NON_PRODUCTION),
        owned(&[("app/web/src/main.test.ts", "spike/helper.ts", "deviates")])
    );
    let test = data["testOnly"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == NON_PRODUCTION)
        .unwrap();
    assert_eq!(test["unresolved"], json!(["test_only"]));
    assert!(
        !rows(&data, "instances", NON_PRODUCTION)
            .iter()
            .any(|(source, _, _)| source == "app/web/src/main.test.ts")
    );
}

#[test]
fn layers_verdicts_are_unchanged_by_production_false() {
    // Acceptance 5: the same file without `production = false` has the same `$layers` rows
    // and no `$non_production` rows.
    let without = APPS.replace("production=false\n", "");
    let snapshot = combined();
    let with = check(APPS, &snapshot);
    let plain = check(&without, &snapshot);
    for field in ["instances", "testOnly"] {
        let layers = |data: &Value| -> Vec<Value> {
            data[field]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["rule"] != NON_PRODUCTION)
                .cloned()
                .collect()
        };
        assert_eq!(layers(&with), layers(&plain), "{field}");
        assert!(rows(&plain, field, NON_PRODUCTION).is_empty());
    }
    assert_eq!(with["unassigned"], plain["unassigned"]);
    assert_eq!(
        with["counts"]["deviates"].as_u64().unwrap(),
        plain["counts"]["deviates"].as_u64().unwrap() + 2
    );
    // It is an access rule: its one limitation says what it did not judge.
    assert!(
        with["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l.as_str().unwrap().starts_with("Access rules: ")),
        "{}",
        with["limitations"]
    );
}

#[test]
fn an_unassigned_source_and_a_same_app_source_deviate_and_an_unresolved_one_does_not() {
    let data = check(
        APPS,
        &snapshot(&[
            ("spike/helper.ts", "export function helper() {}\n"),
            // Same app as the spike, in an ordered production layer.
            (
                "core/core.ts",
                "import { helper } from '../spike/helper';\nexport const c = helper;\n",
            ),
            // No layer.
            (
                "tools/run.ts",
                "import { helper } from '../spike/helper';\nexport const r = helper;\n",
            ),
            // Unresolved: no proved destination.
            (
                "app/web/src/gone.ts",
                "import { gone } from '../../../spike/gone';\nexport const g = gone;\n",
            ),
        ]),
    );
    assert_eq!(
        rows(&data, "instances", NON_PRODUCTION),
        owned(&[
            ("core/core.ts", "spike/helper.ts", "deviates"),
            ("tools/run.ts", "spike/helper.ts", "deviates"),
        ])
    );
}

#[test]
fn a_file_pair_exception_names_non_production() {
    let text = format!(
        "{APPS}[[exceptions]]\nrule='$non_production'\ntarget={{language='typescript',path='app/web/src/main.ts'}}\ndestination={{language='typescript',path='spike/helper.ts'}}\nreason='Reviewed: moves out of the spike next sprint.'\n"
    );
    let data = check(&text, &combined());
    let row = instance(&data, NON_PRODUCTION, "app/web/src/main.ts");
    assert_eq!(row["status"], "deviates");
    assert_eq!(row["excepted"], true);
    assert_eq!(
        row["exceptionReason"],
        "Reviewed: moves out of the spike next sprint."
    );
    assert_eq!(
        instance(&data, NON_PRODUCTION, "app/web/src/dir.ts")["excepted"],
        false
    );
    // Without a `production = false` layer there is no such rule to except.
    let without = text.replace("production=false\n", "");
    let (kind, _, message) = invalid(&without);
    assert_eq!(
        (kind.as_str(), message.as_str()),
        ("reference", "unknown exception rule")
    );
}

#[test]
fn each_invalid_production_key_is_a_located_error() {
    let layer = |body: &str| format!("version=1\n[layers.a]\norder=1\npaths=['a/**']\n{body}");
    // A non-boolean.
    for value in ["'false'", "0", "[false]"] {
        let (kind, line, _) = invalid(&format!(
            "version=1\n[layers.spike]\norder=0\nproduction={value}\npaths=['spike/**']\n"
        ));
        assert_eq!((kind.as_str(), line), ("schema", 4), "{value}");
    }
    // On a shared layer.
    let (kind, line, message) = invalid(&layer(
        "[layers.spike]\nshared=true\nproduction=false\npaths=['spike/**']\n",
    ));
    assert_eq!((kind.as_str(), line), ("schema", 7));
    assert!(message.contains("shared"), "{message}");
    // On a layer with only external selectors.
    let (kind, line, message) = invalid(&layer(
        "[layers.spike]\norder=2\nproduction=false\nexternal=[{language='rust',package='std',stdlib=true}]\n",
    ));
    assert_eq!((kind.as_str(), line), ("schema", 7));
    assert!(message.contains("paths"), "{message}");
    // Fine: with order and display, with external beside paths, `production = true` on a
    // shared layer, and the key absent.
    for body in [
        "[layers.spike]\norder=0\ndisplay='expanded'\nproduction=false\npaths=['spike/**']\n",
        "[layers.spike]\norder=0\nproduction=false\npaths=['spike/**']\nexternal=[{language='rust',package='std',stdlib=true}]\n",
        "[layers.spike]\nshared=true\nproduction=true\npaths=['spike/**']\n",
        "[layers.spike]\nshared=true\npaths=['spike/**']\n",
    ] {
        parse(&layer(body)).unwrap_or_else(|e| panic!("{body}: {e}"));
    }
}

#[test]
fn the_rules_diff_keys_non_production_by_rule_source_and_destination() {
    use super::diff::DiffSide;
    let base = check(
        APPS,
        &snapshot(&[
            ("spike/helper.ts", "export function helper() {}\n"),
            ("app/web/src/main.ts", "export function main() {}\n"),
            ("core/core.ts", "export const core = 1;\n"),
        ]),
    );
    let head = check(
        APPS,
        &snapshot(&[
            ("spike/helper.ts", "export function helper() {}\n"),
            ("core/core.ts", "export const core = 1;\n"),
            (
                "app/web/src/main.ts",
                "import { helper } from '../../../spike/helper';\nexport function main() { helper(); }\n",
            ),
        ]),
    );
    let standing = BTreeMap::new();
    let side = |check| DiffSide {
        check,
        standing: &standing,
        workspace: None,
        guards: None,
        explain: true,
    };
    let diff = super::diff(side(&base), side(&head), &mut || Ok(())).unwrap();
    let new: Vec<_> = diff["new"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["rule"].clone(),
                row["source"]["path"].clone(),
                row["destination"].clone(),
            )
        })
        .collect();
    assert_eq!(
        new,
        vec![(
            json!(NON_PRODUCTION),
            json!("app/web/src/main.ts"),
            json!({"language":"typescript","path":"spike/helper.ts"})
        )],
        "{diff}"
    );
    // Fixed the other way round.
    let fixed = super::diff(side(&head), side(&base), &mut || Ok(())).unwrap();
    assert_eq!(fixed["fixed"].as_array().unwrap().len(), 1, "{fixed}");
    assert_eq!(fixed["fixed"][0]["rule"], NON_PRODUCTION);
}

#[test]
fn files_of_a_production_false_layer_are_assigned_beside_unassigned_forbid() {
    // #1267 with #1268: a `production = false` layer assigns its files, so none is a
    // `$unassigned` instance; a production file in no layer still is, and its reference into
    // the spike is a `$non_production` deviation too.
    let text = APPS.replace(
        "version=1\n",
        "version=1\n[layer_policy]\nunassigned='forbid'\n",
    );
    let data = check(
        &text,
        &snapshot(&[
            ("spike/helper.ts", "export function helper() {}\n"),
            ("spike/b.ts", "export const b = 1;\n"),
            ("core/core.ts", "export const core = 1;\n"),
            ("app/web/src/main.ts", "export const m = 1;\n"),
            (
                "tools/run.ts",
                "import { helper } from '../spike/helper';\nexport const r = helper;\n",
            ),
        ]),
    );
    let unassigned: Vec<&str> = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$unassigned")
        .map(|row| row["target"]["path"].as_str().unwrap())
        .collect();
    assert_eq!(unassigned, vec!["tools/run.ts"], "{data}");
    assert_eq!(
        rows(&data, "instances", NON_PRODUCTION),
        owned(&[("tools/run.ts", "spike/helper.ts", "deviates")])
    );
}
