#![cfg(feature = "test-support")]
//! #1688: file-level references answers carry their own completeness, scoped to the sites
//! and searched documents of the answer, not to the checkout.
use crate::explore_catalog::{Checkout, Session, expanded_rows, section, success};
use crate::graph_fixtures::{Spec, bind};
use serde_json::{Value, json};

const RULES: &str = "version = 1\n\
[layers.core]\norder = 1\npaths = [\"src/provider.rs\"]\n\
[layers.rest]\norder = 2\npaths = [\"src/lib.rs\", \"src/facade.rs\", \"src/consumer.rs\", \"src/missing.rs\", \"src/clean.rs\"]\n";

/// `consumer.rs` names `provider.rs` only through `facade.rs`'s alias, once in ordinary
/// syntax and once inside an opaque macro token tree; `missing.rs` has an unresolved
/// import; `clean.rs` references nothing.
fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod provider;\npub mod facade;\npub mod consumer;\npub mod missing;\npub mod clean;\n",
        ),
        ("src/provider.rs", "pub struct Original;\n"),
        (
            "src/facade.rs",
            "pub use crate::provider::Original as Renamed;\n",
        ),
        (
            "src/consumer.rs",
            "use crate::facade::Renamed;\npub fn make() -> Renamed {\n    hide!(crate::facade::Renamed);\n    Renamed\n}\n",
        ),
        (
            "src/missing.rs",
            "use crate::nowhere::Thing;\npub fn lost() {}\n",
        ),
        ("src/clean.rs", "pub fn clean() -> u32 {\n    1\n}\n"),
        (".trellis/rules.toml", RULES),
    ]
}

/// The `references` section of a file, all of it. The sources of `out` are the file's alone.
fn file_references(session: &mut Session, path: &str) -> Value {
    let answer = session.explore(json!({"schemaVersion":1,"target":path,"kind":"file",
        "aspects":["references"],"detail":"full"}));
    success(&answer);
    section(&answer, "references").clone()
}

fn codes(labels: &Value) -> Vec<&str> {
    labels["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|warning| warning["code"].as_str().unwrap())
        .collect()
}

fn gap_paths(completeness: &Value) -> Vec<&str> {
    completeness["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gap| gap["path"].as_str().unwrap())
        .collect()
}

/// Outbound answers: a clean file is complete; an opaque token tree makes its own file's
/// answer partial with a located, coded gap; an unresolved import is an unproven site, not a
/// gap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_scopes_outbound_answers() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session();
    let mut out = |path: &str| {
        let references = file_references(&mut session, path);
        references["meta"]["references"]["out"].clone()
    };

    let clean = out("src/clean.rs");
    assert_eq!(clean["completeness"]["status"], "complete", "{clean}");
    assert_eq!(
        clean["completeness"]["limits"],
        json!(["structuralConventions", "rustNames"])
    );

    let consumer = out("src/consumer.rs");
    let completeness = &consumer["completeness"];
    assert_eq!(completeness["status"], "partial", "{consumer}");
    assert_eq!(completeness["gapDocuments"], 1);
    assert_eq!(completeness["gaps"][0]["path"], "src/consumer.rs");
    assert_eq!(completeness["gaps"][0]["line"], 3);
    assert_eq!(completeness["gaps"][0]["cause"], "opaqueMacros");
    assert_eq!(
        completeness["gapCauses"],
        json!([{"cause":"opaqueMacros","count":1}])
    );
    assert!(completeness["boundSites"].as_u64().unwrap() > 0);

    let missing = out("src/missing.rs");
    let completeness = &missing["completeness"];
    assert_eq!(completeness["gapDocuments"], 0, "{missing}");
    assert_eq!(
        completeness["unprovenSites"],
        missing["counts"]["unresolvedSites"]
    );
    assert!(completeness["unprovenSites"].as_u64().unwrap() > 0);
    assert_eq!(completeness["status"], "partial");
}

/// #1958: a path or an import in a measured macro is source no structural reference is read
/// from, so its file is a gap in both directions, there. That includes the macro's own path,
/// of the standard library too. A macro without one leaves its file complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_in_a_measured_macro_is_a_gap() {
    let mut files = vec![
        (
            "Cargo.toml",
            "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/a/b.rs", "pub fn f() -> u8 {\n    1\n}\n"),
        ("src/a/mod.rs", "pub mod b;\n"),
    ];
    let gaps = [
        (
            "value",
            "pub fn go() -> usize {\n    vec![crate::a::b::f].len()\n}\n",
        ),
        (
            "call",
            "pub fn go() -> String {\n    format!(\"{}\", crate::a::b::f())\n}\n",
        ),
        (
            "nested",
            "pub fn go() {\n    assert_eq!(vec![crate::a::b::f()], [1]);\n}\n",
        ),
        (
            "qualified",
            "pub fn go() -> String {\n    std::format!(\"{}\", crate::a::b::f())\n}\n",
        ),
        ("own", "pub fn go() {\n    std::println!(\"x\");\n}\n"),
        (
            "group",
            "pub fn go() -> usize {\n    vec![{ use super::{a}; a::b::f }].len()\n}\n",
        ),
        (
            "glob",
            "pub fn go() -> usize {\n    vec![{ use super::*; VALUE }].len()\n}\n",
        ),
    ];
    let complete = [
        (
            "numbers",
            "pub fn go() -> usize {\n    vec![1, 2].len()\n}\n",
        ),
        (
            "text",
            "pub fn go() {\n    println!(\"x\");\n    println!(\"a::b\"); // a::b\n}\n",
        ),
        (
            "name",
            "use crate::a::b::f;\npub fn go() -> usize {\n    vec![f].len()\n}\n",
        ),
        (
            "turbofish",
            "pub fn go(x: &str) {\n    println!(\"{}\", x.parse::<u8>().is_ok());\n}\n",
        ),
    ];
    let mut lib = "pub mod a;\npub const VALUE: u8 = 1;\n".to_owned();
    let mut paths = Vec::new();
    for (name, _) in gaps.iter().chain(&complete) {
        lib.push_str(&format!("pub mod {name};\n"));
        paths.push(format!("src/{name}.rs"));
    }
    files.push(("src/lib.rs", &lib));
    for ((_, text), path) in gaps.iter().chain(&complete).zip(&paths) {
        files.push((path, text));
    }
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    for (at, path) in paths.iter().enumerate() {
        let references = file_references(&mut session, path);
        let completeness = &references["meta"]["references"]["out"]["completeness"];
        assert_eq!(completeness["unprovenSites"], 0, "{path}: {references}");
        if at < gaps.len() {
            assert_eq!(completeness["status"], "partial", "{path}: {references}");
            assert_eq!(
                completeness["gaps"],
                json!([{"path":path,"line":2,"cause":"opaqueMacros"}])
            );
        } else {
            assert_eq!(completeness["status"], "complete", "{path}: {references}");
        }
    }
    let references = file_references(&mut session, "src/a/b.rs");
    let incoming = &references["meta"]["references"]["in"]["completeness"];
    assert_eq!(incoming["status"], "partial", "{references}");
    assert_eq!(incoming["gapDocuments"], gaps.len(), "{references}");
}

/// #1958: a fresh binding of a call in a measured macro is listed, and the file stays a gap:
/// nothing is known about the macro's other path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bound_call_in_a_macro_is_listed_and_its_file_stays_a_gap() {
    for bound in [false, true] {
        let mut spec = Spec::new(&[
            (
                "src/lib.rs",
                "pub mod high;\npub mod low;\npub mod other;\n",
            ),
            ("src/high.rs", "pub fn upper() -> u8 {\n    1\n}\n"),
            (
                "src/low.rs",
                "pub fn lower() -> String {\n    format!(\"{}{}\", crate::high::upper(), crate::other::VALUE)\n}\n",
            ),
            ("src/other.rs", "pub const VALUE: u8 = 1;\n"),
        ]);
        if bound {
            spec.bindings = vec![bind("lower", 0, "upper")];
        }
        let checkout = crate::explore_short::published(&spec).await;
        let mut session = checkout.session();
        for (path, listed) in [("src/high.rs", bound), ("src/other.rs", false)] {
            let references = file_references(&mut session, path);
            let users = references["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| {
                    row["row"]["view"] == "in"
                        && row["row"]["value"]["source"]["path"] == "src/low.rs"
                })
                .count();
            assert_eq!(users, usize::from(listed), "{path}: {references}");
            let incoming = &references["meta"]["references"]["in"]["completeness"];
            assert_eq!(incoming["status"], "partial", "{path}: {references}");
            assert_eq!(
                incoming["gaps"],
                json!([{"path":"src/low.rs","line":2,"cause":"opaqueMacros"}]),
                "{path}: {references}"
            );
        }
    }
}

/// Inbound answers: any uncovered region in the searched sources counts, even one that
/// reaches the file only through an alias and spells neither its path nor its names, and an
/// unresolved site in them is unproven although it is no row of the answer. The section
/// labels combine both directions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_scopes_inbound_answers() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session();
    let answer = explore.explore(
        json!({"schemaVersion":1,"target":"src/provider.rs","aspects":["references"],"detail":"full"}),
    );
    success(&answer);
    let references = section(&answer, "references");
    let out = &references["meta"]["references"]["out"]["completeness"];
    let incoming = &references["meta"]["references"]["in"]["completeness"];
    assert_eq!(out["status"], "complete", "{answer}");
    assert_eq!(incoming["status"], "partial", "{answer}");
    assert!(
        gap_paths(incoming).contains(&"src/consumer.rs"),
        "{incoming}"
    );
    assert!(
        incoming["unprovenSites"].as_u64().unwrap() > 0,
        "{incoming}"
    );
    assert!(
        references["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["row"]["value"]["source"]["path"] != "src/missing.rs"),
        "the unresolved candidate is counted, not listed: {answer}"
    );
    assert_eq!(references["meta"]["labels"]["partial"], true);
    assert_eq!(
        references["meta"]["labels"]["warnings"][0]["code"],
        "coverageIncomplete"
    );
    // #1790: each view's first row carries its own header's status; the inbound one is
    // partial while the outbound one is complete, and the answer is smaller than its
    // pre-#1740 shape for the same rows.
    crate::list_status::assert_section_marked(references);
    crate::list_status::assert_smaller_than_pre_1740(&answer);
    let first_in = references["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["row"]["view"] == "in")
        .expect("an inbound row");
    assert_eq!(
        first_in["row"]["list"],
        crate::list_status::marker(incoming, false),
        "{answer}"
    );
    assert_eq!(first_in["row"]["list"]["status"], "partial", "{answer}");

    // Searched sources without gaps or unresolved sites: both directions are complete.
    let narrow = explore.explore(json!({"schemaVersion":1,"target":"src/provider.rs",
        "aspects":["references"],"detail":"full","paths":["src/provider.rs","src/facade.rs"]}));
    success(&narrow);
    let references = section(&narrow, "references");
    let incoming = &references["meta"]["references"]["in"]["completeness"];
    assert_eq!(incoming["status"], "complete", "{narrow}");
    assert!(incoming["boundSites"].as_u64().unwrap() > 0, "{narrow}");
    assert_eq!(references["meta"]["labels"]["partial"], false, "{narrow}");
}

/// #1956: a file that imports a Python submodule by name is one of its users, under an alias
/// and beside other names. The answer is complete until a statement has a name nothing proves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_names_the_importers_of_a_python_submodule() {
    for (extra, status) in [("", "complete"), ("from pkg import missing\n", "partial")] {
        let late = format!("def late():\n    from . import util as u\n    return u\n{extra}");
        let checkout = Checkout::with_files(&[
            ("pkg/__init__.py", "def helper(): pass\n"),
            ("pkg/util.py", "def run(): pass\n"),
            ("pkg/late.py", &late),
            ("app.py", "from pkg import helper, util\nutil.run()\n"),
        ])
        .await;
        let mut session = checkout.session();
        let references = file_references(&mut session, "pkg/util.py");
        let users: std::collections::BTreeSet<_> = expanded_rows(&references)
            .iter()
            .filter(|row| row["type"] == "reference_production" && row["row"]["view"] == "in")
            .map(|row| {
                row["row"]["value"]["source"]["path"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            users,
            std::collections::BTreeSet::from(["app.py".to_owned(), "pkg/late.py".to_owned()]),
            "{references}"
        );
        let incoming = &references["meta"]["references"]["in"]["completeness"];
        assert_eq!(incoming["status"], status, "{references}");
    }
}

/// #1959: a file that imports a Rust module by name is one of its users, and no longer one of
/// the file that declares the module.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_names_the_importers_of_a_rust_module() {
    let checkout = Checkout::with_files(&[
        ("src/lib.rs", "mod a;\nmod user;\n"),
        ("src/a/mod.rs", "pub mod b;\n"),
        ("src/a/b.rs", "pub fn run() {}\n"),
        ("src/user.rs", "use crate::a::b as part;\n"),
    ])
    .await;
    let mut session = checkout.session();
    for (path, users) in [
        ("src/a/b.rs", vec!["src/user.rs"]),
        ("src/a/mod.rs", vec![]),
    ] {
        let references = file_references(&mut session, path);
        let rows = expanded_rows(&references);
        let found: Vec<_> = rows
            .iter()
            .filter(|row| row["type"] == "reference_production" && row["row"]["view"] == "in")
            .map(|row| row["row"]["value"]["source"]["path"].as_str().unwrap())
            .collect();
        assert_eq!(found, users, "{references}");
        let incoming = &references["meta"]["references"]["in"]["completeness"];
        assert_eq!(incoming["status"], "complete", "{references}");
    }
}

/// A layer's observed users carry their own completeness, beside an unchanged rules section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_covers_observed_users() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session();
    let answer = explore.explore(
        json!({"schemaVersion":1,"target":"core","kind":"layer","aspects":["rules"],
            "detail":"full"}),
    );
    success(&answer);
    let rules = section(&answer, "rules");
    let users = &rules["meta"]["references"]["users"]["completeness"];
    assert_eq!(users["status"], "partial", "{answer}");
    assert!(gap_paths(users).contains(&"src/consumer.rs"), "{users}");
    assert!(rules["meta"]["references"]["out"].is_null());
    assert!(rules["meta"]["references"]["in"].is_null());
    // #1790: only the first observed user carries the users' status, beside the rules
    // section's other rows; the answer is smaller than its pre-#1740 shape.
    crate::list_status::assert_section_marked(rules);
    crate::list_status::assert_smaller_than_pre_1740(&answer);
    if let Some(user) = rules["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["type"] == "observed_user")
    {
        assert_eq!(user["row"]["list"]["status"], "partial", "{answer}");
    }
}

/// The whole checkout's sums carry the same summary by app and by directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_is_whole_on_every_mode() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session();
    let mut structure = |fields: Value| {
        let mut arguments = json!({"schemaVersion":1,"aspects":["structure"],"detail":"full"});
        let all = arguments.as_object_mut().unwrap();
        all.extend(fields.as_object().unwrap().clone());
        let answer = session.explore(arguments);
        success(&answer);
        let structure = section(&answer, "structure");
        (
            structure["meta"]["references"]["out"]["completeness"].clone(),
            structure["meta"]["labels"].clone(),
        )
    };
    let (whole, labels) = structure(json!({"target":".","kind":"workspace"}));
    assert_eq!(whole["status"], "partial", "{whole}");
    assert_eq!(gap_paths(&whole), ["src/consumer.rs"], "{whole}");
    assert_eq!(labels["partial"], true, "{labels}");
    assert_eq!(codes(&labels)[0], "coverageIncomplete", "{labels}");
    // Every source is in `src`.
    for depth in [json!({}), json!({"depth":1})] {
        let mut fields = json!({"target":"src","kind":"directory"});
        let all = fields.as_object_mut().unwrap();
        all.extend(depth.as_object().unwrap().clone());
        assert_eq!(
            structure(fields),
            (whole.clone(), labels.clone()),
            "{depth}"
        );
    }
}

/// A requested source admitted without its text (#576) has no site rows and is still a
/// gap document, with its cause.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_counts_an_unread_source_as_a_gap() {
    let temp = tempfile::tempdir().unwrap();
    let files: [(&str, &[u8]); 3] = [
        (
            "Cargo.toml",
            b"[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", b"pub mod unread;\n"),
        ("src/unread.rs", b"fn unread() {}\n\xff"),
    ];
    let (identity, topology) =
        crate::mcp_protocol::published_inactive_checkout_bytes(temp.path(), &files);
    let checkout = Checkout::published(temp, identity, topology).await;
    let references = file_references(&mut checkout.session(), "src/unread.rs");
    let unread = &references["meta"]["references"]["out"];
    let completeness = &unread["completeness"];
    assert_eq!(completeness["status"], "partial", "{unread}");
    assert_eq!(completeness["gapDocuments"], 1);
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/unread.rs","line":1,"cause":"notUtf8"}])
    );
    assert_eq!(
        completeness["gapCauses"],
        json!([{"cause":"notUtf8","count":1}])
    );
    let labels = &references["meta"]["labels"];
    assert_eq!(labels["partial"], true);
    assert_eq!(codes(labels)[0], "coverageIncomplete");
}

/// An unresolved site in one of the destinations' own files can be a missing row of the
/// relation: with M = {consumer.rs, provider.rs} and S = {consumer.rs}, an import through a
/// facade outside M that the facade does not forward is unproven, and the same unchanged
/// site becomes an observed user inside M once only the facade forwards it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_keeps_unresolved_sites_inside_the_destinations() {
    let rules = "version = 1\n\
[layers.core]\norder = 1\npaths = [\"src/consumer.rs\", \"src/provider.rs\"]\n\
[layers.rest]\norder = 2\npaths = [\"src/lib.rs\", \"src/facade.rs\"]\n";
    for (alias, forwarded) in [("Other", false), ("Renamed", true)] {
        let facade = format!("pub use crate::provider::Original as {alias};\n");
        let checkout = Checkout::with_files(&[
            (
                "Cargo.toml",
                "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "src/lib.rs",
                "pub mod provider;\npub mod facade;\npub mod consumer;\n",
            ),
            ("src/provider.rs", "pub struct Original;\n"),
            ("src/facade.rs", &facade),
            (
                "src/consumer.rs",
                "use crate::facade::Renamed;\npub fn make() -> Renamed {\n    Renamed\n}\n",
            ),
            (".trellis/rules.toml", rules),
        ])
        .await;
        let mut explore = checkout.session();
        let answer = explore.explore(json!({"schemaVersion":1,"target":"core","kind":"layer",
            "aspects":["rules"],"paths":["src/consumer.rs"],"detail":"full"}));
        success(&answer);
        let rules = section(&answer, "rules");
        let users = &rules["meta"]["references"]["users"]["completeness"];
        let observed = rules["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["type"] == "observed_user")
            .any(|row| row["row"]["value"]["target"]["path"] == "src/provider.rs");
        assert_eq!(observed, forwarded, "{answer}");
        if forwarded {
            assert_eq!(users["unprovenSites"], 0, "{answer}");
            assert!(users["boundSites"].as_u64().unwrap() > 0, "{answer}");
        } else {
            assert_eq!(users["status"], "partial", "{answer}");
            assert!(users["unprovenSites"].as_u64().unwrap() > 0, "{answer}");
        }
    }
}

/// #1790: a projection that keeps only a section's rows still tells a complete references
/// answer from a partial one, by a gap or by an unproven site, on every page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_first_rows_keep_partial_and_complete() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session();
    for (target, status, gaps) in [
        ("src/facade.rs", "complete", Some(0)),
        ("src/consumer.rs", "partial", Some(1)),
        ("src/missing.rs", "partial", None),
    ] {
        let mut arguments = json!({"schemaVersion":1,"target":target,"kind":"file",
            "aspects":["references"],"detail":"full","limit":1});
        let mut marked = false;
        loop {
            let answer = explore.explore(arguments.clone());
            success(&answer);
            let references = section(&answer, "references");
            // Each view's first row on the page has that view's status, and no other row.
            crate::list_status::assert_section_marked(references);
            let row = &references["rows"][0]["row"];
            if row["view"] == "out" {
                marked = true;
                assert_eq!(row["list"]["status"], status, "{target}: {answer}");
                if let Some(gaps) = gaps {
                    assert_eq!(row["list"]["gapDocuments"], gaps, "{target}: {answer}");
                }
            }
            let Some(next) = references["page"]["nextOffset"].as_u64() else {
                break;
            };
            arguments["offset"] = json!(next);
            arguments["expectedBasis"] = answer["basis"].clone();
        }
        assert!(marked, "{target} has an outgoing row");
    }
}

/// #1856: Explore's `paths` select sources after the target resolves. A relation they leave no
/// document to search is partial and says so; the relations they do search are unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_sections_without_a_selected_file_are_not_complete() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session();
    // A compact header (#1852) has no note: its `limits` say it, or a call list's `reasons`.
    let none = |completeness: &Value| match completeness["note"].as_str() {
        Some(note) => note.starts_with("No indexed file"),
        None => ["limits", "reasons"].iter().any(|field| {
            completeness[*field]
                .as_array()
                .is_some_and(|codes| codes.contains(&json!("noFileSelected")))
        }),
    };
    let compact_header = |header: &Value| {
        let full = &header["completeness"];
        if full.is_object() { full } else { header }.clone()
    };
    for detail in ["compact", "full"] {
        for (paths, out_none, in_none) in [
            ("nowhere/**", true, true),
            ("src/consumer.rs", true, false),
            ("src/facade.rs", true, false),
            ("src/provider.rs", false, false),
        ] {
            let answer = explore.explore(json!({"schemaVersion":1,"target":"src/provider.rs",
                "aspects":["references"],"detail":detail,"paths":[paths]}));
            success(&answer);
            let meta = &section(&answer, "references")["meta"];
            for (view, expected) in [("out", out_none), ("in", in_none)] {
                let completeness = &compact_header(&meta["references"][view]);
                assert_eq!(none(completeness), expected, "{view} {paths}: {answer}");
                if expected {
                    assert_eq!(completeness["status"], "partial", "{view}: {answer}");
                }
            }
            // The facade is searched and has no gap, whatever `out` says.
            if paths == "src/facade.rs" {
                let incoming = &compact_header(&meta["references"]["in"]);
                assert_eq!(incoming["status"], "complete", "{answer}");
            }
            let any = out_none || in_none;
            assert_eq!(codes(&answer).contains(&"noFileSelected"), any, "{answer}");
            // The warning names the relation that had no file, so the other one isn't doubted.
            let named = answer["warnings"].to_string();
            if detail == "full" {
                assert_eq!(named.contains("outbound references"), out_none, "{answer}");
                assert_eq!(named.contains("inbound references"), in_none, "{answer}");
            }
            if any {
                if detail == "full" {
                    assert_eq!(meta["labels"]["partial"], true, "{answer}");
                }
                assert_eq!(answer["partial"], true, "{answer}");
            }
        }

        // The structure aspect sums the outbound relation, so it is no more complete (#1783).
        for (target, kind) in [("src", "directory"), ("core", "layer"), (".", "workspace")] {
            for (paths, expected) in [("nowhere/**", true), ("src/**", false)] {
                let answer = explore.explore(json!({"schemaVersion":1,"target":target,
                    "kind":kind,"aspects":["structure"],"detail":detail,"paths":[paths]}));
                success(&answer);
                let meta = &section(&answer, "structure")["meta"];
                let completeness = &compact_header(&meta["references"]["out"]);
                assert_eq!(none(completeness), expected, "{kind} {paths}: {answer}");
                assert_eq!(
                    codes(&answer).contains(&"noFileSelected"),
                    expected,
                    "{answer}"
                );
                if expected {
                    assert_eq!(completeness["status"], "partial", "{kind}: {answer}");
                    assert_eq!(answer["partial"], true, "{kind}: {answer}");
                }
            }
        }

        let users = explore.explore(json!({"schemaVersion":1,"target":"core","kind":"layer",
            "aspects":["rules"],"detail":detail,"paths":["nowhere/**"]}));
        success(&users);
        let completeness =
            &compact_header(&section(&users, "rules")["meta"]["references"]["users"]);
        assert_eq!(completeness["status"], "partial", "{users}");
        assert!(none(completeness), "{users}");
        assert!(codes(&users).contains(&"noFileSelected"), "{users}");

        for (paths, expected) in [(json!(["nowhere/**"]), true), (json!([]), false)] {
            let calls = explore.explore(json!({"schemaVersion":1,
                "target":"src/clean.rs::clean","aspects":["callers","callees"],
                "detail":detail,"paths":paths}));
            success(&calls);
            for aspect in ["callers", "callees"] {
                let completeness = crate::explore_catalog::completeness(section(&calls, aspect));
                assert_eq!(none(completeness), expected, "{aspect}: {calls}");
                if expected {
                    assert_eq!(completeness["status"], "gaps", "{aspect}: {calls}");
                }
            }
            // A reason, so no warning (#1972).
            assert!(!codes(&calls).contains(&"noFileSelected"), "{calls}");
            // The relation itself is empty: searched, it is still complete.
            if !expected {
                assert_eq!(
                    crate::explore_catalog::completeness(section(&calls, "callees"))["status"],
                    "complete",
                    "{calls}"
                );
            }
        }
    }

    // A file in the declaration's language is searched for callers, although it isn't the
    // declaration's own; its callees then have no file, and no gap of the file left out.
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub mod gap;\npub mod other;\n"),
        (
            "src/gap.rs",
            "pub fn hidden() {}\npub fn opaque() {\n    hide!(hidden());\n}\n",
        ),
        ("src/other.rs", "pub fn other() {}\n"),
    ])
    .await;
    let mut explore = checkout.session();
    for (paths, searched) in [("src/other.rs", false), ("src/gap.rs", true)] {
        let answer = explore.explore(json!({"schemaVersion":1,"target":"src/gap.rs::opaque",
            "aspects":["callers","callees"],"paths":[paths]}));
        success(&answer);
        let callers = &section(&answer, "callers")["meta"];
        assert!(
            !none(crate::explore_catalog::completeness(section(
                &answer, "callers"
            ))),
            "{answer}"
        );
        assert!(
            !callers["labels"].to_string().contains("noFileSelected"),
            "{answer}"
        );
        let completeness = crate::explore_catalog::completeness(section(&answer, "callees"));
        assert_eq!(none(completeness), !searched, "{answer}");
        assert_eq!(
            completeness["gapDocuments"],
            u64::from(searched),
            "{answer}"
        );
        assert_eq!(
            completeness["reasons"],
            json!([if searched {
                "unmeasuredSource"
            } else {
                "noFileSelected"
            }]),
            "{answer}"
        );
    }

    // Files of another language can't hold a caller, so they are no file to search either.
    let checkout = Checkout::new().await;
    let mut explore = checkout.session();
    let answer = explore.explore(json!({"schemaVersion":1,"target":"src/lib.rs::target",
        "aspects":["callers"],"paths":["web/**"]}));
    success(&answer);
    let completeness = crate::explore_catalog::completeness(section(&answer, "callers"));
    assert_eq!(completeness["status"], "gaps", "{answer}");
    assert!(none(completeness), "{answer}");
}

/// #1863: `paths` that leave out the target's own file leave `source`, `declaration` and a
/// symbol's `rules` nothing to read. Each says so and is partial, with one warning.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_sections_that_paths_leave_empty_say_so() {
    let mut files = crate::explore_catalog::files();
    files.push(("web/empty.js", ""));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        for (target, kind, aspect) in [
            ("src/main.rs::health", "symbol", "source"),
            ("src/main.rs", "file", "source"),
            ("GET /health", "endpoint", "source"),
            ("src/main.rs::health", "symbol", "declaration"),
            ("src/main.rs", "file", "declaration"),
            ("src", "directory", "declaration"),
            ("server", "layer", "declaration"),
            ("srv", "app", "declaration"),
            ("src/main.rs::health", "symbol", "rules"),
        ] {
            for (paths, empty) in [
                (json!(["nowhere/**"]), true),
                (json!(["web/**"]), true),
                (json!(["src/**"]), false),
                (json!([]), false),
            ] {
                let answer = session.explore(json!({"schemaVersion":1,"target":target,
                    "kind":kind,"aspects":[aspect],"detail":detail,"paths":paths}));
                success(&answer);
                let read = section(&answer, aspect);
                assert_eq!(read["page"]["total"] == 0, empty, "{answer}");
                let message =
                    format!("`{aspect}` is empty: `paths` leave out every file of the target.");
                let expected = match (empty, detail) {
                    (false, _) => vec![],
                    (true, "full") => vec![json!({"code":"noFileSelected","message":message,
                        "provenanceId":null})],
                    (true, _) => vec![json!({"code":"noFileSelected"})],
                };
                assert_eq!(warned(&answer, "noFileSelected"), expected, "{answer}");
                if empty {
                    assert_eq!(answer["partial"], true, "{answer}");
                }
                if empty && detail == "full" {
                    assert_eq!(read["meta"]["labels"]["partial"], true, "{answer}");
                }
            }
        }
        // A file that is empty was read.
        for paths in [json!([]), json!(["web/**"])] {
            let answer = session.explore(json!({"schemaVersion":1,"target":"web/empty.js",
                "kind":"file","aspects":["source"],"detail":detail,"paths":paths}));
            success(&answer);
            assert_eq!(section(&answer, "source")["page"]["total"], 0, "{answer}");
            assert!(!codes(&answer).contains(&"noFileSelected"), "{answer}");
            assert_ne!(answer["partial"], true, "{answer}");
        }
        // Of several sections, each one's own labels say which had no file: `callers` searched
        // another file of the language.
        let answer = session.explore(
            json!({"schemaVersion":1,"target":"src/main.rs::health","kind":"symbol",
            "aspects":["declaration","source","callers","callees","rules"],"detail":detail,
            "paths":["src/lib.rs"]}),
        );
        success(&answer);
        for (aspect, empty) in [
            ("declaration", true),
            ("source", true),
            ("callers", false),
            ("callees", true),
            ("rules", true),
        ] {
            let read = section(&answer, aspect);
            // A call list has it among its reasons (#1972).
            if ["callers", "callees"].contains(&aspect) {
                let reasons = crate::explore_catalog::reasons(read);
                assert_eq!(reasons.contains(&"noFileSelected"), empty, "{answer}");
                continue;
            }
            assert_eq!(
                warned(&read["meta"]["labels"], "noFileSelected").len(),
                usize::from(empty),
                "{aspect}: {answer}"
            );
        }
    }
}

/// The warnings of an envelope or of a section's labels that have `code`.
fn warned(labels: &Value, code: &str) -> Vec<Value> {
    let warnings = labels["warnings"].as_array().into_iter().flatten();
    warnings
        .filter(|warning| warning["code"] == code)
        .cloned()
        .collect()
}

/// #1863: over an index without files, no Explore relation is complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_relations_over_an_empty_index_are_not_complete() {
    let empty = Checkout::with_files(&[
        ("README.md", "nothing to index\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.core]\norder = 1\npaths = [\"src/**\"]\n",
        ),
    ])
    .await;
    let mut session = empty.session();
    for (target, kind, aspect, views) in [
        (".", "workspace", "structure", &["out"][..]),
        ("core", "layer", "structure", &["out"][..]),
        ("core", "layer", "references", &["out", "in"][..]),
        ("core", "layer", "rules", &["users"][..]),
    ] {
        for (paths, detail) in [
            (json!([]), "compact"),
            (json!(["src/**"]), "compact"),
            (json!([]), "full"),
            (json!(["src/**"]), "full"),
        ] {
            let answer = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
                "aspects":[aspect],"detail":detail,"paths":paths}));
            success(&answer);
            for view in views {
                let header = &section(&answer, aspect)["meta"]["references"][view];
                if detail == "compact" {
                    assert_eq!(header["status"], "partial", "{answer}");
                    let limits = header["limits"].as_array().unwrap();
                    assert!(limits.contains(&json!("indexEmpty")), "{answer}");
                    continue;
                }
                let completeness = &header["completeness"];
                assert_eq!(completeness["status"], "partial", "{answer}");
                assert_eq!(completeness["note"], "The index has no files.", "{answer}");
                assert_eq!(completeness["truncated"], false, "{answer}");
                for count in ["boundSites", "unprovenSites", "gapDocuments"] {
                    assert_eq!(completeness[count], 0, "{answer}");
                }
                assert_eq!(completeness["limits"], json!(["structuralConventions"]));
            }
            let none = json!({"code":"noFileSelected","message":"The index has no files.",
                "provenanceId":null});
            let (full, compact) = if detail == "full" {
                (vec![none], vec![])
            } else {
                (vec![], vec![json!({"code":"indexEmpty"})])
            };
            assert_eq!(warned(&answer, "noFileSelected"), full, "{answer}");
            assert_eq!(warned(&answer, "indexEmpty"), compact, "{answer}");
            assert_eq!(answer["partial"], true, "{answer}");
        }
    }
}
