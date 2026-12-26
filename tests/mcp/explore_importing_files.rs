#![cfg(feature = "test-support")]
//! #1957: a compact `references` section shows the files that use the target, says how many of
//! them come after the page, and leaves what those files use to full detail.
use crate::explore_catalog::{Checkout, Session, expanded_rows, section, success};
use crate::explore_restore::{importers_row, importing};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const TARGET: &str = "shop/util/codec.py";

/// `count` files that use one module, and each also another one and standard library packages.
async fn shop(count: usize) -> Checkout {
    let store = "import csv\nimport json\nimport logging\nfrom shop.util.codec import dump, load\n\
                 from shop.util.money import cents\n\n\ndef read(row):\n    return load(row)\n\n\n\
                 def write(value):\n    return dump(cents(value))\n";
    let mut files = vec![
        (
            TARGET.to_owned(),
            "import json\nfrom shop.util.money import cents\n\n\ndef load(s):\n    \
             return json.loads(s)\n\n\ndef dump(v):\n    return json.dumps(cents(v))\n"
                .to_owned(),
        ),
        (
            "shop/util/money.py".to_owned(),
            "def cents(v):\n    return int(v * 100)\n".to_owned(),
        ),
        (
            "tests/test_codec.py".to_owned(),
            "from shop.util.codec import load\n\n\ndef test_load():\n    load('1')\n".to_owned(),
        ),
    ];
    for package in ["shop", "shop/util", "shop/stores"] {
        files.push((format!("{package}/__init__.py"), String::new()));
    }
    for index in 0..count {
        files.push((format!("shop/stores/store_{index:03}.py"), store.to_owned()));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    Checkout::with_files(&files).await
}

/// Every page of the target's references, by following `nextOffset` in one detail mode.
fn pages(session: &mut Session, kind: &str, target: &str, detail: &str) -> Vec<Value> {
    pages_from(session, kind, target, detail, 0)
}

fn pages_from(
    session: &mut Session,
    kind: &str,
    target: &str,
    detail: &str,
    offset: usize,
) -> Vec<Value> {
    let mut arguments = json!({"schemaVersion":1,"kind":kind,"target":target,
        "aspects":["references"],"detail":detail,"offset":offset});
    let mut pages = Vec::new();
    loop {
        let answer = session.explore(arguments.clone());
        success(&answer);
        let next = section(&answer, "references")["page"]["nextOffset"].clone();
        arguments["expectedBasis"] = answer["basis"].clone();
        arguments["offset"] = next.clone();
        pages.push(answer);
        if next.is_null() {
            return pages;
        }
    }
}

fn all_rows(pages: &[Value]) -> Vec<Value> {
    pages
        .iter()
        .flat_map(|answer| expanded_rows(section(answer, "references")))
        .collect()
}

/// What each row is about, in either detail mode.
fn names(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .map(|tagged| {
            let (row, value) = (&tagged["row"], &tagged["row"]["value"]);
            json!([
                tagged["type"],
                row["view"],
                value["source"]["path"],
                value["target"]["path"],
                value["identity"]["path"],
                value["identity"]["package"],
                value["site"]["spelling"],
            ])
        })
        .collect()
}

/// Both page sizes: each page counts the files after it, and the pages reach every file once.
/// Full detail has the same rows, and the ones left out, at the same positions. So the list
/// goes on in the other detail from any page's `nextOffset` without a missing or repeated row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_importing_files_pages_reach_every_file_in_both_details() {
    let checkout = shop(140).await;
    let mut session = checkout.session();
    let full = pages(&mut session, "file", TARGET, "full");
    assert!(full.len() > 1, "one full page");
    let detailed = all_rows(&full);
    let left_out: Vec<_> = detailed.iter().filter(|row| importers_row(row)).collect();
    let count = |tag: &str| left_out.iter().filter(|row| row["type"] == tag).count();
    let (modules, packages) = (
        count("reference_module"),
        count("reference_external_package"),
    );
    assert!(modules > 0 && packages > 0, "{left_out:?}");
    for answer in &full {
        // Full detail has none of the compact fields, and a page's end alone cuts nothing.
        let header = &section(answer, "references")["meta"]["references"]["in"];
        assert!(header.get("files").is_none(), "{header}");
        assert!(header.get("fullDetailOnly").is_none(), "{header}");
    }
    let mut kept = detailed.clone();
    kept.retain(|row| !importers_row(row));
    let expected = names(&kept);

    let start = detailed.iter().position(importers_row).unwrap();
    let end = start + modules + packages;
    assert!(detailed[start..end].iter().all(importers_row));
    let mut full_session = checkout.session();
    let mut lengths = Vec::new();
    for mut session in [checkout.session(), checkout.text_session()] {
        let compact = pages(&mut session, "file", TARGET, "compact");
        lengths.push(compact.len());
        assert!(compact.len() > 1, "one compact page");
        let every = all_rows(&compact);
        assert_eq!(names(&every), expected);
        assert_eq!(importing(&every), 141);
        let mut seen = 0;
        let mut next = json!(0);
        for answer in &compact {
            let page = section(answer, "references");
            assert_eq!(page["page"]["offset"], next);
            next = page["page"]["nextOffset"].clone();
            seen += page["rows"].as_array().unwrap().len();
            assert_eq!(page["page"]["total"], detailed.len(), "{page}");
            if let Some(next) = next.as_u64() {
                assert_eq!(next as usize, seen + modules + packages);
                // On in full detail: exactly the rows this page didn't reach.
                let rest = pages_from(&mut full_session, "file", TARGET, "full", next as usize);
                assert_eq!(names(&all_rows(&rest)), expected[seen..]);
            }
            let header = &page["meta"]["references"]["in"];
            let omitted = importing(&every[seen..]);
            assert_eq!(header["files"], json!({"total":141,"omitted":omitted}));
            assert_eq!(
                header["fullDetailOnly"],
                json!({"modules":modules,"externalPackages":packages})
            );
            let last = seen == every.len();
            assert_eq!(omitted == 0, last);
            assert_eq!(answer["truncated"], !last, "{answer}");
            let reason = answer.get("truncationReason").and_then(Value::as_str);
            assert_eq!(reason, (!last).then_some("response_bytes"));
        }
        // On in compact detail, from every full page and from inside the rows left out: what is
        // left of the list, without those.
        let ends = full
            .iter()
            .filter_map(|answer| section(answer, "references")["page"]["nextOffset"].as_u64());
        let mut offsets: Vec<_> = ends.map(|offset| offset as usize).collect();
        assert!(
            offsets
                .iter()
                .any(|offset| (start + 1..end).contains(offset))
        );
        assert!(offsets.iter().any(|offset| *offset > end));
        offsets.extend([0, start, start + 1, end - 1, end, detailed.len()]);
        for offset in offsets {
            let rest = pages_from(&mut session, "file", TARGET, "compact", offset);
            assert_eq!(section(&rest[0], "references")["page"]["offset"], offset);
            let mut left = detailed[offset..].to_vec();
            left.retain(|row| !importers_row(row));
            assert_eq!(names(&all_rows(&rest)), names(&left), "{offset}");
            let last = section(rest.last().unwrap(), "references");
            assert!(last["page"]["nextOffset"].is_null(), "{last}");
        }
        let answer = session.explore(json!({"schemaVersion":1,"kind":"file","target":TARGET,
            "aspects":["references"],"offset":detailed.len() + 1}));
        assert_eq!(answer["error"]["code"], "range_too_large", "{answer}");
    }
    assert!(lengths[1] > lengths[0], "{lengths:?}");
}

/// The cut changes no other label: the page's `partial` and its codes are the last page's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_importing_files_cut_keeps_the_labels_about_evidence() {
    let checkout = shop(140).await;
    let mut session = checkout.session();
    let compact = pages(&mut session, "file", TARGET, "compact");
    let (first, last) = (&compact[0], compact.last().unwrap());
    assert_eq!(first["truncated"], true);
    assert_eq!(last["truncated"], false);
    assert_eq!(first.get("partial"), last.get("partial"));
    assert_eq!(first.get("warnings"), last.get("warnings"));
}

/// A list that fits says that no file is missing. A file with production and test rows is one
/// file, also for a directory, whose importing files can use several of its files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_importing_files_that_fit_are_counted_once() {
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub mod util;\npub mod both;\npub mod one;\n"),
        ("src/util/mod.rs", "pub mod a;\npub mod b;\n"),
        ("src/util/a.rs", "pub fn a() {}\n"),
        ("src/util/b.rs", "pub fn b() {}\n"),
        (
            "src/both.rs",
            "pub fn run() { crate::util::a::a(); crate::util::b::b(); }\n\
             #[cfg(test)]\nmod tests {\n    #[test]\n    fn runs() { crate::util::a::a(); }\n}\n",
        ),
        ("src/one.rs", "pub fn run() { crate::util::b::b(); }\n"),
    ])
    .await;
    let mut session = checkout.session();
    for (kind, target) in [("file", "src/util/a.rs"), ("directory", "src/util")] {
        let answer = &pages(&mut session, kind, target, "compact")[0];
        let page = section(answer, "references");
        let users: Vec<_> = expanded_rows(page)
            .iter()
            .filter(|row| row["row"]["view"] == "in")
            .map(|row| row["row"]["value"]["source"]["path"].to_string())
            .collect();
        let files: BTreeSet<_> = users.iter().collect();
        assert!(users.len() > files.len(), "{page}");
        assert_eq!(
            page["meta"]["references"]["in"]["files"],
            json!({"total":files.len(),"omitted":0}),
            "{page}"
        );
        assert_eq!(answer["truncated"], false, "{answer}");
        assert!(answer.get("truncationReason").is_none(), "{answer}");
        assert!(page["page"]["nextOffset"].is_null(), "{page}");
    }
}
