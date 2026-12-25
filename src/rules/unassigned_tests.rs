//! #1267: `[layer_policy] unassigned = "forbid"` makes each production file in no layer one
//! deviating `$unassigned` instance.
use super::access_tests::{check, check_paths, snapshot};
use super::diff::{DiffSide, diff};
use super::*;

const LAYERED: &str = "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n[layers.app]\norder = 1\npaths = [\"src/app/**\"]\n";

/// The paths of the `$unassigned` rows of `field`, in row order.
fn unassigned(data: &Value, field: &str) -> Vec<String> {
    data[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$unassigned")
        .map(|row| row["target"]["path"].as_str().unwrap().to_owned())
        .collect()
}

/// Acceptance 1: a new production file in no layer, with no references at all, deviates under
/// `forbid` and passes without it.
#[test]
fn an_unreferenced_production_file_in_no_layer_deviates_only_under_forbid() {
    let snapshot = snapshot(&[
        ("src/app/main.py", "def main():\n    pass\n"),
        ("src/new.py", "def lonely():\n    pass\n"),
    ]);
    let data = check(LAYERED, &snapshot);
    assert_eq!(unassigned(&data, "instances"), ["src/new.py"], "{data}");
    assert_eq!(data["counts"]["deviates"], 1, "{data}");
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "$unassigned")
        .unwrap();
    let module = snapshot
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/new.py")
        .unwrap()
        .declarations
        .iter()
        .find(|d| d.kind == "module" && d.ancestors.is_empty())
        .unwrap();
    assert_eq!(row["target"], identity(module));
    assert!(row["destination"].is_null());
    assert!(row["sourceLayer"].is_null() && row["destinationLayer"].is_null());
    assert_eq!(row["status"], "deviates");
    assert_eq!(row["excepted"], false);
    assert_eq!(row["referenceCount"], 0);
    assert_eq!(row["unresolved"], json!([]));
    assert_eq!(row["evidence"], json!([native_evidence(module)]));
    // The informational catalog is unchanged.
    assert_eq!(data["unassignedFileCount"], 1);
    // Explain selects it by rule and target, with no destination.
    let explained = explain(
        data.clone(),
        "$unassigned",
        &row["target"],
        None,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(explained["instances"], json!([row]));
    assert_eq!(explained["counts"]["deviates"], 1);
    for policy in ["", "[layer_policy]\nunassigned = \"allow\"\n"] {
        let text =
            format!("version = 1\n{policy}[layers.app]\norder = 1\npaths = [\"src/app/**\"]\n");
        let data = check(&text, &snapshot);
        assert!(unassigned(&data, "instances").is_empty(), "{data}");
        assert_eq!(data["counts"]["deviates"], 0, "{data}");
        assert_eq!(data["unassignedFileCount"], 1, "{data}");
    }
}

/// Acceptance 2: a test-convention file in no layer is no instance, production or test-only.
/// A file in any layer is assigned, whatever the layer.
#[test]
fn test_files_and_assigned_files_are_no_instance() {
    let snapshot = snapshot(&[
        ("src/app/main.py", "def main():\n    pass\n"),
        ("tests/test_main.py", "def test_main():\n    pass\n"),
        ("src/new_test.py", "def test_new():\n    pass\n"),
        ("src/hidden.py", "def hidden():\n    pass\n"),
    ]);
    let text = format!(
        "{LAYERED}[layers.tools]\nshared = true\ndisplay = \"hidden\"\npaths = [\"src/hidden.py\"]\n"
    );
    let data = check(&text, &snapshot);
    assert!(unassigned(&data, "instances").is_empty(), "{data}");
    assert!(unassigned(&data, "testOnly").is_empty(), "{data}");
    assert_eq!(data["counts"]["deviates"], 0, "{data}");
    // Both test files are still in the informational list.
    assert_eq!(data["unassignedFileCount"], 2, "{data}");
}

/// Acceptance 3: the scope is the whole checkout. A production file at the root, outside every
/// app root, deviates and counts under no app.
#[test]
fn a_root_file_outside_every_app_root_deviates() {
    let snapshot = snapshot(&[
        ("web/ui.py", "def ui():\n    pass\n"),
        ("setup.py", "def setup():\n    pass\n"),
    ]);
    let text = "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n[apps.web]\nroots = [\"web\"]\n[layers.ui]\napp = \"web\"\norder = 1\npaths = [\"web/**\"]\n";
    let data = check(text, &snapshot);
    assert_eq!(unassigned(&data, "instances"), ["setup.py"], "{data}");
    assert_eq!(data["counts"]["deviates"], 1, "{data}");
    assert_eq!(data["apps"][0]["name"], "web", "{data}");
    assert_eq!(data["apps"][0]["counts"]["deviates"], 0, "{data}");
    assert_eq!(data["noApp"]["counts"]["deviates"], 1, "{data}");
}

/// Acceptance 4: `--path` narrows the reported instances; layer assignment and
/// `unassignedFileCount` stay checkout-wide.
#[test]
fn a_path_filter_narrows_the_instances() {
    let snapshot = snapshot(&[
        ("src/app/main.py", "def main():\n    pass\n"),
        ("src/new.py", "def new():\n    pass\n"),
        ("lib/other.py", "def other():\n    pass\n"),
    ]);
    let all = check(LAYERED, &snapshot);
    assert_eq!(
        unassigned(&all, "instances"),
        ["lib/other.py", "src/new.py"],
        "{all}"
    );
    for (paths, expected) in [
        (vec!["src/**"], vec!["src/new.py"]),
        (vec!["lib/*.py"], vec!["lib/other.py"]),
        (vec!["src/app/**"], vec![]),
    ] {
        let paths: Vec<String> = paths.into_iter().map(str::to_owned).collect();
        let data = check_paths(LAYERED, &snapshot, &paths);
        assert_eq!(unassigned(&data, "instances"), expected, "{paths:?}");
        assert_eq!(data["counts"]["deviates"], expected.len(), "{paths:?}");
        assert_eq!(data["unassignedFileCount"], 2, "{paths:?}");
    }
}

/// Acceptance 5: any other value of `layer_policy.unassigned` is a located `invalid_rules`
/// error.
#[test]
fn another_unassigned_value_is_a_located_error() {
    for (value, column, message) in [
        ("\"deny\"", 14, "policy must be allow or forbid"),
        ("\"Forbid\"", 14, "policy must be allow or forbid"),
        ("true", 14, ""),
        ("[\"forbid\"]", 14, ""),
    ] {
        let text = format!("version = 1\n[layer_policy]\nunassigned = {value}\n");
        let error = parse(&text).err().expect(value);
        let d = diagnostic(&error).unwrap();
        assert_eq!(d["code"], "invalid_rules", "{value}: {d}");
        assert_eq!(d["kind"], "schema", "{value}: {d}");
        assert_eq!(
            (d["line"].clone(), d["column"].clone()),
            (json!(3), json!(column)),
            "{value}: {d}"
        );
        assert!(
            d["message"].as_str().unwrap().contains(message),
            "{value}: {d}"
        );
    }
    let unknown = parse("version = 1\n[layer_policy]\nunassigned_files = \"forbid\"\n").err();
    assert_eq!(
        diagnostic(&unknown.unwrap()).unwrap()["kind"],
        "schema",
        "the policy table stays closed"
    );
}

/// The rules diff (#1373) identifies an `$unassigned` instance as a pair with a null
/// destination: its rule and source `{language,path}`, no SID. A new unassigned file is `new`
/// and a removed one `fixed`.
#[test]
fn the_diff_identifies_an_unassigned_instance_by_rule_and_source() {
    let base = check(
        LAYERED,
        &snapshot(&[
            ("src/app/main.py", "def main():\n    pass\n"),
            ("old.py", "def old():\n    pass\n"),
        ]),
    );
    let head = check(
        LAYERED,
        &snapshot(&[
            ("src/app/main.py", "def main():\n    pass\n"),
            ("new.py", "def new():\n    pass\n"),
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
    let answer = diff(side(&base), side(&head), &mut || Ok(())).unwrap();
    assert_eq!(answer["counts"]["new"], 1, "{answer}");
    assert_eq!(answer["counts"]["fixed"], 1, "{answer}");
    assert_eq!(answer["counts"]["unconfirmed"], 0, "{answer}");
    for (field, path) in [("new", "new.py"), ("fixed", "old.py")] {
        let row = &answer[field][0];
        assert_eq!(row["rule"], "$unassigned", "{answer}");
        assert_eq!(row["source"], json!({"language":"python","path":path}));
        assert!(
            row["destination"].is_null() && row["sid"].is_null(),
            "{row}"
        );
        assert!(
            row["nextCall"]["arguments"]["instance"]
                .get("destination")
                .is_none()
        );
    }
    // The same file on both sides is one unchanged identity, whatever its module SID.
    let mut moved = head.clone();
    moved["instances"][0]["target"]["sid"] = json!(format!("sid:v1:{}", "f".repeat(32)));
    let answer = diff(side(&head), side(&moved), &mut || Ok(())).unwrap();
    assert_eq!(answer["counts"]["unchanged"], 1, "{answer}");
    assert_eq!(answer["counts"]["new"], 0, "{answer}");
}

/// Supervisor ruling within owner item 6: a `$unassigned` instance is definite, since it
/// follows only from layer globs and the stored module role. A partial file or more unknown
/// references from the same file on the other side, which leave an evidence-derived pair
/// unconfirmed, never suppress its `new` or `fixed`.
#[test]
fn weaker_evidence_on_the_other_side_never_suppresses_an_unassigned_change() {
    let snapshot = snapshot(&[
        ("src/app/main.py", "def main():\n    pass\n"),
        ("x.py", "def x():\n    pass\n"),
    ]);
    // `x.py` has a layer at one revision and none at the other.
    let assigned = check(
        &LAYERED.replace("\"src/app/**\"", "\"src/app/**\", \"x.py\""),
        &snapshot,
    );
    let mut unassigned = check(LAYERED, &snapshot);
    let row = unassigned["instances"][0].clone();
    assert_eq!(row["rule"], "$unassigned", "{unassigned}");
    // A control: an evidence-derived pair from the same file, only on this side.
    let main = snapshot
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/app/main.py")
        .unwrap()
        .declarations
        .iter()
        .find(|d| d.kind == "module" && d.ancestors.is_empty())
        .unwrap();
    let mut layers = row.clone();
    layers["rule"] = json!("$layers");
    layers["destination"] = identity(main);
    layers["referenceCount"] = json!(1);
    unassigned["instances"].as_array_mut().unwrap().push(layers);
    // The side without them reads `x.py` as partial, with more unknown references from it.
    let mut weaker = assigned.clone();
    weaker["partialFiles"] = json!([{"sourceSetId":row["target"]["sourceSetId"],
        "language":"python","path":"x.py","reason":"syntax_error",
        "range":{"start":0,"end":1},"subtrees":1}]);
    let mut unknown = row.clone();
    unknown["rule"] = json!("$layers");
    unknown["status"] = json!("unknown");
    unknown["referenceCount"] = json!(3);
    weaker["instances"].as_array_mut().unwrap().push(unknown);
    let standing = BTreeMap::new();
    let side = |check| DiffSide {
        check,
        standing: &standing,
        workspace: None,
        guards: None,
        explain: true,
    };
    for (base, head, field, direction) in [
        (&weaker, &unassigned, "new", "appeared"),
        (&unassigned, &weaker, "fixed", "disappeared"),
    ] {
        let answer = diff(side(base), side(head), &mut || Ok(())).unwrap();
        assert_eq!(answer[field].as_array().unwrap().len(), 1, "{answer}");
        assert_eq!(answer[field][0]["rule"], "$unassigned", "{answer}");
        assert_eq!(answer[field][0]["source"]["path"], "x.py");
        let unconfirmed = answer["unconfirmed"].as_array().unwrap();
        assert_eq!(unconfirmed.len(), 1, "{answer}");
        assert_eq!(unconfirmed[0]["rule"], "$layers");
        assert_eq!(unconfirmed[0]["direction"], direction);
        assert_eq!(
            unconfirmed[0]["reasons"],
            json!(["partialFile", "unknownRise"]),
            "{answer}"
        );
    }
}
