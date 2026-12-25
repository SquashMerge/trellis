#![cfg(feature = "test-support")]
//! Rules reads across two revisions of one checkout: an older pin keeps the nested apps it
//! had, and a rules diff's hint is an Explore call that explains the row at its own revision.
use crate::explore_catalog::{Checkout, Session, rows, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use serde_json::{Value, json};
use std::fs;
use trellis::mcp::catalog::ToolSet;
use trellis::model::IndexPin;

/// Publish the checkout's current files as its next revision.
fn republish(temp: &std::path::Path, root: &std::path::Path) -> IndexPin {
    use trellis::store::Store;
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp, root));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.to_path_buf()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let pin = store
        .publish_native(
            &graph,
            &capture,
            &native,
            &writer,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    drop(writer);
    pin
}

/// A checkout with two retained revisions: `before`, then `edits` over it.
async fn two_revisions(
    before: &[(&str, &str)],
    edits: &[(&str, &str)],
) -> (Checkout, IndexPin, IndexPin) {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), before);
    let base = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    for (path, text) in edits {
        fs::write(identity.root.join(path), text).unwrap();
    }
    let head = republish(temp.path(), &identity.root);
    assert!(head.index_revision > base.index_revision);
    let checkout = Checkout::published(temp, identity, topology).await;
    (checkout, base, head)
}

/// The rules diff from `base` to the head, as `trellis rules diff --base` answers it. The
/// base is an older revision that the owner builds on request.
async fn diff(checkout: &Checkout, base: IndexPin) -> Value {
    let runtime = checkout.runtime().await;
    tokio::task::spawn_blocking(move || {
        let arguments = json!({"base":base});
        runtime.await_architecture_tool(
            "diff",
            &arguments,
            trellis::testing::HANG_BACKSTOP,
            &mut || Ok(()),
        );
        let (response, _) = runtime.evidence_response().unwrap();
        runtime
            .architecture_tool(&response, "diff", &arguments, &mut || Ok(()))
            .unwrap()
    })
    .await
    .unwrap()
}

/// Makes the call of a diff row's hint: the one instance it explains, at the hint's basis.
fn explained(session: &mut Session, change: &Value, basis: IndexPin) -> Value {
    // The raw answer names the call as the older explain tool took it, until #1903 removes it.
    let hint = &change["nextCall"]["arguments"];
    assert_eq!(hint["expectedBasis"], json!(basis), "{change}");
    let mut instance = json!({"target":hint["target"]});
    if let Some(destination) = hint.get("destination") {
        instance["destination"] = destination.clone();
    }
    let answer = session.explore(
        json!({"schemaVersion":1,"target":hint["rule"],"kind":"rule",
        "instance":instance,"expectedBasis":basis,"detail":"full"}),
    );
    success(&answer);
    assert_eq!(answer["basis"], json!(basis));
    let mut instances = rows(section(&answer, "rules"), "rule_instance");
    assert_eq!(instances.len(), 1, "{answer}");
    instances.remove(0)
}

/// #1569: at an older retained pin, a nested workspace the head has since dropped is still that
/// pin's app, under its own rules file; at the head its files are the root file's. A diff
/// evaluates each side under its own revision's bundle, so the nested deviation is fixed, not
/// lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_pin_keeps_the_nested_apps_it_had() {
    let package = |name: &str, tables: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
    };
    let (checkout, base, _) = two_revisions(
        &[
            ("Cargo.toml", &package("outer", "")),
            ("src/main.rs", "fn main() {}\n"),
            ("inner/Cargo.toml", &package("inner", "[workspace]\n")),
            (
                "inner/src/lib.rs",
                "pub mod a;\npub fn run() {\n    a::go();\n}\n",
            ),
            ("inner/src/a.rs", "pub fn go() {}\n"),
            (
                ".trellis/rules.toml",
                "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n",
            ),
            (
                "inner/.trellis/rules.toml",
                "version = 1\n[layers.visible]\norder = 2\npaths = [\"src/lib.rs\"]\n\
                 [layers.tooling]\norder = 1\npaths = [\"src/a.rs\"]\n",
            ),
        ],
        // The head makes `inner` a member of the root workspace: no nested app any more.
        &[
            (
                "Cargo.toml",
                &package("outer", "[workspace]\nmembers = [\"inner\"]\n"),
            ),
            ("inner/Cargo.toml", &package("inner", "")),
        ],
    )
    .await;
    let pair = |check: &Value| -> Value {
        let row = check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["rule"] == "$layers"
                    && row["target"]["path"] == "inner/src/lib.rs"
                    && row["destination"]["path"] == "inner/src/a.rs"
            })
            .unwrap_or_else(|| panic!("{check}"));
        json!([row["sourceLayer"], row["destinationLayer"], row["status"]])
    };
    let old = checkout.whole("check", json!({"expectedBasis":base})).await;
    assert_eq!(
        pair(&old),
        json!(["inner:visible", "inner:tooling", "deviates"])
    );
    let now = checkout.whole("check", json!({})).await;
    assert_eq!(pair(&now), json!(["all", "all", "conforms"]));
    assert_ne!(
        old["rulesFile"]["contentHash"],
        now["rulesFile"]["contentHash"]
    );
    let diff = diff(&checkout, base).await;
    assert_eq!(diff["counts"]["fixed"], 1, "{diff}");
}

/// #1269: a declared, never imported package is a `$declarations` deviation. A declaration
/// added since the base is new in the diff, and its hint explains it by its destination.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_declaration_is_explained_by_its_package_destination() {
    const APP: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    const LIB: &str = "crates/app/src/lib.rs";
    let (checkout, base, head) = two_revisions(
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/app/Cargo.toml", APP),
            (LIB, "pub fn run() {}\n"),
            (
                ".trellis/rules.toml",
                "version = 1\n[external_policy]\ndeny = [{ language = \"rust\", package = \"axum\", stdlib = false, declarations = true }]\n",
            ),
        ],
        &[(
            "crates/app/Cargo.toml",
            &format!("{APP}[dependencies]\naxum = \"0.7\"\n"),
        )],
    )
    .await;
    let mut session = checkout.session(ToolSet::Default);
    let answer = session.explore(
        json!({"schemaVersion":1,"target":"$declarations","kind":"rule",
        "detail":"full"}),
    );
    success(&answer);
    let rules = section(&answer, "rules");
    let instances = rows(rules, "rule_instance");
    assert_eq!(instances.len(), 1, "{answer}");
    let row = &instances[0];
    assert_eq!(row["status"], "deviates");
    assert_eq!(row["target"]["path"], LIB);
    assert_eq!(row["destination"]["kind"], "externalPackage");
    assert_eq!(row["destination"]["package"], "axum");
    assert_eq!(row["evidence"], json!([]));
    // Nothing is omitted, so the row points to no further call.
    assert!(row.get("nextCall").is_none(), "{row}");
    // The package's manifest evidence comes with it.
    let packages = rows(rules, "rule_external_package");
    assert_eq!(packages.len(), 1, "{answer}");
    assert_eq!(packages[0]["identity"], row["destination"]);
    let evidence = &packages[0]["evidence"][0];
    assert_eq!(evidence["kind"], "manifest");
    assert_eq!(evidence["path"], "crates/app/Cargo.toml");
    assert_eq!(evidence["section"], "dependencies");
    assert_eq!(evidence["key"], "axum");
    assert_eq!(evidence["versionConstraint"], "0.7");

    let diff = diff(&checkout, base).await;
    assert_eq!(diff["counts"]["new"], 1, "{diff}");
    let change = &diff["new"][0];
    assert_eq!(change["rule"], "$declarations");
    assert_eq!(change["source"]["path"], LIB);
    let instance = explained(&mut session, change, head);
    assert_eq!(instance["destination"], row["destination"]);
}

/// #1267: `$unassigned` instances page like any rule's. A file added since the base is new in
/// the diff, with no destination, and its hint explains it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_unassigned_file_is_explained_without_a_destination() {
    let (checkout, base, head) = two_revisions(
        &[
            ("src/app/main.py", "def main():\n    pass\n"),
            ("src/new_a.py", "def a():\n    pass\n"),
            ("src/new_b.py", "def b():\n    pass\n"),
            ("tests/test_a.py", "def test_a():\n    pass\n"),
            (
                ".trellis/rules.toml",
                "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n[layers.app]\norder = 1\npaths = [\"src/app/**\"]\n",
            ),
        ],
        &[("src/new_c.py", "def c():\n    pass\n")],
    )
    .await;
    let mut session = checkout.session(ToolSet::Default);
    let (mut paths, mut offset) = (Vec::new(), json!(0));
    while !offset.is_null() {
        let page = session.explore(
            json!({"schemaVersion":1,"target":"$unassigned","kind":"rule",
            "aspects":["rules"],"detail":"full","limit":1,"offset":offset}),
        );
        success(&page);
        let rules = section(&page, "rules");
        for row in rows(rules, "rule_instance") {
            assert_eq!(row["status"], "deviates", "{row}");
            assert!(row["destination"].is_null(), "{row}");
            paths.push(row["target"]["path"].as_str().unwrap().to_owned());
        }
        offset = rules["page"]["nextOffset"].clone();
    }
    paths.sort();
    assert_eq!(paths, ["src/new_a.py", "src/new_b.py", "src/new_c.py"]);

    let diff = diff(&checkout, base).await;
    assert_eq!(diff["counts"]["new"], 1, "{diff}");
    let change = &diff["new"][0];
    assert_eq!(change["rule"], "$unassigned");
    assert_eq!(change["source"]["path"], "src/new_c.py");
    assert!(
        change["destination"].is_null() && change["sid"].is_null(),
        "{change}"
    );
    let instance = explained(&mut session, change, head);
    assert_eq!(instance["target"]["path"], "src/new_c.py");
    assert_eq!(instance["status"], "deviates");
}
