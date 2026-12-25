#![cfg(feature = "test-support")]
//! `trellis_search` (#1744): its modes, exact-name tier, app and role filters, and the
//! round trip of each hit's `target` through Explore.
use crate::explore_catalog::{Checkout, Session, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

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
    // `preview` lacks every other tool, so no hint or error may name one (#1744 §5).
    crate::explore_rules::names_only_explore(&answer);
    answer
}

/// The hits with their `defaults` written back.
fn hits(answer: &Value) -> Vec<Value> {
    assert!(answer.get("error").is_none(), "{answer}");
    let data = &answer["data"];
    data["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| {
            let mut hit = hit.clone();
            for (key, value) in data["defaults"].as_object().into_iter().flatten() {
                if hit.get(key).is_none() {
                    hit[key] = value.clone();
                }
            }
            hit
        })
        .collect()
}

fn exact(answer: &Value) -> Vec<Value> {
    hits(answer)
        .into_iter()
        .filter(|hit| hit["matchedBy"][0] == "name")
        .collect()
}

fn status(answer: &Value) -> &str {
    answer["data"]["exactName"]["status"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_ties_put_production_first_then_ranked_hits_fill_the_page() {
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/lib.rs",
            "pub fn Render() {}\npub fn render_page() { }\npub struct View { pub render: u8 }\n#[cfg(test)]\nmod tests {\n    fn render() {}\n}\n",
        ),
    ])
    .await;
    let mut session = checkout.session(ToolSet::Preview);
    let answer = search(&mut session, json!({"query":"render"}));
    let rows = hits(&answer);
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
    assert_eq!(rows[..3], exact[..], "the tier starts the page");
    assert_eq!(answer["data"]["match"], "auto");
    assert_eq!(status(&answer), "all");
    assert_eq!(answer["truncated"], false);
    // A row both tiers hold is listed once, with every arm.
    assert_eq!(rows[0]["matchedBy"], json!(["name", "lexical"]), "{answer}");
    let targets: std::collections::BTreeSet<_> =
        rows.iter().map(|hit| hit["target"].to_string()).collect();
    assert_eq!(targets.len(), rows.len());
    let ranks: Vec<_> = rows
        .iter()
        .map(|hit| hit["rank"].as_u64().unwrap())
        .collect();
    assert_eq!(ranks, (1..=rows.len() as u64).collect::<Vec<_>>());

    // `role` filters the tier; a query with a space takes no exact tier.
    let tests = search(&mut session, json!({"query":"render","role":"test"}));
    assert!(
        hits(&tests).iter().all(|hit| hit["role"] == "test"),
        "{tests}"
    );
    assert_eq!(status(&tests), "all");
    let words = search(&mut session, json!({"query":"render page"}));
    assert!(words["data"].get("exactName").is_none(), "{words}");
    assert!(words["data"].get("searchIndex").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_exact_tier_says_whether_the_limit_cut_it() {
    let source = copies("handle", 4);
    let checkout = Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", &source)]).await;
    let mut session = checkout.session(ToolSet::Preview);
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
    let note = more["data"]["exactName"]["note"].as_str().unwrap();
    for part in ["prefix and substring", "no role", "500"] {
        assert!(note.contains(part), "{note}");
    }
}

/// Exact names that end before the page does, or exactly fill it, are `all`, although the
/// ranked hits behind them overflow `limit`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_exact_tier_is_whole_while_ranked_hits_overflow() {
    let source =
        copies("handle", 2) + "pub fn handle_a() {}\npub fn handle_b() {}\npub fn handle_c() {}\n";
    let checkout = Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", &source)]).await;
    let mut session = checkout.session(ToolSet::Preview);
    for limit in [3, 2] {
        let answer = search(&mut session, json!({"query":"handle","limit":limit}));
        assert_eq!(hits(&answer).len(), limit, "{answer}");
        assert_eq!(
            (exact(&answer).len(), status(&answer)),
            (2, "all"),
            "{answer}"
        );
        assert_eq!(answer["truncated"], true);
        assert_eq!(answer["truncationReason"], "limit");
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
    let mut session = checkout.session(ToolSet::Preview);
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
        (json!({"app":"web","role":"test"}), 0, "all"),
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
    let mut session = checkout.session(ToolSet::Preview);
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
    let classic = checkout.session(ToolSet::Default).ask(
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"render"}),
    );
    assert_eq!(answer["warnings"], classic["warnings"]);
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
    let mut session = checkout.session(ToolSet::Preview);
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
    // Without the app, the tier reads every row.
    let whole = search(&mut session, json!({"query":"handle"}));
    assert_eq!(status(&whole), "more");
}

/// `name` and `meaning` hold the classic tools' rows in order at an equal limit, with and
/// without an app, including an app hit past the lexical arm's cutoff.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn name_and_meaning_equal_the_classic_relations() {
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
    let mut classic = checkout.session(ToolSet::Default);
    let mut session = checkout.session(ToolSet::Preview);
    for query in ["render", "sid:v1:", "Page", "absent"] {
        for app in [None, Some("web")] {
            for limit in [1, 10] {
                let mut call = json!({"schemaVersion":1,"query":query,"limit":limit});
                if let Some(app) = app {
                    call["app"] = json!(app);
                }
                for (mode, tool, field) in [
                    ("name", "trellis_find_symbols", "symbols"),
                    ("meaning", "trellis_search_symbols", "hits"),
                ] {
                    let theirs = classic.ask(tool, call.clone());
                    let mut mine = call.clone();
                    mine["match"] = json!(mode);
                    let mine = search(&mut session, mine);
                    let targets: Vec<_> = hits(&mine)
                        .iter()
                        .map(|hit| hit["target"].clone())
                        .collect();
                    let symbols: Vec<_> = theirs["data"][field]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|symbol| symbol["symbolId"].clone())
                        .collect();
                    assert_eq!(targets, symbols, "{mode} {query} {app:?} {limit}");
                    for key in ["truncated", "truncationReason", "partial", "warnings"] {
                        assert_eq!(mine[key], theirs[key], "{mode} {query} {key}");
                    }
                }
            }
        }
    }
    for role in ["any", "production", "test"] {
        let mut call = json!({"schemaVersion":1,"query":"render","role":role,"limit":10});
        let theirs = classic.ask("trellis_search_symbols", call.clone());
        call["match"] = json!("meaning");
        let mine = search(&mut session, call);
        let targets: Vec<_> = hits(&mine)
            .iter()
            .map(|hit| hit["target"].clone())
            .collect();
        let symbols: Vec<_> = theirs["data"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|symbol| symbol["symbolId"].clone())
            .collect();
        assert!(!targets.is_empty(), "{role}: {mine}");
        assert_eq!(targets, symbols, "{role}");
        assert_eq!(mine["truncated"], theirs["truncated"], "{role}");
        assert!(role == "any" || hits(&mine).iter().all(|hit| hit["role"] == role));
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
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/lib.rs",
            "pub struct A;\nimpl A { pub fn open() {} }\n#[cfg(unix)]\npub fn twin() {}\n#[cfg(windows)]\npub fn twin() {}\n",
        ),
    ])
    .await;
    let mut session = checkout.session(ToolSet::Preview);
    let every = search(
        &mut session,
        json!({"query":"sid:v1:","match":"name","limit":50}),
    );
    let rows = hits(&every);
    assert!(rows.iter().any(|hit| hit["name"].is_null()), "{every}");
    for hit in &rows {
        let answer = session.explore(json!({"schemaVersion":1,"target":hit["target"],
            "aspects":["declaration"],"expectedBasis":every["evidenceBasis"],"detail":"full"}));
        success(&answer);
        assert_eq!(
            answer["data"]["resolved"]["identity"]["syntaxId"], hit["target"],
            "{answer}"
        );
        assert_eq!(answer["basis"], every["evidenceBasis"]);
        // Explore's `basis` pins a search too.
        let again = search(
            &mut session,
            json!({"query":"twin","expectedBasis":answer["basis"]}),
        );
        assert_eq!(again["evidenceBasis"], answer["basis"]);
    }
    let twins: Vec<_> = rows.iter().filter(|hit| hit["name"] == "twin").collect();
    assert_eq!(twins.len(), 2, "{every}");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_calls_fail_typed() {
    let checkout =
        Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", "pub fn one() {}\n")]).await;
    let mut session = checkout.session(ToolSet::Preview);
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

/// `structure` and `depth` (#1783) work in `preview`, at a search's basis and back, and a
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
    let mut session = checkout.session(ToolSet::Preview);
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

/// A preview connection lists and accepts exactly Explore, search and show.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_serves_exactly_explore_search_and_show() {
    let checkout =
        Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", "fn a() {}\n")]).await;
    let mut session = checkout.session(ToolSet::Preview);
    let listed = session.request("tools/list", json!({}));
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["trellis_explore", "trellis_search", "trellis_show"]);
    for name in trellis::mcp::catalog::NAMES {
        if name == "trellis_show" {
            continue;
        }
        let reply = session.request(
            "tools/call",
            json!({"name":name,"arguments":{"schemaVersion":1}}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{name}: {reply}");
    }
    for set in [ToolSet::Default, ToolSet::All, ToolSet::Explore] {
        let reply = checkout.session(set).request(
            "tools/call",
            json!({"name":"trellis_search","arguments":{"schemaVersion":1,"query":"a"}}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{set:?}: {reply}");
    }
}

/// Real answers of every shape, a failure included, fit the full schema and the envelope.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_answers_fit_both_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let source = copies("handle", 12);
    let checkout = Checkout::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", &source)]).await;
    let mut session = checkout.session(ToolSet::Preview);
    let schema = |schemas| {
        advertised(schemas, ToolSet::Preview)
            .into_iter()
            .find(|entry| entry["name"] == "trellis_search")
            .unwrap()["outputSchema"]
            .clone()
    };
    let (full, envelope) = (schema(OutputSchemas::Full), schema(OutputSchemas::Envelope));
    let pairs: Vec<Value> = [
        json!({"query":"handle"}),
        json!({"query":"handle","limit":1}),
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
    let mut session = checkout.session(ToolSet::Preview);
    let schema = |schemas| advertised(schemas, ToolSet::Preview)[1]["outputSchema"].clone();
    let pairs: Vec<Value> = ["auto", "name", "meaning"]
        .into_iter()
        .map(|mode| {
            let failed = search(&mut session, json!({"query":"a","match":mode}));
            assert_eq!(
                failed["error"]["code"], "index_not_ready",
                "{mode}: {failed}"
            );
            assert_eq!(failed["error"]["retryable"], true);
            json!({"name":"trellis_search","structuredContent":failed,
                "fullSchema":schema(OutputSchemas::Full),
                "advertisedSchema":schema(OutputSchemas::Envelope)})
        })
        .collect();
    crate::mcp_protocol::validate_structured_content(&pairs);
}
