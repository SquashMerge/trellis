//! #1273: `[[centralize]]` and endpoint destinations. Validation, each owner mode, write versus
//! any, unknown rows, test sites, endpoint access selectors, the diff and the wire shapes.
use super::super::access_tests::{check, check_paths, snapshot};
use super::super::diff::{DiffSide, SemanticStanding};
use super::super::{UNRESOLVED_ENDPOINT_CALLS, diagnostic, parse};
use super::*;

const LAYERS: &str = r#"version = 1
[layers.srv]
order = 1
paths = ["srv/**"]
[layers.web]
order = 2
paths = ["web/**"]
"#;

const SERVER: &str = r#"
const express = require("express");
const app = express();
app.get("/api/items/:id", h);
app.post("/api/items", h);
function h() {}
"#;

const GET_ITEM: &str = "export function load(id) { return fetch(\"/api/items/\" + id); }\n";
const POST_ITEM: &str =
    "export function save(item) { return fetch(\"/api/items\", { method: \"POST\" }); }\n";

fn centralize(owner: &str, access: &str) -> String {
    format!(
        "{LAYERS}[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"{owner}\"\naccess = \"{access}\"\n"
    )
}

/// The `rule` rows of `field` as (source path, endpoint, status, owners).
fn rows(data: &Value, field: &str, rule: &str) -> Vec<(String, String, String, Value)> {
    let mut rows: Vec<_> = data[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == rule)
        .map(|row| {
            let destination = &row["destination"];
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                if destination.is_null() {
                    String::new()
                } else {
                    format!(
                        "{} {}",
                        destination["method"].as_str().unwrap(),
                        destination["pathTemplate"].as_str().unwrap()
                    )
                },
                row["status"].as_str().unwrap().to_owned(),
                row.get("owners").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    rows
}

fn expect(rows: &[(&str, &str, &str, Value)]) -> Vec<(String, String, String, Value)> {
    rows.iter()
        .map(|(a, b, c, d)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned(), d.clone()))
        .collect()
}

const ITEM: &str = "GET /api/items/{id}";

fn invalid(text: &str) -> (String, String) {
    let error = parse(text).err().expect("expected invalid rules");
    let diagnostic = diagnostic(&error).unwrap_or_else(|| panic!("{error}"));
    (
        diagnostic["kind"].as_str().unwrap().to_owned(),
        diagnostic["message"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn centralize_tables_are_validated_with_located_errors() {
    let table = |body: &str| format!("{LAYERS}[[centralize]]\n{body}\n");
    for (body, kind, message) in [
        (
            "id = \"\"\nresources = [\"endpoint\"]",
            "reference",
            "duplicate, reserved or blank rule id",
        ),
        (
            "id = \"$mine\"\nresources = [\"endpoint\"]",
            "reference",
            "duplicate, reserved or blank rule id",
        ),
        ("id = \"x\"", "schema", "requires resources"),
        ("id = \"x\"\nresources = []", "schema", "must not be empty"),
        ("id = \"x\"\nresources = \"endpoint\"", "schema", ""),
        ("id = \"x\"\nresources = [1]", "schema", ""),
        (
            "id = \"x\"\nresources = [\"table\"]",
            "selector",
            "unknown resource kind",
        ),
        (
            "id = \"x\"\nresources = [\"file\"]",
            "selector",
            "unknown resource kind",
        ),
        (
            "id = \"x\"\nresources = [\"endpoint\"]\nowner = \"package\"",
            "schema",
            "owner must be",
        ),
        (
            "id = \"x\"\nresources = [\"endpoint\"]\naccess = \"read\"",
            "schema",
            "access must be",
        ),
        (
            "id = \"x\"\nresources = [\"endpoint\"]\nreason = \" \"",
            "schema",
            "must not be blank",
        ),
        (
            "id = \"x\"\nresources = [\"endpoint\"]\nwithin = \"x\"",
            "schema",
            "unknown field",
        ),
    ] {
        let (found, text) = invalid(&table(body));
        assert_eq!(found, kind, "{body}: {text}");
        assert!(text.contains(message), "{body}: {text}");
    }
    // One ID set covers `[[rules]]`, `[[access_rules]]` and `[[centralize]]`.
    let duplicate = format!(
        "{LAYERS}[[access_rules]]\nid = \"x\"\nselect = [{{layer = \"srv\"}}]\nallow_only_from = [\"web\"]\n[[centralize]]\nid = \"x\"\nresources = [\"endpoint\"]\n"
    );
    assert_eq!(invalid(&duplicate).0, "reference");
    // Repeats deduplicate; owner and access default to layer and any.
    let config = parse(&table(
        "id = \"x\"\nresources = [\"endpoint\", \"endpoint\"]",
    ))
    .unwrap();
    assert_eq!(config.centralize.len(), 1);
    assert_eq!(config.centralize[0].owner, Owner::Layer);
    assert!(!config.centralize[0].write);
    assert!(config.has_resource_rules());
    // More than 1,024 tables.
    let many: String = (0..1025)
        .map(|n| format!("[[centralize]]\nid = \"c{n}\"\nresources = [\"endpoint\"]\n"))
        .collect();
    assert_eq!(invalid(&format!("{LAYERS}{many}")).0, "too_large");
}

#[test]
fn centralize_rules_take_no_exceptions() {
    // Owner ruling 2026-12-03 (OQ-4).
    let text = format!(
        "{}[[exceptions]]\nrule = \"one-owner\"\ntarget = {{language = \"javascript\", path = \"web/a.js\"}}\ndestination = {{language = \"javascript\", path = \"srv/app.js\"}}\nreason = \"adoption\"\n",
        centralize("file", "any")
    );
    assert_eq!(
        invalid(&text),
        (
            "reference".to_owned(),
            "centralize rules take no exceptions".to_owned()
        )
    );
}

#[test]
fn endpoint_access_selectors_are_validated() {
    let rule = |select: &str, rest: &str| {
        format!("{LAYERS}[[access_rules]]\nid = \"a\"\nselect = [{select}]\n{rest}\n")
    };
    let allow = "allow_only_from = [\"srv\"]";
    for (select, rest, kind) in [
        (
            "{resource = \"table\", path_template = \"/x\"}",
            allow,
            "selector",
        ),
        ("{resource = \"endpoint\"}", allow, "selector"),
        (
            "{resource = \"endpoint\", path_template = \"api/x\"}",
            allow,
            "selector",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/api/x?y=1\"}",
            allow,
            "selector",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/api/x#top\"}",
            allow,
            "selector",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/x\", method = \"get\"}",
            allow,
            "selector",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/x\", method = \"TRACE\"}",
            allow,
            "selector",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/x\", layer = \"srv\"}",
            allow,
            "selector",
        ),
        (
            "{layer = \"srv\", path_template = \"/x\"}",
            allow,
            "selector",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/x\", glob = 1}",
            allow,
            "schema",
        ),
        (
            "{resource = \"endpoint\", path_template = \"/x\"}",
            "within = \"forbid_calls\"",
            "selector",
        ),
    ] {
        assert_eq!(invalid(&rule(select, rest)).0, kind, "{select} {rest}");
    }
    let config = parse(&rule(
        "{resource = \"endpoint\", path_template = \"/api/items/{id}\", method = \"GET\"}, {resource = \"endpoint\", path_template = \"/api/items\"}",
        allow,
    ))
    .unwrap();
    assert!(config.has_resource_rules());
    assert_eq!(config.access_index.endpoint_selectors(), 2);
    // Exact method and template; no method selects every method, `ANY` included.
    assert_eq!(
        config
            .access_index
            .matching_endpoint("GET", "/api/items/{id}")
            .len(),
        1
    );
    assert!(
        config
            .access_index
            .matching_endpoint("POST", "/api/items/{id}")
            .is_empty()
    );
    assert!(
        config
            .access_index
            .matching_endpoint("GET", "/api/items/{x}")
            .is_empty()
    );
    assert_eq!(
        config
            .access_index
            .matching_endpoint("ANY", "/api/items")
            .len(),
        1
    );
    // A file with neither has no resource rule (acceptance 7).
    assert!(!parse(LAYERS).unwrap().has_resource_rules());
}

#[test]
fn owner_file_deviates_and_owner_layer_conforms() {
    // Acceptance 1.
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    let data = check(&centralize("file", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("web/a.js", ITEM, "deviates", json!(2)),
            ("web/b.js", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner")
        .unwrap();
    assert_eq!(row["destinationLayer"], Value::Null);
    assert_eq!(row["sourceLayer"], "web");
    assert_eq!(row["referenceCount"], 1);
    assert_eq!(row["unresolved"], json!([]));
    assert!(row.get("kindCounts").is_none());
    let evidence = &row["evidence"][0];
    assert_eq!(evidence["kind"], "call");
    assert_eq!(evidence["relationKind"], "call");
    assert_eq!(evidence["request"]["method"], "GET");
    assert_eq!(evidence["request"]["pathTemplate"], "/api/items/{}");
    assert_eq!(evidence["request"]["confidence"], "template");
    assert!(evidence["callId"].as_str().unwrap().starts_with("occ:v2:"));
    // Both files in one layer are one owner.
    let data = check(&centralize("layer", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("web/a.js", ITEM, "conforms", json!(1)),
            ("web/b.js", ITEM, "conforms", json!(1)),
        ]),
        "{data}"
    );
    // A path filter narrows the instances, never the owners.
    let data = check_paths(&centralize("file", "any"), &shot, &["web/a.js".to_owned()]);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[("web/a.js", ITEM, "deviates", json!(2))]),
        "{data}"
    );
}

#[test]
fn owner_module_is_the_nearest_directory() {
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
        ("web/admin/c.js", GET_ITEM),
    ]);
    let data = check(&centralize("module", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("web/a.js", ITEM, "deviates", json!(2)),
            ("web/admin/c.js", ITEM, "deviates", json!(2)),
            ("web/b.js", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
    // A Rust `x.rs` beside `x/` belongs to `x/`; a root file to its own directory.
    let rust: BTreeSet<String> = ["src", "src/store", "src/store/deep"]
        .map(str::to_owned)
        .into();
    for (path, module) in [
        ("src/store.rs", "src/store"),
        ("src/store/mod.rs", "src/store"),
        ("src/store/a.rs", "src/store"),
        ("src/lib.rs", "src"),
        ("src/other.rs", "src"),
        ("pkg/__init__.py", "pkg"),
        ("web/index.ts", "web"),
        ("main.rs", ""),
        ("src/Store.java", "src"),
    ] {
        assert_eq!(module_of(path, &rust), module, "{path}");
    }
}

#[test]
fn a_file_in_no_layer_is_its_own_owner() {
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("tools/a.js", GET_ITEM),
        ("tools/b.js", GET_ITEM),
    ]);
    let data = check(&centralize("layer", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("tools/a.js", ITEM, "deviates", json!(2)),
            ("tools/b.js", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
    assert!(
        data["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["rule"] == "one-owner")
            .all(|row| row["sourceLayer"].is_null())
    );
    // With no layers at all, every production file is its own owner.
    let text = "version = 1\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\n";
    let data = check(text, &shot);
    assert_eq!(rows(&data, "instances", "one-owner").len(), 2, "{data}");
    assert!(
        rows(&data, "instances", "one-owner")
            .iter()
            .all(|row| row.2 == "deviates")
    );
}

#[test]
fn a_wrapper_module_centralizes_and_a_direct_fetch_deviates() {
    // Acceptance 2 (owner ruling 2026-12-03, OQ-2): the site is the wrapper invocation with
    // the literal path, in the caller's file.
    let wrappers = "[[interfaces.wrappers]]\ncallee = \"http\"\nmethod = \"options\"\nat = 1\nprefix = \"/api\"\n";
    let text = format!("{}{wrappers}", centralize("file", "any"));
    let client = r#"
export function http(path, options) { return fetch(path, options); }
export function getItem(id) { return http("/items/" + id); }
"#;
    let caller =
        "import { getItem } from \"./items\";\nexport function show(id) { return getItem(id); }\n";
    let mut files = vec![
        ("srv/app.js", SERVER),
        ("web/items.js", client),
        ("web/a.js", caller),
        ("web/b.js", caller),
        ("web/c.js", caller),
    ];
    let data = check(&text, &snapshot(&files));
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[("web/items.js", ITEM, "conforms", json!(1))]),
        "{data}"
    );
    let row = &data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner")
        .unwrap()["evidence"][0];
    assert_eq!(row["request"]["confidence"], "wrapperInferred");
    // The wrapper's own `fetch` is no site: there is no unknown row for its file.
    assert!(
        rows(&data, "instances", "one-owner")
            .iter()
            .all(|row| !row.1.is_empty())
    );
    files.push(("web/direct.js", GET_ITEM));
    let data = check(&text, &snapshot(&files));
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("web/direct.js", ITEM, "deviates", json!(2)),
            ("web/items.js", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
}

#[test]
fn write_access_counts_only_writes() {
    // Acceptance 3.
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
        ("web/c.js", POST_ITEM),
    ]);
    let data = check(&centralize("file", "write"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[("web/c.js", "POST /api/items", "conforms", json!(1))]),
        "{data}"
    );
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/c.js", POST_ITEM),
        ("web/d.js", POST_ITEM),
    ]);
    let data = check(&centralize("file", "write"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("web/c.js", "POST /api/items", "deviates", json!(2)),
            ("web/d.js", "POST /api/items", "deviates", json!(2)),
        ]),
        "{data}"
    );
    // Without a mode, reads count too.
    let data = check(&centralize("file", "any"), &shot);
    assert_eq!(rows(&data, "instances", "one-owner").len(), 3, "{data}");
}

#[test]
fn unresolved_calls_are_unknown_and_never_owners() {
    // Acceptance 4 (owner ruling 2026-12-03, OQ-5: an unmatched readable path is unknown).
    let unresolved = r#"
export function go(url, verb) {
  fetch(url);
  fetch("/nowhere");
  fetch("/elsewhere", { method: verb });
}
"#;
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", unresolved),
    ]);
    let data = check(&centralize("file", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("web/a.js", ITEM, "conforms", json!(1)),
            ("web/b.js", "", "unknown", Value::Null),
        ]),
        "{data}"
    );
    let unknown = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner" && row["destination"].is_null())
        .unwrap();
    assert_eq!(unknown["referenceCount"], 3);
    assert_eq!(
        unknown["unresolved"],
        json!(["endpoint_unreadable", "endpoint_unmatched"])
    );
    assert_eq!(unknown["evidence"].as_array().unwrap().len(), 3);
    assert_eq!(
        unknown["evidence"][0]["request"]["confidence"],
        "unresolved"
    );
    assert!(data["counts"]["unknown"].as_u64().unwrap() >= 1);
    // Under `access = "write"`, a readable read never counts, so it is left out; an
    // unreadable method may write, so it stays.
    let data = check(&centralize("file", "write"), &shot);
    let unknown = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner" && row["destination"].is_null())
        .unwrap();
    assert_eq!(unknown["referenceCount"], 1, "{unknown}");
    assert_eq!(unknown["unresolved"], json!(["endpoint_unreadable"]));
}

#[test]
fn test_calls_are_test_only_and_never_reach_interface_readers() {
    // Acceptance 5 (owner ruling 2026-12-03, OQ-3).
    let files = [
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/a.test.js", GET_ITEM),
        (
            "tests/e2e.js",
            "fetch(\"/api/items/1\");\nfetch(\"/nowhere\");\n",
        ),
    ];
    let shot = snapshot(&files);
    let data = check(&centralize("file", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[("web/a.js", ITEM, "conforms", json!(1))]),
        "{data}"
    );
    assert_eq!(
        rows(&data, "testOnly", "one-owner"),
        expect(&[
            ("tests/e2e.js", "", "unknown", Value::Null),
            ("tests/e2e.js", ITEM, "deviates", json!(2)),
            ("web/a.test.js", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
    for row in data["testOnly"].as_array().unwrap() {
        if row["rule"] == "one-owner" {
            assert!(
                row["unresolved"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("test_only"))
            );
        }
    }
    // #788 readers see the same production calls and routes either way.
    let config = parse(&centralize("file", "any")).unwrap();
    let extract = |keep| {
        crate::interfaces::extract_keeping(
            &shot,
            config.interface_wrappers(),
            &BTreeMap::new(),
            &crate::interfaces::rust_crates_for_tests(&shot),
            &mut Work::new(usize::MAX),
            None,
            None,
            keep,
            &mut || Ok(()),
        )
        .unwrap()
        .0
    };
    let (plain, kept) = (extract(false), extract(true));
    assert_eq!(format!("{:?}", plain.calls), format!("{:?}", kept.calls));
    assert_eq!(
        format!("{:?}", plain.matched),
        format!("{:?}", kept.matched)
    );
    assert_eq!(format!("{:?}", plain.routes), format!("{:?}", kept.routes));
    assert!(plain.test_calls.is_empty());
    assert_eq!(kept.test_calls.len(), 3);
    assert!(
        kept.test_calls
            .iter()
            .all(|call| call.role == CallRole::Test)
    );
}

#[test]
fn two_rust_files_calling_one_endpoint_deviate_under_owner_file() {
    // #1274 acceptance 3: Rust client calls are endpoint sites like any other client's.
    let call = |name: &str| {
        format!(
            "use reqwest::Client;\npub async fn {name}(client: &Client, id: u32) {{ client.get(format!(\"/api/items/{{}}\", id)).send().await; }}\n"
        )
    };
    let (a, b) = (call("a"), call("b"));
    let mut shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("cli/src/lib.rs", "mod a;\nmod b;\n"),
        ("cli/src/a.rs", &a),
        ("cli/src/b.rs", &b),
    ]);
    crate::interfaces::bind_client_crates(&mut shot);
    let data = check(&centralize("file", "any"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("cli/src/a.rs", ITEM, "deviates", json!(2)),
            ("cli/src/b.rs", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
    // Without the proved binding (#1274 acceptance 4, rules only) neither call is a site,
    // and neither is an unknown row: `rows` lists those too.
    let unbound = snapshot(&[
        ("srv/app.js", SERVER),
        ("cli/src/lib.rs", "mod a;\nmod b;\n"),
        ("cli/src/a.rs", &a),
        ("cli/src/b.rs", &b),
    ]);
    let data = check(&centralize("file", "any"), &unbound);
    assert_eq!(rows(&data, "instances", "one-owner"), expect(&[]), "{data}");
}

#[test]
fn a_test_support_site_is_production_unless_test_features_names_it() {
    // Decision 0011 (#988): `test-support` is production unless `test_features` names it.
    let client = r#"
use reqwest::Client;
#[cfg(feature = "test-support")]
pub async fn probe(client: &Client) { client.get("http://localhost:8080/api/items/1").send().await; }
"#;
    let mut shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("probe/src/lib.rs", client),
    ]);
    crate::interfaces::bind_client_crates(&mut shot);
    let text = centralize("file", "any");
    let data = check(&text, &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[
            ("probe/src/lib.rs", ITEM, "deviates", json!(2)),
            ("web/a.js", ITEM, "deviates", json!(2)),
        ]),
        "{data}"
    );
    let named = text.replacen(
        "version = 1\n",
        "version = 1\ntest_features = [\"test-support\"]\n",
        1,
    );
    let data = check(&named, &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[("web/a.js", ITEM, "conforms", json!(1))]),
        "{data}"
    );
    assert_eq!(
        rows(&data, "testOnly", "one-owner"),
        expect(&[("probe/src/lib.rs", ITEM, "deviates", json!(2))]),
        "{data}"
    );
}

#[test]
fn an_endpoint_access_rule_judges_each_calling_file() {
    // Acceptance 6 (owner ruling 2026-12-03, OQ-8: exact method and template).
    let text = format!(
        "{LAYERS}[layers.api]\norder = 3\npaths = [\"web/api/**\"]\n[[access_rules]]\nid = \"items-via-api\"\nselect = [{{resource = \"endpoint\", path_template = \"/api/items/{{id}}\", method = \"GET\"}}]\nallow_only_from = [\"api\"]\n"
    );
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/api/items.js", GET_ITEM),
        ("web/page.js", GET_ITEM),
        ("web/save.js", POST_ITEM),
        ("web/page.test.js", GET_ITEM),
        (
            "web/lost.js",
            "export function go(url) { return fetch(url); }\n",
        ),
    ]);
    let data = check(&text, &shot);
    assert_eq!(
        rows(&data, "instances", "items-via-api"),
        expect(&[
            ("web/api/items.js", ITEM, "conforms", Value::Null),
            ("web/page.js", ITEM, "deviates", Value::Null),
        ]),
        "{data}"
    );
    assert_eq!(
        rows(&data, "testOnly", "items-via-api"),
        expect(&[("web/page.test.js", ITEM, "deviates", Value::Null)]),
        "{data}"
    );
    let limitation = data["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line.as_str().unwrap().starts_with("Access rules:"))
        .unwrap();
    assert!(
        limitation
            .as_str()
            .unwrap()
            .contains(", 1 unresolved endpoint call and "),
        "{limitation}"
    );
    // #1852: a compact answer has the same counts as codes.
    let codes = crate::rules::limitation_codes(limitation.as_str().unwrap()).unwrap();
    assert_eq!(codes[1], ("unjudgedEndpointCalls", 1), "{limitation}");
    assert_eq!(codes.len(), 3, "{limitation}");
    // An access rule without an endpoint selector keeps its limitation as it was.
    let plain = format!(
        "{LAYERS}[[access_rules]]\nid = \"srv-only\"\nselect = [{{layer = \"srv\"}}]\nallow_only_from = [\"web\"]\n"
    );
    let data = check(&plain, &shot);
    assert!(
        data["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|line| { !line.as_str().unwrap().contains("endpoint") })
    );
}

#[test]
fn a_rules_file_without_resource_rules_never_reads_interfaces() {
    // Acceptance 7: no extraction, and no interface evidence is needed.
    let shot = snapshot(&[("srv/app.js", SERVER), ("web/a.js", GET_ITEM)]);
    let config = parse(LAYERS).unwrap();
    let base = super::super::prepare(&config, &shot, &mut || Ok(())).unwrap();
    assert!(base.file_modules.is_empty());
    let refs = crate::references::project(&shot, &[], 5, &mut || Ok(())).unwrap();
    assert!(
        extract(&config, &base, &shot, &refs, &mut || Ok(()))
            .unwrap()
            .is_none()
    );
    let plain = super::super::evaluate_prepared(&config, &base, &refs, None, &[], &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(plain, check(LAYERS, &shot));
    // A file with one needs them, or the evaluation is refused.
    let config = parse(&centralize("file", "any")).unwrap();
    let base = super::super::prepare(&config, &shot, &mut || Ok(())).unwrap();
    let error = super::super::evaluate_prepared(&config, &base, &refs, None, &[], &mut || Ok(()))
        .err()
        .unwrap();
    assert!(
        error.to_string().starts_with("store_unavailable"),
        "{error}"
    );
}

#[test]
fn resource_work_past_its_budget_is_a_typed_refusal() {
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    let config = parse(&centralize("module", "any")).unwrap();
    let base = super::super::prepare(&config, &shot, &mut || Ok(())).unwrap();
    let refs = crate::references::project(&shot, &[], 5, &mut || Ok(())).unwrap();
    let interfaces = extract(&config, &base, &shot, &refs, &mut || Ok(()))
        .unwrap()
        .unwrap();
    let run = |limit: usize| {
        let mut work = Work::new(limit);
        let (mut instances, mut tests) = (Vec::new(), Vec::new());
        let outcome = evaluate(
            &config,
            &base,
            &interfaces,
            None,
            &[],
            &mut instances,
            &mut tests,
            &mut work,
            &mut || Ok(()),
        );
        (outcome, work.used, instances)
    };
    let (outcome, used, instances) = run(usize::MAX);
    outcome.unwrap();
    assert_eq!(instances.len(), 2);
    for limit in [0, 1, used / 2, used - 1] {
        let error = run(limit).0.err().unwrap();
        assert!(
            error.to_string().starts_with("bounded_work"),
            "{limit}: {error}"
        );
    }
    assert_eq!(run(0).0.err().unwrap().to_string(), BUDGET);
}

#[test]
fn declaration_groups_count_endpoint_calls_beyond_the_resource_sample() {
    let source = format!(
        "export function load(id) {{ {} }}\n",
        "fetch(\"/api/items/\" + id);".repeat(65)
    );
    let shot = snapshot(&[("srv/app.js", SERVER), ("web/a.js", &source)]);
    let config = parse(&centralize("file", "any")).unwrap();
    let refs =
        crate::rules::project_for_rules(&[&config], &shot, &[], None, None, &[], 5, &mut || Ok(()))
            .unwrap();
    let evaluated = crate::rules::evaluate(&config, &shot, &refs, &[], &mut || Ok(())).unwrap();
    let row = evaluated["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner")
        .unwrap();
    let args =
        json!({"rule":"one-owner", "target":row["target"], "destination":row["destination"]});
    let doc = shot.documents.iter().find(|doc| doc.key.path == "web/a.js");
    let mut grouping = crate::rules::ExplanationGroups::new(&args, doc, 50_000);
    let grouped =
        crate::rules::evaluate_with_groups(&config, &shot, &refs, &[], &mut grouping, &mut || {
            Ok(())
        })
        .unwrap();
    assert_eq!(grouped, evaluated);
    let explained = grouping.explain(grouped, None, &mut || Ok(())).unwrap();
    let summary = &explained["instances"][0]["declarationGroups"];
    assert_eq!(
        explained["instances"][0]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        EVIDENCE
    );
    assert_eq!(summary["referenceCount"], 65);
    assert_eq!(summary["totalGroups"], 1);
    assert_eq!(summary["groups"][0]["declaration"]["name"], "load");
    assert_eq!(summary["groups"][0]["kindCounts"]["call"], 65);
}

/// A Rust module's standing for each listed file: none of them has producer evidence.
fn no_standing(paths: &[&str]) -> BTreeMap<(String, String), SemanticStanding> {
    paths
        .iter()
        .map(|path| {
            (
                ("javascript".to_owned(), (*path).to_owned()),
                SemanticStanding::None,
            )
        })
        .collect()
}

fn diff_of(base: &Value, head: &Value) -> Value {
    let standing = no_standing(&["web/a.js", "web/b.js"]);
    super::super::diff(
        DiffSide {
            check: base,
            standing: &standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        DiffSide {
            check: head,
            standing: &standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        &mut || Ok(()),
    )
    .unwrap()
}

fn changed(diff: &Value, field: &str) -> Vec<(String, Value)> {
    diff[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "one-owner")
        .map(|row| {
            (
                row["source"]["path"].as_str().unwrap().to_owned(),
                row["reasons"].clone(),
            )
        })
        .collect()
}

#[test]
fn the_diff_keys_resources_by_endpoint_and_guards_every_owner() {
    let text = centralize("file", "any");
    let both = [
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ];
    let base = check(&text, &snapshot(&both));
    // Moved code keeps its identity: the same deviations are unchanged.
    let moved = [
        ("srv/app.js", SERVER),
        ("web/a.js", &format!("// moved\n\n{GET_ITEM}")),
        ("web/b.js", GET_ITEM),
    ];
    let head = check(&text, &snapshot(&moved.map(|(p, t)| (p, t as &str))));
    let diff = diff_of(&base, &head);
    assert_eq!(changed(&diff, "unchanged").len(), 2, "{diff}");
    let row = &diff["unchanged"][0];
    assert_eq!(
        row["destination"],
        json!({"kind":"endpoint","method":"GET","pathTemplate":"/api/items/{id}"})
    );
    // Its hint is a call Explore accepts.
    assert_eq!(
        crate::mcp::tools::validate("trellis_explore", Some(&row["nextCall"]["arguments"])),
        Ok(())
    );
    // b.js's call became unresolved: a.js's deviation may not look fixed.
    let unresolved = [
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        (
            "web/b.js",
            "export function load(url) { return fetch(url); }\n",
        ),
    ];
    let head = check(&text, &snapshot(&unresolved));
    let diff = diff_of(&base, &head);
    assert!(changed(&diff, "fixed").is_empty(), "{diff}");
    assert_eq!(
        changed(&diff, "unconfirmed"),
        vec![
            ("web/a.js".to_owned(), json!(["unknownRise"])),
            ("web/b.js".to_owned(), json!(["unknownRise"])),
        ],
        "{diff}"
    );
    // The route went away: every caller is unresolved, nothing is fixed.
    let gone = [
        (
            "srv/app.js",
            "const express = require(\"express\");\nconst app = express();\n",
        ),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ];
    let head = check(&text, &snapshot(&gone));
    let diff = diff_of(&base, &head);
    assert!(changed(&diff, "fixed").is_empty(), "{diff}");
    assert_eq!(changed(&diff, "unconfirmed").len(), 2, "{diff}");
    // b.js calls through a.js now: both deviations are really fixed.
    let fixed = [
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        (
            "web/b.js",
            "import { load } from \"./a\";\nexport const show = load;\n",
        ),
    ];
    let head = check(&text, &snapshot(&fixed));
    let diff = diff_of(&base, &head);
    assert_eq!(
        changed(&diff, "fixed"),
        vec![
            ("web/a.js".to_owned(), json!([])),
            ("web/b.js".to_owned(), json!([]))
        ],
        "{diff}"
    );
    // A co-owner that is partial on the other side leaves the change unconfirmed.
    let mut partial = head.clone();
    partial["partialFiles"] = json!([{"sourceSetId":"s","language":"javascript","path":"web/b.js",
        "reason":"syntax_error","range":{"start":0,"end":1},"subtrees":1}]);
    let diff = diff_of(&base, &partial);
    assert_eq!(
        changed(&diff, "unconfirmed"),
        vec![
            ("web/a.js".to_owned(), json!(["partialFile"])),
            ("web/b.js".to_owned(), json!(["partialFile"])),
        ],
        "{diff}"
    );
    // A new deviation is guarded the same way, from the other direction.
    let diff = diff_of(&head, &base);
    assert_eq!(
        changed(&diff, "new"),
        vec![
            ("web/a.js".to_owned(), json!([])),
            ("web/b.js".to_owned(), json!([]))
        ],
        "{diff}"
    );
}

#[test]
fn explain_selects_an_endpoint_destination_and_refuses_a_malformed_one() {
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    let data = check(&centralize("file", "any"), &shot);
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner" && row["target"]["path"] == "web/a.js")
        .unwrap()
        .clone();
    let explained = super::super::explain(
        data.clone(),
        "one-owner",
        &row["target"],
        Some(&row["destination"]),
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(
        explained["instances"].as_array().unwrap(),
        &vec![row.clone()]
    );
    for malformed in [
        json!({"kind":"endpoint","method":"GET"}),
        json!({"kind":"endpoint","method":"GET","pathTemplate":"api/items"}),
        json!({"kind":"endpoint","method":"","pathTemplate":"/api/items/{id}"}),
        json!({"kind":"endpoint","method":"GET","pathTemplate":"/x","extra":1}),
    ] {
        let error = super::super::explain(
            data.clone(),
            "one-owner",
            &row["target"],
            Some(&malformed),
            &mut || Ok(()),
        )
        .err()
        .unwrap();
        assert!(
            error.to_string().starts_with("invalid_request"),
            "{malformed}: {error}"
        );
        assert!(!crate::mcp::architecture::valid_destination(&malformed));
    }
    assert!(crate::mcp::architecture::valid_destination(
        &row["destination"]
    ));
}

/// The wire shapes of real check instances and diff rows, against the catalog's own schemas.
#[test]
fn resource_rows_satisfy_the_catalog_schemas() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let twice = "export function load(id) { fetch(\"/api/items/\" + id); return fetch(`/api/items/${id}`); }\n";
    let shot = snapshot(&[
        ("srv/app.js", SERVER),
        ("web/a.js", twice),
        (
            "web/b.js",
            "export function go(url) { fetch(url); return fetch(\"/api/items/2\"); }\n",
        ),
        ("web/a.test.js", GET_ITEM),
    ]);
    let mut data = check(&centralize("file", "any"), &shot);
    crate::mcp::architecture::sample_evidence(&mut data, 1);
    crate::mcp::architecture::next_calls(&mut data);
    let instances: Vec<Value> = ["instances", "testOnly"]
        .iter()
        .flat_map(|field| data[field].as_array().unwrap().clone())
        .filter(|row| row["rule"] == "one-owner")
        .collect();
    assert_eq!(instances.len(), 4, "{data}");
    // a.js has two sites and shows one: its hint explains it by its endpoint.
    let hinted = instances
        .iter()
        .find(|row| row["target"]["path"] == "web/a.js" && row["owners"] == 2)
        .unwrap();
    assert_eq!(hinted["omittedEvidence"], 1);
    assert_eq!(
        hinted["nextCall"]["arguments"]["destination"]["kind"],
        "endpoint"
    );
    let base = check(
        &centralize("file", "any"),
        &snapshot(&[("srv/app.js", SERVER)]),
    );
    let diff = diff_of(&base, &data);
    let changes: Vec<Value> = diff["new"].as_array().unwrap().clone();
    assert_eq!(changes.len(), 2, "{diff}");
    let script = r#"
const {createRequire} = require('node:module');
const {readFileSync} = require('node:fs');
const local = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv = local('ajv/dist/2020.js').default;
const ajv = new Ajv({strict:false});
const catalog = JSON.parse(readFileSync('tests/fixtures/mcp/catalog.json','utf8'));
const [instances, changes, explainInput] = JSON.parse(readFileSync(0,'utf8'));
const tool = name => catalog.find(tool => tool.name === name);
for (const name of ['trellis_rules_check','trellis_rules_explain']) {
  const defs = tool(name).outputSchema.$defs;
  const validate = ajv.compile({$defs:defs,$ref:'#/$defs/RuleInstance'});
  for (const instance of instances) {
    // Only a check instance carries its explain hint.
    const row = name === 'trellis_rules_check' ? instance : {...instance, nextCall:undefined};
    if (name !== 'trellis_rules_check') delete row.nextCall;
    if (!validate(row)) throw Error(name + ': ' + JSON.stringify(validate.errors) + JSON.stringify(row));
  }
  const destination = ajv.compile({$defs:defs,$ref:'#/$defs/Destination'});
  if (destination({...instances[0].destination, extra:1})) throw Error(name + ' accepted an open endpoint');
}
// #1645: Change is used once, so it is written in place as the Changes item.
const defs = tool('trellis_rules_diff').outputSchema.$defs;
const validate = ajv.compile({...defs.Changes.items, $defs:defs});
for (const change of changes) {
  // The older tool's rows name the older explain call.
  delete change.nextCall;
  if (!validate(change)) throw Error('diff: ' + JSON.stringify(validate.errors) + JSON.stringify(change));
}
const input = ajv.compile(tool('trellis_rules_explain').inputSchema);
if (!input(explainInput)) throw Error('explain input: ' + JSON.stringify(input.errors));
"#;
    let explain_input = json!({"schemaVersion":1,"rule":"one-owner",
        "target":instances[0]["target"],"destination":instances[0]["destination"]});
    let mut child = Command::new("node")
        .args(["-e", script])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node is required by tools/verify");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&json!([instances, changes, explain_input])).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An endpoint access rule with no `[[centralize]]`: only `web/api/**` may call the item route.
fn access_only() -> String {
    format!(
        "{LAYERS}[layers.api]\norder = 3\npaths = [\"web/api/**\"]\n[[access_rules]]\nid = \"items-via-api\"\nselect = [{{resource = \"endpoint\", path_template = \"/api/items/{{id}}\"}}]\nallow_only_from = [\"api\"]\n"
    )
}

fn access_changes(diff: &Value, field: &str) -> Vec<(String, Value)> {
    diff[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "items-via-api")
        .map(|row| {
            (
                row["source"]["path"].as_str().unwrap().to_owned(),
                row["reasons"].clone(),
            )
        })
        .collect()
}

#[test]
fn an_access_only_endpoint_deviation_that_becomes_unresolved_is_not_fixed() {
    // #1500 review: without `[[centralize]]`, a forbidden caller whose call becomes unreadable
    // or loses its route is uncertain, never fixed. Each source's unresolved endpoint calls are
    // the diff's unknown evidence.
    let text = access_only();
    let base = check(
        &text,
        &snapshot(&[("srv/app.js", SERVER), ("web/page.js", GET_ITEM)]),
    );
    assert_eq!(base[UNRESOLVED_ENDPOINT_CALLS], json!([]), "{base}");
    for head_files in [
        vec![
            ("srv/app.js", SERVER),
            (
                "web/page.js",
                "export function load(url) { return fetch(url); }\n",
            ),
        ],
        vec![
            (
                "srv/app.js",
                "const express = require(\"express\");\nconst app = express();\n",
            ),
            ("web/page.js", GET_ITEM),
        ],
    ] {
        let head = check(&text, &snapshot(&head_files));
        let calls = head[UNRESOLVED_ENDPOINT_CALLS].as_array().unwrap();
        assert_eq!(calls.len(), 1, "{head}");
        assert_eq!(calls[0]["target"]["path"], "web/page.js");
        assert_eq!(calls[0]["calls"], 1);
        // No access row, and no centralize row, carries it.
        assert!(
            rows(&head, "instances", "items-via-api").is_empty(),
            "{head}"
        );
        let diff = diff_of(&base, &head);
        assert!(access_changes(&diff, "fixed").is_empty(), "{diff}");
        assert_eq!(
            access_changes(&diff, "unconfirmed"),
            vec![("web/page.js".to_owned(), json!(["unknownRise"]))],
            "{diff}"
        );
    }
    // A file without an endpoint selector reports no such field (acceptance 7).
    let plain = check(
        &centralize("file", "any"),
        &snapshot(&[("srv/app.js", SERVER)]),
    );
    assert!(plain.get(UNRESOLVED_ENDPOINT_CALLS).is_none());
}

#[test]
fn a_scoped_diff_guards_with_co_owners_outside_its_scope() {
    // #1500 review: the guards are checkout-wide whatever sources the diff reports.
    let text = centralize("file", "any");
    let base_all = check(
        &text,
        &snapshot(&[
            ("srv/app.js", SERVER),
            ("web/a.js", GET_ITEM),
            ("web/b.js", GET_ITEM),
        ]),
    );
    let scope = ["web/a.js".to_owned()];
    let base_scoped = check_paths(
        &text,
        &snapshot(&[
            ("srv/app.js", SERVER),
            ("web/a.js", GET_ITEM),
            ("web/b.js", GET_ITEM),
        ]),
        &scope,
    );
    let standing = no_standing(&["web/a.js", "web/b.js"]);
    let scoped_diff = |base: (&Value, Option<&Value>), head: (&Value, Option<&Value>)| {
        super::super::diff(
            DiffSide {
                check: base.0,
                standing: &standing,
                workspace: None,
                guards: base.1,
                explain: true,
            },
            DiffSide {
                check: head.0,
                standing: &standing,
                workspace: None,
                guards: head.1,
                explain: true,
            },
            &mut || Ok(()),
        )
        .unwrap()
    };
    for (partner, reason) in [
        (
            "export function load(url) { return fetch(url); }\n",
            "unknownRise",
        ),
        ("function broken( {\n", "partialFile"),
    ] {
        let files = [
            ("srv/app.js", SERVER),
            ("web/a.js", GET_ITEM),
            ("web/b.js", partner),
        ];
        let head_all = check(&text, &snapshot(&files));
        let head_scoped = check_paths(&text, &snapshot(&files), &scope);
        // The scoped rows alone would confirm a fix: b.js is not in them.
        let unguarded = scoped_diff((&base_scoped, None), (&head_scoped, None));
        assert_eq!(changed(&unguarded, "fixed").len(), 1, "{unguarded}");
        let guarded = scoped_diff(
            (&base_scoped, Some(&base_all)),
            (&head_scoped, Some(&head_all)),
        );
        assert!(changed(&guarded, "fixed").is_empty(), "{guarded}");
        let unconfirmed = changed(&guarded, "unconfirmed");
        assert_eq!(unconfirmed.len(), 1, "{guarded}");
        assert_eq!(unconfirmed[0].0, "web/a.js");
        assert!(
            unconfirmed[0]
                .1
                .as_array()
                .unwrap()
                .contains(&json!(reason)),
            "{guarded}"
        );
        // Only the scoped source is reported.
        assert!(guarded.to_string().contains("web/a.js"));
        assert!(
            changed(&guarded, "unconfirmed")
                .iter()
                .all(|(path, _)| path == "web/a.js")
        );
    }
}

#[test]
fn a_written_trace_is_a_read_and_stays_unreadable_for_interfaces() {
    // #1273 ruled TRACE a read (OQ-6); #788 readers still see no method for it.
    let python = "import requests\n\ndef probe():\n    requests.request(\"TRACE\", \"http://localhost:8080/api/items/1\")\n";
    let script =
        "export function probe() { return fetch(\"/api/items/1\", { method: \"TRACE\" }); }\n";
    let files = [
        ("srv/app.js", SERVER),
        ("web/a.js", POST_ITEM),
        ("tools/probe.py", python),
        ("web/probe.js", script),
    ];
    let shot = snapshot(&files);
    // Under `access = "write"` a known read is left out, unknown or not.
    let data = check(&centralize("file", "write"), &shot);
    assert_eq!(
        rows(&data, "instances", "one-owner"),
        expect(&[("web/a.js", "POST /api/items", "conforms", json!(1))]),
        "{data}"
    );
    // Under `any` it is an unmatched call, whose request names its method.
    let data = check(&centralize("file", "any"), &shot);
    for path in ["tools/probe.py", "web/probe.js"] {
        let row = data["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["rule"] == "one-owner" && row["target"]["path"] == path)
            .unwrap_or_else(|| panic!("{path}: {data}"));
        assert_eq!(row["status"], "unknown");
        assert_eq!(row["unresolved"], json!(["endpoint_unmatched"]), "{row}");
        assert_eq!(row["evidence"][0]["request"]["method"], "TRACE");
    }
    // The extraction keeps TRACE out of `method`, as #788 always read it.
    let config = parse(&centralize("file", "any")).unwrap();
    let extraction = crate::interfaces::extract_keeping(
        &shot,
        config.interface_wrappers(),
        &BTreeMap::new(),
        &crate::interfaces::rust_crates_for_tests(&shot),
        &mut Work::new(usize::MAX),
        None,
        None,
        false,
        &mut || Ok(()),
    )
    .unwrap()
    .0;
    let traced: Vec<_> = extraction
        .calls
        .iter()
        .filter(|call| call.other_method.is_some())
        .collect();
    assert_eq!(traced.len(), 2);
    assert!(traced.iter().all(|call| call.method.is_none()));
}
