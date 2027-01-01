#![cfg(feature = "test-support")]
//! `trellis_search` (#1744, #2103): its modes, exact names, app and role filters, and the
//! round trip of each hit's `target` through Explore.
use crate::explore_catalog::{Checkout, Session, success};
use serde_json::{Value, json};

const RULES: &str = "version = 1\n\
[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n\
[layers.web]\napp = \"web\"\norder = 2\npaths = [\"web/**\"]\n";
const CARGO: &str = "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n";

/// `count` production functions named `name`, each in its own module.
fn copies(name: &str, count: usize) -> String {
    (0..count)
        .map(|at| format!("pub mod m{at} {{ pub fn {name}() {{}} }}\n"))
        .collect()
}

fn search(session: &mut Session, arguments: Value) -> Value {
    let mut call = json!({"schemaVersion":1});
    for (key, value) in arguments.as_object().unwrap() {
        call[key] = value.clone();
    }
    let answer = session.ask("trellis_search", call);
    // A session lacks every other tool, so no hint or error may name one (#1744 §5).
    crate::explore_rules::names_only_explore(&answer);
    if answer.get("error").is_none() {
        // #1935, #2103: in every mode, complete or not.
        let data = &answer["data"];
        let ranked = data.get("searchIndex").is_some();
        let kind = if ranked || data["match"] == "name" {
            "Declarations only."
        } else {
            "Only exact matches. For similar code, use `match:\"meaning\"`."
        };
        let note = data["note"].as_str().unwrap();
        // #2104: with callers, the note says how to read them.
        if data["hits"][0]["callers"].get("rows").is_some() {
            assert!(note.starts_with(kind) && !ranked, "{note}");
        } else {
            assert_eq!(
                note,
                format!(
                    "{kind} For callers and other uses, pass `target` to trellis_explore with \
                     `kind:\"symbol\"`, `aspects:[\"callers\"]`."
                )
            );
        }
        for hit in data["hits"].as_array().unwrap() {
            assert_eq!(hit.get("matchedBy").is_some(), ranked, "{answer}");
        }
    }
    answer
}

/// The hits without their callers (#2104), with their `defaults`, and the path and name that their keys spell, written back.
fn hits(answer: &Value) -> Vec<Value> {
    assert!(answer.get("error").is_none(), "{answer}");
    let data = &answer["data"];
    data["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| {
            let mut hit = crate::mcp_protocol::spelled_hit(hit);
            hit.as_object_mut().unwrap().remove("callers");
            for (key, value) in data["defaults"].as_object().into_iter().flatten() {
                if hit.get(key).is_none() {
                    hit[key] = value.clone();
                }
            }
            hit
        })
        .collect()
}

/// The exact matches: every hit of an answer that isn't ranked.
fn exact(answer: &Value) -> Vec<Value> {
    if answer["data"].get("searchIndex").is_some() {
        return Vec::new();
    }
    hits(answer)
}

fn status(answer: &Value) -> &str {
    answer["data"]["exactName"]["status"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exact_name_lists_only_exact_matches_production_first() {
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/lib.rs",
            "pub fn Render() {}\npub fn render_page() { }\npub struct View { pub render: u8 }\n#[cfg(test)]\nmod tests {\n    fn render() {}\n}\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    let answer = search(&mut session, json!({"query":"render"}));
    let exact = exact(&answer);
    let shape: Vec<_> = exact
        .iter()
        .map(|hit| (hit["symbolKind"].clone(), hit["role"].clone()))
        .collect();
    assert_eq!(
        shape,
        [
            (json!("function"), json!("production")),
            (json!("function"), json!("test")),
            (json!("field"), json!("production")),
        ],
        "{answer}"
    );
    assert_eq!(answer["data"]["match"], "auto");
    assert_eq!(answer["data"]["exactName"], json!({"status":"all"}));
    assert_eq!(answer["truncated"], false);
    // The same word by meaning also finds what is like it.
    let meaning = search(&mut session, json!({"query":"render","match":"meaning"}));
    assert!(
        hits(&meaning)
            .iter()
            .any(|hit| hit["name"] == "render_page"),
        "{meaning}"
    );

    // `role` filters the exact matches; a query with a space or without one is ranked.
    let tests = search(&mut session, json!({"query":"render","role":"test"}));
    assert!(
        hits(&tests).iter().all(|hit| hit["role"] == "test"),
        "{tests}"
    );
    assert_eq!((hits(&tests).len(), status(&tests)), (1, "all"), "{tests}");
    let absent = search(&mut session, json!({"query":"page"}));
    assert_eq!(status(&absent), "none", "{absent}");
    assert_eq!(hits(&absent)[0]["name"], "render_page", "{absent}");
    let words = search(&mut session, json!({"query":"render page"}));
    assert!(words["data"].get("exactName").is_none(), "{words}");
    assert!(words["data"].get("searchIndex").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_exact_tier_says_whether_the_limit_cut_it() {
    let source = copies("handle", 4);
    let checkout = Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", &source)]).await;
    let mut session = checkout.session();
    let all = search(&mut session, json!({"query":"HANDLE","limit":4}));
    assert_eq!((exact(&all).len(), status(&all)), (4, "all"), "{all}");
    let name = search(&mut session, json!({"query":"handle","match":"name"}));
    assert_eq!(name["data"]["completeness"]["status"], "complete", "{name}");
    assert_eq!(name["partial"], false);
    assert_eq!(name["truncated"], false);
    let more = search(&mut session, json!({"query":"handle","limit":3}));
    assert_eq!((exact(&more).len(), status(&more)), (3, "more"), "{more}");
    assert_eq!(more["truncated"], true);
    assert_eq!(more["truncationReason"], "limit");
}

/// Exact names that end before the page does, or exactly fill it, are whole: other names like
/// them neither fill the page nor cut it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_names_neither_fill_nor_cut_the_exact_matches() {
    let source =
        copies("handle", 2) + "pub fn handle_a() {}\npub fn handle_b() {}\npub fn handle_c() {}\n";
    let checkout = Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", &source)]).await;
    let mut session = checkout.session();
    for limit in [3, 2] {
        let answer = search(&mut session, json!({"query":"handle","limit":limit}));
        assert_eq!(
            (exact(&answer).len(), status(&answer)),
            (2, "all"),
            "{answer}"
        );
        assert_eq!(answer["truncated"], false);
        assert_eq!(answer["truncationReason"], Value::Null);
    }
}

/// Below the 500-name scan, an app's tier is whole or cut by `limit`, with and without `role`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_and_role_select_the_exact_tier() {
    let source = copies("handle", 3) + "#[cfg(test)]\nmod tests {\n    fn handle() {}\n}\n";
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            &format!("{CARGO}[workspace]\nmembers = [\"web\"]\n"),
        ),
        ("src/lib.rs", &source),
        ("src/main.rs", "fn main() {}\n"),
        (
            "web/Cargo.toml",
            "[package]\nname = \"web\"\nversion = \"0.1.0\"\n",
        ),
        ("web/src/main.rs", "fn main() {}\n"),
        ("web/src/lib.rs", "pub fn handle() {}\n"),
        (".trellis/rules.toml", RULES),
    ])
    .await;
    let mut session = checkout.session();
    for (filters, rows, expected) in [
        (json!({"app":"web"}), 1, "all"),
        (json!({"app":"srv"}), 4, "all"),
        (json!({"app":"srv","limit":2}), 2, "more"),
        (json!({"app":"srv","role":"production"}), 3, "all"),
        (
            json!({"app":"srv","role":"production","limit":2}),
            2,
            "more",
        ),
        (json!({"app":"srv","role":"test"}), 1, "all"),
        (json!({"app":"web","role":"test"}), 0, "none"),
    ] {
        let mut call = filters.clone();
        call["query"] = json!("handle");
        let answer = search(&mut session, call);
        assert_eq!(
            (exact(&answer).len(), status(&answer)),
            (rows, expected),
            "{filters}: {answer}"
        );
        let directory = if filters["app"] == "web" {
            "web/"
        } else {
            "src/"
        };
        for hit in hits(&answer) {
            assert!(
                hit["path"].as_str().unwrap().starts_with(directory),
                "{hit}"
            );
            assert!(filters.get("role").is_none_or(|role| hit["role"] == *role));
        }
        if expected == "more" {
            assert_eq!(answer["truncated"], true, "{filters}: {answer}");
        }
    }
}

/// Unmeasured source that could declare the name keeps a `name` answer partial, although
/// nothing was cut; at most three places are listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn name_completeness_counts_unmeasured_source() {
    const HIDDEN: &str = "make! { fn render() {} }\n";
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/lib.rs",
            "mod a;\nmod b;\nmod c;\nmod d;\npub fn render() {}\n",
        ),
        ("src/a.rs", HIDDEN),
        ("src/b.rs", HIDDEN),
        ("src/c.rs", HIDDEN),
        ("src/d.rs", HIDDEN),
    ])
    .await;
    let mut session = checkout.session();
    let answer = search(&mut session, json!({"query":"render","match":"name"}));
    assert_eq!(hits(&answer).len(), 1, "{answer}");
    let completeness = &answer["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{answer}");
    assert_eq!(completeness["truncated"], false);
    assert_eq!(completeness["gapDocuments"], 4, "{answer}");
    assert_eq!(
        completeness["gaps"],
        json!([
            {"path":"src/a.rs","line":1},
            {"path":"src/b.rs","line":1},
            {"path":"src/c.rs","line":1}
        ])
    );
    let note = completeness["note"].as_str().unwrap();
    assert!(note.contains("unmeasured source in 4 documents"), "{note}");
    assert_eq!(
        (&answer["partial"], &answer["truncated"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(answer["truncationReason"], Value::Null);
    let codes: Vec<_> = answer["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| warning["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"coverageIncomplete"), "{answer}");
}

/// 500 out-of-app functions rank before the app's field of the same name, so the scan never
/// reaches it; and 500 in-app production ones hide whether the role filter's rows exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saturated_app_scan_leaves_the_exact_tier_unknown() {
    let source = copies("handle", 500);
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            &format!("{CARGO}[workspace]\nmembers = [\"web\"]\n"),
        ),
        ("src/lib.rs", &source),
        ("src/main.rs", "fn main() {}\n"),
        ("web/src/main.rs", "fn main() {}\n"),
        (
            "web/Cargo.toml",
            "[package]\nname = \"web\"\nversion = \"0.1.0\"\n",
        ),
        ("web/src/lib.rs", "pub struct Page { pub handle: u8 }\n"),
        (".trellis/rules.toml", RULES),
    ])
    .await;
    let mut session = checkout.session();
    let past = search(&mut session, json!({"query":"handle","app":"web"}));
    assert_eq!(
        (exact(&past).len(), status(&past)),
        (0, "unknown"),
        "{past}"
    );
    assert_eq!(past["truncated"], true);
    assert_eq!(past["truncationReason"], "limit");
    let role = search(
        &mut session,
        json!({"query":"handle","app":"srv","role":"test"}),
    );
    assert_eq!(
        (exact(&role).len(), status(&role)),
        (0, "unknown"),
        "{role}"
    );
    // `name` scans the same 500 names, so it is never complete here.
    let name = search(
        &mut session,
        json!({"query":"handle","app":"web","match":"name"}),
    );
    assert_eq!(name["data"]["completeness"]["status"], "partial", "{name}");
    assert_eq!(name["data"]["completeness"]["truncated"], true);
    // Without the app, every exact match is read.
    let whole = search(&mut session, json!({"query":"handle"}));
    assert_eq!(status(&whole), "more");
}

/// `name` and `meaning` hold their rows in one order at every limit, and an app or role keeps
/// that order; an app hit past the lexical arm's cutoff is not found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn name_and_meaning_keep_one_order_under_filters() {
    let source = copies("render", 210) + "#[cfg(test)]\nmod tests {\n    fn render() {}\n}\n";
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", &source),
        ("src/main.rs", "fn main() {}\n"),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        (
            "web/app.js",
            "export function renderPageWithManyOtherWords() { return 1; }\nexport function other() {}\n",
        ),
        (".trellis/rules.toml", RULES),
    ])
    .await;
    let mut session = checkout.session();
    let targets = |answer: &Value| -> Vec<Value> {
        hits(answer)
            .iter()
            .map(|hit| hit["target"].clone())
            .collect()
    };
    for (mode, query, app, found) in [
        ("name", "render", None, 10),
        ("name", "render", Some("web"), 1),
        ("name", "sid:v1:", None, 10),
        ("name", "Page", None, 1),
        ("name", "Page", Some("web"), 1),
        ("name", "absent", None, 0),
        ("meaning", "render", None, 10),
        ("meaning", "Page", None, 1),
        ("meaning", "Page", Some("web"), 1),
        ("meaning", "absent", None, 0),
    ] {
        let mut ask = |limit: usize| {
            let mut call = json!({"query":query,"match":mode,"limit":limit});
            if let Some(app) = app {
                call["app"] = json!(app);
            }
            search(&mut session, call)
        };
        let (ten, one) = (ask(10), ask(1));
        let named = format!("{mode} {query} {app:?}");
        assert_eq!(hits(&ten).len(), found, "{named}: {ten}");
        assert_eq!(targets(&one), targets(&ten)[..found.min(1)], "{named}");
        assert_eq!(one["truncated"], found > 1, "{named}: {one}");
        if app.is_some() {
            assert!(
                hits(&ten).iter().all(|hit| hit["path"] == "web/app.js"),
                "{named}: {ten}"
            );
        }
    }
    let any = search(
        &mut session,
        json!({"query":"render","match":"meaning","role":"any","limit":50}),
    );
    for role in ["production", "test"] {
        let mine = search(
            &mut session,
            json!({"query":"render","match":"meaning","role":role,"limit":10}),
        );
        assert!(!hits(&mine).is_empty(), "{role}: {mine}");
        assert!(hits(&mine).iter().all(|hit| hit["role"] == role), "{mine}");
        if role == "production" {
            let ranked: Vec<_> = hits(&any)
                .iter()
                .filter(|hit| hit["role"] == role)
                .take(10)
                .map(|hit| hit["target"].clone())
                .collect();
            assert_eq!(targets(&mine), ranked, "{role}");
        }
    }
    // The app's one hit is ranked for a word the 210 others lack, and past the arm's
    // 200-row cutoff for the word they share.
    let alone = search(
        &mut session,
        json!({"query":"page","match":"meaning","app":"web"}),
    );
    assert_eq!(hits(&alone).len(), 1, "{alone}");
    let past_cutoff = search(
        &mut session,
        json!({"query":"render","match":"meaning","app":"web"}),
    );
    assert_eq!(past_cutoff["data"]["hits"], json!([]), "{past_cutoff}");
}

/// Every hit's `target`, an unnamed declaration's included, resolves to that declaration, and
/// a label two declarations share offers both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hits_round_trip_through_explore_and_bases_work_in_both_tools() {
    let long = format!("pub fn {}() {{}}\n", "l".repeat(3_000));
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/lib.rs",
            "pub struct A;\nimpl A { pub fn open() {} }\n#[cfg(unix)]\npub fn twin() {}\n#[cfg(windows)]\npub fn twin() {}\n",
        ),
        // A path with `::` in it, which its row states.
        ("web/x::y.js", "export function z() {}\n"),
        // A key too long to pass on.
        ("src/long.rs", &long),
    ])
    .await;
    let mut session = checkout.session();
    let every = search(
        &mut session,
        json!({"query":"sid:v1:","match":"name","limit":50}),
    );
    let rows = hits(&every);
    assert!(rows.iter().any(|hit| hit["name"].is_null()), "{every}");
    for hit in &rows {
        let answer = session.explore(json!({"schemaVersion":1,"target":hit["target"],
            "kind":"symbol","aspects":["declaration"],"expectedBasis":every["evidenceBasis"],
            "detail":"full"}));
        success(&answer);
        let resolved = &answer["data"]["resolved"];
        assert_eq!(resolved["path"], hit["path"], "{answer}");
        // A key names its declaration alone; one that doesn't stays the label of the ID.
        let target = hit["target"].as_str().unwrap();
        if target.starts_with("sid:v1:") {
            assert_eq!(resolved["identity"]["syntaxId"], target, "{answer}");
        } else {
            assert_eq!(resolved["lookupKey"], target, "{answer}");
            assert!(hit.get("label").is_none(), "{hit}");
        }
        assert_eq!(answer["basis"], every["evidenceBasis"]);
        // The call that the answer's note names.
        success(
            &session.explore(json!({"schemaVersion":1,"target":hit["target"],
            "kind":"symbol","aspects":["callers"]})),
        );
        // Explore's `basis` pins a search too.
        let again = search(
            &mut session,
            json!({"query":"twin","expectedBasis":answer["basis"]}),
        );
        assert_eq!(again["evidenceBasis"], answer["basis"]);
    }
    let twins: Vec<_> = rows.iter().filter(|hit| hit["name"] == "twin").collect();
    assert_eq!(twins.len(), 2, "{every}");
    let long = rows.iter().find(|hit| hit["path"] == "src/long.rs");
    let target = long.and_then(|hit| hit["target"].as_str()).unwrap();
    assert!(target.starts_with("sid:v1:"), "{target}");
    assert!(
        rows.iter()
            .any(|hit| hit["target"] == "src/lib.rs::A::open" && hit["name"] == "open"),
        "{every}"
    );
    assert!(
        rows.iter()
            .any(|hit| hit["target"] == "web/x::y.js::z" && hit["path"] == "web/x::y.js"),
        "{every}"
    );
    for twin in &twins {
        let Some(label) = twin.get("label") else {
            panic!("no label: {twin}");
        };
        let answer = session.explore(json!({"schemaVersion":1,"target":label,
            "aspects":["declaration"],"detail":"full"}));
        let resolved = &answer["data"]["resolved"];
        let candidates = answer["data"]["candidates"].as_array().unwrap();
        assert!(
            resolved["identity"]["syntaxId"] == twin["target"]
                || candidates
                    .iter()
                    .any(|c| c["identity"]["syntaxId"] == twin["target"]),
            "{answer}"
        );
    }
    let mut stale = every["evidenceBasis"].clone();
    stale["indexRevision"] = json!(stale["indexRevision"].as_u64().unwrap() + 1);
    let conflict = search(&mut session, json!({"query":"twin","expectedBasis":stale}));
    assert_eq!(conflict["error"]["code"], "revision_conflict", "{conflict}");
}

/// Declarations of two files that spell the same key: each hit gives its ID, with the key as
/// its label, and Explore resolves the ID to that hit's own file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_that_two_files_spell_is_only_a_label() {
    const KEY: &str = "web/a.ts::b.ts::f";
    let checkout = Checkout::with_files(&[
        ("web/a.ts", "declare module \"b.ts::f\" {}\n"),
        ("web/a.ts::b.ts", "export function f() {}\n"),
    ])
    .await;
    let mut session = checkout.session();
    let every = search(&mut session, json!({"query":"sid:v1:","match":"name"}));
    let named = search(&mut session, json!({"query":"f"}));
    assert_eq!(status(&named), "all", "{named}");
    let shared: Vec<_> = hits(&every)
        .into_iter()
        .filter(|hit| hit["label"] == KEY)
        .collect();
    let mut paths: Vec<_> = shared.iter().map(|hit| hit["path"].clone()).collect();
    paths.sort_by_key(Value::to_string);
    assert_eq!(paths, ["web/a.ts", "web/a.ts::b.ts"], "{every}");
    let one = exact(&named);
    assert_eq!(one.len(), 1, "{named}");
    assert_eq!(one[0]["label"], KEY, "{named}");
    assert_eq!(one[0]["path"], "web/a.ts::b.ts", "{named}");
    for hit in shared.iter().chain(&one) {
        let answer = session.explore(json!({"schemaVersion":1,"target":hit["target"],
            "kind":"symbol","aspects":["declaration"],"detail":"full"}));
        success(&answer);
        let resolved = &answer["data"]["resolved"];
        assert_eq!(resolved["path"], hit["path"], "{answer}");
        assert_eq!(resolved["identity"]["syntaxId"], hit["target"], "{answer}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_calls_fail_typed() {
    let checkout =
        Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", "pub fn one() {}\n")]).await;
    let mut session = checkout.session();
    let long = "q".repeat(257);
    for (arguments, code, message) in [
        (
            json!({"query":"one","match":"exact"}),
            "invalid_request",
            "`match`",
        ),
        (
            json!({"query":"one","match":"name","role":"any"}),
            "invalid_request",
            "`role`",
        ),
        (
            json!({"query":"one","match":"name","role":null}),
            "invalid_request",
            "`role` goes only with",
        ),
        (
            json!({"query":"one","role":"tests"}),
            "invalid_request",
            "`role` must be",
        ),
        (
            json!({"query":long,"match":"name"}),
            "invalid_request",
            "256",
        ),
        (json!({"query":""}), "invalid_request", "`query`"),
        (json!({"query":"q".repeat(1025)}), "invalid_request", "1024"),
        (
            json!({"query":"one","offset":0}),
            "invalid_request",
            "offset",
        ),
        (json!({"query":"one","limit":51}), "range_too_large", ""),
        (
            json!({"query":"one","app":"none"}),
            "not_found",
            "path; trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]}",
        ),
        (
            json!({"query":"one","app":""}),
            "invalid_request",
            "bytes, as trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]}",
        ),
        (
            json!({"query":"one","app":"none","match":"name"}),
            "not_found",
            "trellis_explore",
        ),
    ] {
        let answer = search(&mut session, arguments.clone());
        assert_eq!(answer["error"]["code"], code, "{arguments}: {answer}");
        let text = answer["error"]["message"].as_str().unwrap();
        assert!(text.contains(message), "{arguments}: {text}");
    }
    // 257 bytes is past a name's bound, so `auto` ranks by meaning alone.
    let ranked = search(&mut session, json!({"query":long}));
    assert!(ranked["data"].get("exactName").is_none(), "{ranked}");
}

/// #2103: one to three hits in the page show their first lines, one with 600 bytes and more with
/// 200 each; a page with more hits, another mode and a ranked answer show none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn up_to_three_exact_matches_show_their_first_lines() {
    let line = "    let _ = \"padding padding padding\";\n";
    let long = format!("pub fn long() {{\n{}}}\n", line.repeat(30));
    let source = copies("handle", 4) + "/// Doc.\npub fn lone() {} pub fn other() {}\n";
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", &source),
        ("src/a.rs", &long),
        ("src/b.rs", &long),
    ])
    .await;
    let mut session = checkout.session();
    let mut lone = search(&mut session, json!({"query":"lone"}));
    lone["data"]["hits"][0]
        .as_object_mut()
        .unwrap()
        .remove("callers");
    assert_eq!(
        lone["data"]["hits"],
        json!([{"target":"src/lib.rs::lone","symbolKind":"function","role":"production",
            "line":6,"endLine":6,"code":"pub fn lone() {} pub fn other() {}\n"}])
    );
    for (limit, count, bytes) in [(1, 1, 550..=600), (10, 2, 150..=200)] {
        let answer = search(&mut session, json!({"query":"long","limit":limit}));
        let hits = answer["data"]["hits"].as_array().unwrap();
        assert_eq!(hits.len(), count, "{answer}");
        for hit in hits {
            let code = hit["code"].as_str().unwrap();
            assert!(long.starts_with(code) && code.ends_with('\n'), "{code}");
            assert!(bytes.contains(&hit["code"].to_string().len()), "{answer}");
            assert_eq!(
                (&hit["line"], &hit["endLine"], &hit["codeCut"]),
                (&json!(1), &json!(32), &json!(true))
            );
        }
    }

    // What counts is the page, not how many matches exist.
    for (arguments, shown) in [
        (json!({"query":"handle","limit":3}), true),
        (json!({"query":"handle","limit":4}), false),
        (json!({"query":"lone","match":"name"}), false),
        (json!({"query":"lone","match":"meaning"}), false),
    ] {
        let answer = search(&mut session, arguments);
        for hit in answer["data"]["hits"].as_array().unwrap() {
            for field in ["code", "endLine"] {
                assert_eq!(hit.get(field).is_some(), shown, "{answer}");
            }
        }
    }
}

/// `structure` and `depth` (#1783) work together with search, at a search's basis and back, and a
/// refused `depth` names no tool the set lacks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn structure_and_depth_work_beside_search() {
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a/mod.rs", "pub fn one() {}\n"),
        ("src/b/mod.rs", "pub fn two() { crate::a::one() }\n"),
    ])
    .await;
    let mut session = checkout.session();
    let found = search(&mut session, json!({"query":"two","match":"name"}));
    assert_eq!(hits(&found)[0]["path"], "src/b/mod.rs", "{found}");
    let mut structure = |fields: Value| {
        let mut arguments = json!({"schemaVersion":1,"target":"src","kind":"directory",
            "depth":2,"expectedBasis":found["evidenceBasis"]});
        for (name, value) in fields.as_object().unwrap() {
            arguments[name] = value.clone();
        }
        let answer = session.explore(arguments);
        crate::explore_rules::names_only_explore(&answer);
        answer
    };
    let answer = structure(json!({"aspects":["structure"]}));
    success(&answer);
    assert_eq!(answer["basis"], found["evidenceBasis"]);
    assert_ne!(answer["data"]["sections"][0]["rows"], json!([]), "{answer}");
    for refused in [
        json!({"aspects":["declaration"]}),
        json!({"aspects":["structure"],"depth":33}),
    ] {
        let answer = structure(refused);
        assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap()
                .contains("`depth`")
        );
    }
    let again = search(
        &mut session,
        json!({"query":"two","expectedBasis":answer["basis"]}),
    );
    assert_eq!(again["evidenceBasis"], answer["basis"]);
}

/// A connection lists and accepts exactly Explore, search and show.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_serves_exactly_explore_search_and_show() {
    let checkout =
        Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", "fn a() {}\n")]).await;
    let mut session = checkout.session();
    let listed = session.request("tools/list", json!({}));
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["trellis_explore", "trellis_search", "trellis_show"]);
    for name in ["trellis_outgoing_calls", "trellis_workspace_describe"] {
        let reply = session.request(
            "tools/call",
            json!({"name":name,"arguments":{"schemaVersion":1}}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{name}: {reply}");
    }
}

/// Real answers of every shape, a failure included, fit the full schema and the envelope.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_answers_fit_both_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let source = copies("handle", 12);
    let checkout = Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", &source)]).await;
    let mut session = checkout.session();
    let schema = |schemas| {
        advertised(schemas)
            .into_iter()
            .find(|entry| entry["name"] == "trellis_search")
            .unwrap()["outputSchema"]
            .clone()
    };
    let (full, envelope) = (schema(OutputSchemas::Full), schema(OutputSchemas::Envelope));
    let pairs: Vec<Value> = [
        json!({"query":"handle"}),
        json!({"query":"handle","limit":1}),
        json!({"query":"handle","limit":3}),
        json!({"query":"handles"}),
        json!({"query":"some handle","role":"test"}),
        json!({"query":"handle","match":"meaning"}),
        json!({"query":"sid:v1:","match":"name","limit":50}),
        json!({"query":"absent","match":"name"}),
        json!({"query":"handle","app":"none"}),
        json!({"query":"handle","match":"name","role":"any"}),
    ]
    .into_iter()
    .map(|arguments| {
        json!({"name":"trellis_search","structuredContent":search(&mut session, arguments),
            "fullSchema":full,"advertisedSchema":envelope})
    })
    .collect();
    crate::mcp_protocol::validate_structured_content(&pairs);
}

/// A failure before the first index publication fits both schemas too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_before_the_index_is_ready_fits_both_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("a.js"), "export function a() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let mut session = checkout.session();
    let schema = |schemas| advertised(schemas)[1]["outputSchema"].clone();
    let pairs: Vec<Value> = ["auto", "name", "meaning"]
        .into_iter()
        .map(|mode| {
            let failed = search(&mut session, json!({"query":"a","match":mode}));
            assert_eq!(
                failed["error"]["code"], "index_not_ready",
                "{mode}: {failed}"
            );
            assert_eq!(failed["error"]["retryable"], true);
            assert_eq!(failed["error"]["indexState"], "indexing");
            assert_eq!(
                failed["error"]["progress"],
                json!({"completed":0,"total":null})
            );
            json!({"name":"trellis_search","structuredContent":failed,
                "fullSchema":schema(OutputSchemas::Full),
                "advertisedSchema":schema(OutputSchemas::Envelope)})
        })
        .collect();
    crate::mcp_protocol::validate_structured_content(&pairs);
}
