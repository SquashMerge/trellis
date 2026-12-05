//! #1273 (#1500 review): a rules diff scoped to some sources still guards every co-owner of a
//! resource, through the diff entry point that `trellis_rules_diff` and `rules diff` use.
use super::*;
use crate::indexer::{IndexOptions, index_workspace_bundle};
use crate::store::Store;
use std::{fs, sync::atomic::AtomicBool};

const RULES: &str = "version = 1\n[layers.srv]\norder = 1\npaths = [\"srv/**\"]\n[layers.web]\norder = 2\npaths = [\"web/**\"]\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"file\"\n";
const SERVER: &str = "const express = require(\"express\");\nconst app = express();\napp.get(\"/api/items/:id\", h);\nfunction h() {}\n";
const GET_ITEM: &str = "export function load(id) { return fetch(\"/api/items/\" + id); }\n";

/// The same layers with no resource rule.
const PLAIN: &str = "version = 1\n[layers.srv]\norder = 1\npaths = [\"srv/**\"]\n[layers.web]\norder = 2\npaths = [\"web/**\"]\n";

/// A published checkout of `files` and the rules, with its architecture core.
fn side(files: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Store) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files.iter().chain([&(".trellis/rules.toml", RULES)]) {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let store =
        crate::testing::retry_admission(|| Store::open_for_tests(state.path(), root.path()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.path().into()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    store
        .publish_native(
            &graph,
            &capture,
            &native,
            &store.writer().unwrap(),
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    (state, root, store)
}

/// The diff of `base` and `head`, scoped to `paths`, as the diff entry point evaluates it.
fn scoped_diff(base: &Store, head: &Store, paths: &[&str]) -> serde_json::Value {
    diff_under(RULES, base, head, paths)
}

/// [`scoped_diff`] under the rules `text`.
fn diff_under(text: &str, base: &Store, head: &Store, paths: &[&str]) -> serde_json::Value {
    let config = crate::rules::parse(text).unwrap();
    let (base, head) = (
        base.evidence_response().unwrap(),
        head.evidence_response().unwrap(),
    );
    let core = |response: &EvidenceResponse| {
        let pin = response.selected_pin(None).unwrap();
        response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap()
    };
    let (base_core, head_core) = (core(&base), core(&head));
    let parsed =
        EvidenceResponse::architecture_arguments("check", &serde_json::json!({"paths": paths}))
            .unwrap();
    let input = |response, core| DiffInput {
        response,
        config: &config,
        core,
        workspace: None,
        explain: true,
    };
    EvidenceResponse::rules_diff_of(
        &parsed,
        input(&base, &base_core),
        input(&head, &head_core),
        &mut || Ok(()),
    )
    .unwrap()
}

fn sources(diff: &serde_json::Value, field: &str) -> Vec<(String, serde_json::Value)> {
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
fn a_scoped_diff_keeps_the_guards_of_co_owners_outside_its_scope() {
    let (_s, _r, base) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    for (partner, reason) in [
        // b.js's call became unresolved.
        (
            "export function load(url) { return fetch(url); }\n",
            "unknownRise",
        ),
        // b.js became partial.
        ("function broken( {\n", "partialFile"),
    ] {
        let (_s, _r, head) = side(&[
            ("srv/app.js", SERVER),
            ("web/a.js", GET_ITEM),
            ("web/b.js", partner),
        ]);
        let diff = scoped_diff(&base, &head, &["web/a.js"]);
        assert!(sources(&diff, "fixed").is_empty(), "{diff}");
        let unconfirmed = sources(&diff, "unconfirmed");
        assert_eq!(unconfirmed.len(), 1, "{diff}");
        assert_eq!(unconfirmed[0].0, "web/a.js");
        assert!(
            unconfirmed[0]
                .1
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(reason)),
            "{diff}"
        );
        // The unscoped diff says the same of a.js, and also reports b.js.
        let whole = scoped_diff(&base, &head, &[]);
        assert!(sources(&whole, "fixed").is_empty(), "{whole}");
        assert!(
            sources(&whole, "unconfirmed")
                .iter()
                .any(|(path, _)| path == "web/b.js"),
            "{whole}"
        );
    }
    // A real fix in scope is still confirmed: b.js now calls through a.js.
    let (_s, _r, head) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        (
            "web/b.js",
            "import { load } from \"./a\";\nexport const show = load;\n",
        ),
    ]);
    let diff = scoped_diff(&base, &head, &["web/a.js"]);
    assert_eq!(
        sources(&diff, "fixed"),
        vec![("web/a.js".to_owned(), serde_json::json!([]))],
        "{diff}"
    );
}

/// #1500 review: only a resource rule makes a scoped diff evaluate each side checkout-wide.
#[test]
fn a_scoped_diff_without_a_resource_rule_evaluates_its_sources_only() {
    let (_s, _r, base) = side(&[("srv/app.js", SERVER), ("web/a.js", GET_ITEM)]);
    let (_s, _r, head) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    let wide = || super::WIDE_DIFF_CHECKS.with(std::cell::Cell::get);
    let before = wide();
    diff_under(PLAIN, &base, &head, &["web/a.js"]);
    diff_under(PLAIN, &base, &head, &[]);
    assert_eq!(wide(), before, "no resource rule: scoped sources only");
    // With one, each side of a scoped diff is evaluated checkout-wide once; an unscoped diff
    // needs no second pass.
    scoped_diff(&base, &head, &[]);
    assert_eq!(wide(), before);
    scoped_diff(&base, &head, &["web/a.js"]);
    assert_eq!(wide(), before + 2);
}
