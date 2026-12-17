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
    answer
}

fn codes(envelope: &Value) -> Vec<&str> {
    envelope["warnings"]
        .as_array()
        .unwrap()
        .iter()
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

/// Outbound answers: an empty scope and a clean file are complete and not partial; an opaque
/// token tree makes its own file's answer partial with a located, coded gap; an unresolved
/// import is an unproven site, not a gap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_scopes_outbound_answers() {
    let checkout = Checkout::with_files(&files()).await;
    let mut all = checkout.session(ToolSet::All);

    let empty = references(&mut all, json!({"paths":["nowhere/**"]}));
    let completeness = &empty["data"]["completeness"];
    assert_eq!(completeness["status"], "complete", "{empty}");
    assert_eq!(completeness["boundSites"], 0);
    assert_eq!(completeness["unprovenSites"], 0);
    assert_eq!(completeness["gapDocuments"], 0);
    assert_eq!(completeness["limits"], json!(["structuralConventions"]));
    assert_eq!(empty["partial"], false);
    assert!(!codes(&empty).contains(&"coverageIncomplete"));
    assert_eq!(empty["data"]["semanticComplete"], false);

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
    let mut explore = checkout.session(ToolSet::Explore);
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
    let mut explore = checkout.session(ToolSet::Explore);
    let answer = explore
        .explore(json!({"schemaVersion":1,"target":"core","kind":"layer","aspects":["rules"]}));
    success(&answer);
    let rules = section(&answer, "rules");
    let users = &rules["meta"]["references"]["users"]["completeness"];
    assert_eq!(users["status"], "partial", "{answer}");
    assert!(gap_paths(users).contains(&"src/consumer.rs"), "{users}");
    assert!(rules["meta"]["references"]["out"].is_null());
    assert!(rules["meta"]["references"]["in"].is_null());
}

/// Every grouping mode and every page of one basis repeats the same whole-relation summary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_completeness_is_whole_on_every_mode_and_page() {
    let checkout = Checkout::with_files(&files()).await;
    let mut all = checkout.session(ToolSet::All);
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
