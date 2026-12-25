#![cfg(feature = "test-support")]
//! #1688: file-level references answers carry their own completeness, scoped to the sites
//! and searched documents of the answer, not to the checkout.
use crate::explore_catalog::{Checkout, section, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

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

fn references(session: &mut crate::explore_catalog::Session, arguments: Value) -> Value {
    let mut arguments = arguments;
    arguments["schemaVersion"] = json!(1);
    let answer = session.ask("trellis_references", arguments);
    assert!(answer.get("error").is_none(), "{answer}");
    // #1790: the first row of each non-empty paged array carries the answer's status.
    crate::list_status::assert_references_marked(&answer);
    answer
}

fn codes(envelope: &Value) -> Vec<&str> {
    envelope["warnings"]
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

/// #1856: a `trellis_references` answer that searched no file: its note, and one warning with
/// the same message.
fn assert_no_file(answer: &Value, note: &str) {
    let completeness = &answer["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{answer}");
    assert_eq!(completeness["note"], note, "{answer}");
    let warnings: Vec<_> = answer["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|warning| warning["code"] == "noFileSelected")
        .collect();
    assert_eq!(
        json!(warnings),
        json!([{"code":"noFileSelected","message":note,"provenanceId":null}])
    );
}

/// Outbound answers: filters that select no file say so and are partial (#1856); a clean file
/// is complete and not partial; an opaque token tree makes its own file's answer partial with
/// a located, coded gap; an unresolved import is an unproven site, not a gap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_scopes_outbound_answers() {
    let checkout = Checkout::with_files(&files()).await;
    let mut all = checkout.session(ToolSet::Classic);

    // #1856: filters that select no file prove nothing: a glob or directory that isn't there,
    // a file given as `prefix`, and `paths` outside `prefix`. The note names the filters given.
    for (filters, named) in [
        (json!({"paths":["nowhere/**"]}), "`paths`."),
        (
            json!({"prefix":"no_such_directory"}),
            "`prefix`; `prefix` is a directory of source files.",
        ),
        (
            json!({"prefix":"src/clean.rs"}),
            "`prefix`; `prefix` is a directory of source files.",
        ),
        (
            json!({"paths":["src/clean.rs"],"prefix":"web"}),
            "`paths` and `prefix` together; `prefix` is a directory of source files.",
        ),
        (
            json!({"prefix":"no_such_directory","groupBy":"directory"}),
            "`prefix`; `prefix` is a directory of source files.",
        ),
        (
            json!({"prefix":"no_such_directory","groupBy":"package"}),
            "`prefix`; `prefix` is a directory of source files.",
        ),
    ] {
        let empty = references(&mut all, filters);
        let completeness = &empty["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{empty}");
        assert_eq!(completeness["boundSites"], 0);
        assert_eq!(completeness["unprovenSites"], 0);
        assert_eq!(completeness["gapDocuments"], 0);
        assert_eq!(completeness["limits"], json!(["structuralConventions"]));
        assert_no_file(&empty, &format!("No indexed file matches {named}"));
        assert_eq!(empty["partial"], true);
        assert_eq!(codes(&empty), ["noFileSelected", "syntaxOnly"]);
        assert_eq!(empty["data"]["semanticComplete"], false);
    }

    let clean = references(&mut all, json!({"paths":["src/clean.rs"]}));
    assert_eq!(
        clean["data"]["completeness"]["status"], "complete",
        "{clean}"
    );
    assert_eq!(clean["partial"], false);
    assert_eq!(
        clean["data"]["completeness"]["limits"],
        json!(["structuralConventions", "rustNames"])
    );

    let consumer = references(&mut all, json!({"paths":["src/consumer.rs"]}));
    let completeness = &consumer["data"]["completeness"];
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
    assert_eq!(consumer["partial"], true);
    assert_eq!(codes(&consumer)[0], "coverageIncomplete");

    let missing = references(&mut all, json!({"paths":["src/missing.rs"]}));
    let completeness = &missing["data"]["completeness"];
    assert_eq!(completeness["gapDocuments"], 0, "{missing}");
    assert_eq!(
        completeness["unprovenSites"],
        missing["data"]["counts"]["unresolvedSites"]
    );
    assert!(completeness["unprovenSites"].as_u64().unwrap() > 0);
    assert_eq!(completeness["status"], "partial");
    assert_eq!(missing["partial"], true);
}

/// Inbound answers: any uncovered region in the searched sources counts, even one that
/// reaches the file only through an alias and spells neither its path nor its names, and an
/// unresolved site in them is unproven although it is no row of the answer. The section
/// labels combine both directions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_scopes_inbound_answers() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session(ToolSet::Default);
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

/// A layer's observed users carry their own completeness, beside an unchanged rules section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_covers_observed_users() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session(ToolSet::Default);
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

/// Every grouping mode and every page of one basis repeats the same whole-relation summary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_is_whole_on_every_mode_and_page() {
    let checkout = Checkout::with_files(&files()).await;
    let mut all = checkout.session(ToolSet::Classic);
    let file = references(&mut all, json!({}));
    let whole = file["data"]["completeness"].clone();
    assert_eq!(whole["status"], "partial", "{file}");
    for group in ["directory", "package"] {
        let grouped = references(&mut all, json!({"groupBy":group}));
        assert_eq!(grouped["data"]["completeness"], whole, "{group}");
        assert_eq!(grouped["partial"], file["partial"], "{group}");
        assert_eq!(grouped["warnings"], file["warnings"], "{group}");
    }
    let first = references(&mut all, json!({"groupBy":"directory","limit":1}));
    let next = first["data"]["page"]["nextOffset"].clone();
    assert!(next.is_u64(), "{first}");
    let second = references(
        &mut all,
        json!({"groupBy":"directory","limit":1,"offset":next,
            "expectedBasis":first["evidenceBasis"]}),
    );
    assert_eq!(first["data"]["completeness"], whole);
    assert_eq!(second["data"]["completeness"], whole);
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
    let mut all = checkout.session(ToolSet::Classic);
    let unread = references(&mut all, json!({"paths":["src/unread.rs"]}));
    let completeness = &unread["data"]["completeness"];
    assert_eq!(
        unread["data"]["partialFiles"][0]["reason"], "not_utf8",
        "{unread}"
    );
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
    assert_eq!(unread["partial"], true);
    assert_eq!(codes(&unread)[0], "coverageIncomplete");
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
        let mut explore = checkout.session(ToolSet::Default);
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

/// #1790: a projection that keeps only one row array (`r.data.production`, `.unresolved`,
/// `.groups`) still tells a complete references answer from a partial one, by a gap or by
/// an unproven site, on every page and grouping; `page` is a cursor only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_first_rows_keep_partial_and_complete() {
    let checkout = Checkout::with_files(&files()).await;
    let mut all = checkout.session(ToolSet::Classic);
    // The first row of the first non-empty paged array, as a rows-only projection keeps it.
    let kept = |answer: &Value| {
        [
            "modules",
            "externalPackages",
            "production",
            "tests",
            "unresolved",
            "groups",
        ]
        .iter()
        .find_map(|field| answer["data"][*field].get(0))
        .map(|row| row["list"].clone())
    };
    let clean = references(&mut all, json!({"paths":["src/clean.rs"]}));
    assert_eq!(
        clean["data"]["completeness"]["status"], "complete",
        "{clean}"
    );
    if let Some(list) = kept(&clean) {
        assert_eq!(
            list,
            json!({"status":"complete","gapDocuments":0}),
            "{clean}"
        );
    }
    let consumer = references(&mut all, json!({"paths":["src/consumer.rs"]}));
    assert_eq!(
        kept(&consumer),
        Some(json!({"status":"partial","gapDocuments":1})),
        "{consumer}"
    );
    let missing = references(&mut all, json!({"paths":["src/missing.rs"]}));
    assert_eq!(kept(&missing).unwrap()["status"], "partial", "{missing}");
    assert!(
        missing["data"]["completeness"]["unprovenSites"]
            .as_u64()
            .unwrap()
            > 0,
        "{missing}"
    );
    // Every page of a paged answer, by file and grouped, marks its first rows with the
    // whole answer's status: one row per page, each the first of its array on that page.
    let whole = references(&mut all, json!({}));
    let expected = crate::list_status::marker(&whole["data"]["completeness"], false);
    for group in [json!({}), json!({"groupBy":"directory"})] {
        let mut arguments = group.clone();
        arguments["limit"] = json!(1);
        arguments["offset"] = json!(0);
        let mut pages = 0;
        loop {
            let answer = references(&mut all, arguments.clone());
            if let Some(list) = kept(&answer) {
                assert_eq!(list, expected, "{arguments}");
            }
            pages += 1;
            let Some(next) = answer["data"]["page"]["nextOffset"].as_u64() else {
                break;
            };
            arguments["offset"] = json!(next);
            arguments["expectedBasis"] = answer["evidenceBasis"].clone();
        }
        assert!(pages >= 1, "{group}");
    }
}

/// #1856: `app` narrows with the other filters, and an empty index has no file to select.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_without_a_file_covers_apps_and_an_empty_index() {
    let checkout = Checkout::new().await;
    let mut all = checkout.session(ToolSet::Classic);
    let web = references(&mut all, json!({"app":"web","paths":["web/**"]}));
    assert!(!codes(&web).contains(&"noFileSelected"), "{web}");
    let none = references(&mut all, json!({"app":"web","paths":["src/**"]}));
    assert_no_file(&none, "No indexed file matches `paths` and `app` together.");
    let none = references(
        &mut all,
        json!({"app":"web","paths":["src/**"],"prefix":"src"}),
    );
    assert_no_file(
        &none,
        "No indexed file matches `paths`, `prefix` and `app` together; `prefix` is a directory of source files.",
    );

    let empty = Checkout::with_files(&[("README.md", "nothing to index\n")]).await;
    let mut all = empty.session(ToolSet::Classic);
    assert_no_file(&references(&mut all, json!({})), "The index has no files.");
}

/// #1856: Explore's `paths` select sources after the target resolves. A relation they leave no
/// document to search is partial and says so; the relations they do search are unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_sections_without_a_selected_file_are_not_complete() {
    let checkout = Checkout::with_files(&files()).await;
    let mut explore = checkout.session(ToolSet::Default);
    // A compact header (#1852) has no note: its `limits` say it.
    let none = |completeness: &Value| match completeness["note"].as_str() {
        Some(note) => note.starts_with("No indexed file"),
        None => completeness["limits"]
            .as_array()
            .is_some_and(|limits| limits.contains(&json!("noFileSelected"))),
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
                    assert_eq!(completeness["status"], "partial", "{aspect}: {calls}");
                }
            }
            assert_eq!(
                codes(&calls).contains(&"noFileSelected"),
                expected,
                "{calls}"
            );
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
    let mut explore = checkout.session(ToolSet::Default);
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
        let callees = &section(&answer, "callees")["meta"];
        let completeness = crate::explore_catalog::completeness(section(&answer, "callees"));
        assert_eq!(none(completeness), !searched, "{answer}");
        assert_eq!(
            completeness["gapDocuments"],
            u64::from(searched),
            "{answer}"
        );
        assert_eq!(
            callees["labels"].to_string().contains("unmeasuredSource"),
            searched,
            "{answer}"
        );
    }

    // Files of another language can't hold a caller, so they are no file to search either.
    let checkout = Checkout::new().await;
    let mut explore = checkout.session(ToolSet::Default);
    let answer = explore.explore(json!({"schemaVersion":1,"target":"src/lib.rs::target",
        "aspects":["callers"],"paths":["web/**"]}));
    success(&answer);
    let completeness = crate::explore_catalog::completeness(section(&answer, "callers"));
    assert_eq!(completeness["status"], "partial", "{answer}");
    assert!(none(completeness), "{answer}");
}

/// #1863: `paths` that leave out the target's own file leave `source`, `declaration` and a
/// symbol's `rules` nothing to read. Each says so and is partial, with one warning.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_sections_that_paths_leave_empty_say_so() {
    let mut files = crate::explore_catalog::files();
    files.push(("web/empty.js", ""));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Default);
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
            let labels = &section(&answer, aspect)["meta"]["labels"];
            assert_eq!(
                warned(labels, "noFileSelected").len(),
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

/// #1863: over an index without files, no Explore relation is complete. Without `paths`, the
/// workspace's says what `trellis_references` says.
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
    let classic = references(
        &mut empty.session(ToolSet::Classic),
        json!({"groupBy":"package"}),
    );
    let mut session = empty.session(ToolSet::Default);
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
                if kind == "workspace" && paths == json!([]) {
                    assert_eq!(completeness, &classic["data"]["completeness"], "{answer}");
                }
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
