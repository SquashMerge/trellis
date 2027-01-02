#![cfg(feature = "test-support")]
//! #2104: a search with one exact match also lists its first callers, as `trellis_explore` does.
use crate::explore_catalog::{Checkout, Session};
use crate::explore_uses::{FILES, captured, imported_files};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// As many as a search lists.
const ROWS: u64 = 8;

fn search(session: &mut Session, query: &str, extra: Value) -> Value {
    let mut call = json!({"schemaVersion":1,"query":query});
    let extra = extra.as_object().unwrap().clone();
    call.as_object_mut().unwrap().extend(extra);
    session.ask("trellis_search", call)
}

/// The only hit of an answer.
fn hit(answer: &Value) -> &Value {
    let hits = answer["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{answer:#}");
    &hits[0]
}

/// What a search shows of Explore's answer to the same question.
fn explored(session: &mut Session, target: &Value) -> Value {
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":["callers"],"limit":ROWS}));
    let section = crate::explore_catalog::section(&answer, "callers");
    let mut shown = json!({});
    for field in ["rows", "meta", "page"] {
        shown[field] = section[field].clone();
    }
    for field in ["warnings", "semanticStatus"] {
        if let Some(value) = answer.get(field) {
            shown[field] = value.clone();
        }
    }
    shown
}

/// The captured workspace of one producer's language alone, so that a name is there once.
async fn imported(producer: &str, edit: Option<(&str, &str)>) -> Checkout {
    let own: &[&str] = match producer {
        "rust-analyzer" => &["Cargo.toml", "src/"],
        "pyrefly" => &["pyproject.toml", "rates.py", "table.py"],
        "scip-typescript" => &["tsconfig.json", "ts/"],
        _ => unreachable!(),
    };
    let files: Vec<_> = FILES
        .iter()
        .copied()
        .filter(|(path, _)| own.iter().any(|own| path.starts_with(own)))
        .collect();
    imported_files(&files, producer, captured(producer), edit).await
}

/// Rows, proof labels, completeness, uses, page and warnings are Explore's: by current evidence,
/// by older evidence after an edit, and without any.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_callers_are_those_of_explore() {
    let edit = Some(("src/other.rs", "pub fn other() {}\n"));
    for (producer, edit) in [
        ("rust-analyzer", None),
        ("rust-analyzer", edit),
        ("scip-typescript", None),
        ("pyrefly", None),
    ] {
        let checkout = imported(producer, edit).await;
        let mut session = checkout.session();
        let answer = search(&mut session, "flat", json!({}));
        let hit = hit(&answer);
        let expected = explored(&mut session, &hit["target"]);
        assert_eq!(expected["rows"].as_array().unwrap().len(), ROWS as usize);
        assert!(expected["meta"]["completeness"].is_object(), "{expected:#}");
        assert!(expected["meta"]["uses"].is_object(), "{expected:#}");
        assert_eq!(hit["callers"], expected, "{producer}");
        assert_eq!(answer["truncated"], false, "{answer:#}");
        let stale = crate::explore_catalog::codes(&expected).contains(&"staleEvidence");
        assert_eq!(stale, edit.is_some(), "{expected:#}");
    }
    let checkout = Checkout::with_files(&[("src/lib.rs", SOURCE)]).await;
    let mut session = checkout.session();
    for name in ["popular", "unused"] {
        let answer = search(&mut session, name, json!({}));
        let hit = hit(&answer);
        assert_eq!(hit["callers"], explored(&mut session, &hit["target"]));
    }
}

/// A function with 21 callers and one without, a type, a constant, and one name twice, once in
/// a test.
const SOURCE: &str = concat!(
    "pub fn popular() {}\npub fn unused() {}\npub struct Shape;\npub const SIZE: u32 = 1;\n",
    "pub fn a1() { popular() }\npub fn a2() { popular() }\npub fn a3() { popular() }\n",
    "pub fn a4() { popular() }\npub fn a5() { popular() }\npub fn a6() { popular() }\n",
    "pub fn a7() { popular() }\npub fn a8() { popular() }\npub fn a9() { popular() }\n",
    "pub fn b1() { popular() }\npub fn b2() { popular() }\npub fn b3() { popular() }\n",
    "pub fn b4() { popular() }\npub fn b5() { popular() }\npub fn b6() { popular() }\n",
    "pub fn b7() { popular() }\npub fn b8() { popular() }\npub fn b9() { popular() }\n",
    "pub fn c1() { popular() }\npub fn c2() { popular() }\npub fn c3() { popular() }\n",
    "pub fn twice() {}\n#[cfg(test)]\nmod tests {\n    fn twice() {}\n}\n",
);

/// #2154: a `mod name;` whose file isn't indexed leaves every caller list with a gap: compact
/// and full, in a search, and if `paths` leaves the file with the `mod` out. A byte order mark
/// before it changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_whose_file_is_not_indexed_leaves_every_list_with_gaps() {
    for (text, status) in [
        ("mod target;\nmod hidden;\n", "gaps"),
        ("\u{feff}mod hidden;\nmod target;\n", "gaps"),
        ("mod target;\n", "complete"),
    ] {
        let checkout = Checkout::with_files(&[
            (".gitignore", "hidden.rs\n"),
            ("src/lib.rs", text),
            ("src/target.rs", "pub fn popular() {}\n"),
            ("src/hidden.rs", "fn h() { crate::target::popular() }\n"),
        ])
        .await;
        let mut session = checkout.session();
        let check = |completeness: &Value, answer: &Value| {
            assert_eq!(completeness["status"], status, "{text:?} {answer:#}");
            let unread = completeness["reasons"]
                .as_array()
                .is_some_and(|reasons| reasons.contains(&json!("unreadSource")));
            assert_eq!(unread, status == "gaps", "{text:?} {answer:#}");
        };
        let answer = search(&mut session, "popular", json!({}));
        let found = hit(&answer);
        check(&found["callers"]["meta"]["completeness"], &answer);
        // The file is named as Explore names it.
        assert_eq!(found["callers"], explored(&mut session, &found["target"]));
        let line = if text.starts_with("mod target") { 2 } else { 1 };
        let places = json!([{"path":"src/lib.rs","line":line,"kind":"module"}]);
        assert_eq!(
            found["callers"]["meta"]["completeness"].get("unreadPlaces"),
            (status == "gaps").then_some(&places),
            "{answer:#}"
        );
        for paths in [None, Some(["src/target.rs"])] {
            for detail in ["compact", "full"] {
                let mut call = json!({"schemaVersion":1,"kind":"symbol",
                    "target":"src/target.rs::popular","aspects":["callers"],"detail":detail});
                if let Some(paths) = paths {
                    call["paths"] = json!(paths);
                }
                let answer = session.explore(call);
                let meta = &crate::explore_catalog::section(&answer, "callers")["meta"];
                let completeness = if detail == "compact" {
                    &meta["completeness"]
                } else {
                    &meta["native"]["incoming"]["completeness"]
                };
                check(completeness, &answer);
            }
        }
    }
}

/// Of 21 callers a search lists the first, says how many there are, and where Explore goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_list_says_that_it_goes_on() {
    let checkout = Checkout::with_files(&[("src/lib.rs", SOURCE)]).await;
    let mut session = checkout.session();
    let answer = search(&mut session, "popular", json!({}));
    let callers = &hit(&answer)["callers"];
    assert_eq!(callers["rows"].as_array().unwrap().len(), ROWS as usize);
    assert_eq!(
        callers["page"],
        json!({"offset":0,"nextOffset":ROWS,"total":21})
    );
    assert_eq!(
        answer["data"]["note"],
        "Only exact matches. For similar code, use `match:\"meaning\"`. `callers` shows 8 of 21 \
         listed rows. Status of the whole list: `listed`. Calls and other uses can be missing. For more in the same checkout, pass `target` to trellis_explore with `kind:\"symbol\"`, \
         `aspects:[\"callers\"]`, `offset:8` and this answer's `evidenceBasis` as `expectedBasis`."
    );
    // The next page starts where this one ends, at the search's basis.
    let rest = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":hit(&answer)["target"],"aspects":["callers"],"limit":50,
        "offset":callers["page"]["nextOffset"],"expectedBasis":answer["evidenceBasis"]}));
    let rest = crate::explore_catalog::section(&rest, "callers");
    assert_eq!(rest["rows"].as_array().unwrap().len(), 21 - ROWS as usize);
    let none = search(&mut session, "unused", json!({}));
    assert_eq!(
        none["data"]["note"],
        "Only exact matches. For similar code, use `match:\"meaning\"`. `callers` shows 0 of 0 \
         listed rows. Status of the whole list: `complete`. The list has the measured calls by \
         this name that reach this declaration, in the searched files at this basis. Other calls \
         and uses can be missing."
    );
    let none = &hit(&none)["callers"];
    assert_eq!(none["rows"], json!([]));
    assert_eq!(
        none["page"],
        json!({"offset":0,"nextOffset":null,"total":0})
    );
}

/// Only an `auto` answer with one exact match, a function, method or constructor that calls name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_single_exact_match_that_is_called_has_callers() {
    let script = "export class Box {\n  constructor() {}\n  get width() { return 1 }\n  set height(value) {}\n  \
        open() {}\n}\nexport const arrow = () => 1;\n";
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", SOURCE),
        ("src/main.rs", "fn main() {}\n"),
        ("web/box.ts", script),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n",
        ),
        (
            "stock.py",
            "class Stock:\n    def __init__(self):\n        pass\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    for (query, extra, listed) in [
        ("popular", json!({}), true),
        ("open", json!({}), true),
        // #2006: calls that create an object aren't searched for, and the list says so.
        ("__init__", json!({}), true),
        ("constructor", json!({}), true),
        // The filters choose the declaration.
        ("twice", json!({"role":"production"}), true),
        ("twice", json!({"role":"test"}), true),
        ("popular", json!({"app":"srv"}), true),
        ("twice", json!({}), false),
        ("twice", json!({"limit":1}), false),
        ("Shape", json!({}), false),
        ("SIZE", json!({}), false),
        ("width", json!({}), false),
        ("height", json!({}), false),
        ("arrow", json!({}), false),
        ("popular", json!({"match":"name"}), false),
        ("popular", json!({"match":"meaning"}), false),
        ("popula", json!({}), false),
    ] {
        let answer = search(&mut session, query, extra.clone());
        let Some(hits) = answer["data"]["hits"].as_array() else {
            panic!("{query} {extra}: {answer:#}");
        };
        for hit in hits {
            let callers = hit.get("callers");
            assert_eq!(callers.is_some(), listed, "{query} {extra}: {answer:#}");
            assert!(callers.is_none_or(|callers| callers["rows"].is_array()));
        }
        assert!(!hits.is_empty() || query == "popula", "{query}: {answer:#}");
        let note = answer["data"]["note"].as_str().unwrap();
        assert_eq!(note.contains("`callers` shows "), listed, "{query}: {note}");
    }
    let all = search(&mut session, "popular", json!({}));
    // The search keeps its own warnings, also one that the callers have too.
    for warnings in [&all["warnings"], &hit(&all)["callers"]["warnings"]] {
        let codes = warnings.as_array().unwrap().iter();
        assert!(
            codes.map(|w| &w["code"]).any(|code| code == "syntaxOnly"),
            "{all:#}"
        );
    }
    let plain = search(&mut session, "Shape", json!({}));
    assert_eq!(all["warnings"], plain["warnings"]);
    let init = search(&mut session, "__init__", json!({}));
    let completeness = &hit(&init)["callers"]["meta"]["completeness"];
    assert_eq!(completeness["status"], "gaps", "{init:#}");
    let reasons = completeness["reasons"].as_array().unwrap();
    assert!(reasons.contains(&json!("constructorCalls")), "{init:#}");
    // The filters don't limit the callers: `popular`'s are the same with and without `app`.
    let app = search(
        &mut session,
        "popular",
        json!({"app":"srv","role":"production"}),
    );
    assert_eq!(hit(&all)["callers"], hit(&app)["callers"]);
}

/// Callers that take too long are left out and nothing else; the call's own deadline still fails
/// it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_that_take_too_long_are_left_out() {
    let checkout = Checkout::with_files(&[("src/lib.rs", SOURCE)]).await;
    let plain = search(&mut checkout.session(), "unused", json!({"match":"name"}));
    let paused = |by: Duration| {
        let checkout = &checkout;
        async move {
            let runtime = checkout.runtime().await;
            let mut hooks = crate::mcp_protocol::paused_clock_hooks(&runtime);
            let clock = runtime.clone();
            hooks.explore = Some(Arc::new(move |stage| {
                if stage == trellis::mcp::explore::Stage::Captured {
                    clock.advance_mcp_clock_for_tests(by);
                }
            }));
            search(&mut checkout.hooked(hooks), "popular", json!({}))
        }
    };
    let in_time = paused(Duration::from_millis(1_900)).await;
    assert_eq!(hit(&in_time)["callers"]["page"]["total"], 21);
    let late = paused(Duration::from_secs(2)).await;
    let mut expected = in_time.clone();
    expected["data"]["hits"][0]["callers"] = json!({"omitted":"time"});
    expected["data"]["note"] = late["data"]["note"].clone();
    assert_eq!(late, expected);
    assert!(
        late["data"]["note"]
            .as_str()
            .unwrap()
            .starts_with("Only exact matches."),
        "{late:#}"
    );
    assert_eq!(plain["evidenceBasis"], late["evidenceBasis"]);
    // Less than a second is left of the call when the callers would begin.
    let runtime = checkout.runtime().await;
    let mut hooks = crate::mcp_protocol::paused_clock_hooks(&runtime);
    let clock = runtime.clone();
    hooks.explore = Some(Arc::new(|_| panic!("no time was left for the callers")));
    hooks.call_admitted = Some(Arc::new(move |_| {
        clock.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE - Duration::from_millis(500));
    }));
    let near = search(&mut checkout.hooked(hooks), "popular", json!({}));
    assert_eq!(hit(&near)["callers"], json!({"omitted":"time"}));
    let failed = paused(trellis::mcp::CALL_DEADLINE).await;
    assert_eq!(failed["error"]["code"], "deadline_exceeded", "{failed:#}");
}

/// A read that is retried doesn't give the callers their two seconds again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_read_keeps_its_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let checkout = Checkout::with_files(&[("src/lib.rs", SOURCE)]).await;
    let runtime = checkout.runtime().await;
    let mut hooks = crate::mcp_protocol::paused_clock_hooks(&runtime);
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    hooks.explore = Some(Arc::new(move |stage| {
        if stage == trellis::mcp::explore::Stage::Captured {
            // Contention right after the first read of the callers has started.
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                runtime.mcp_busy_reads_for_tests(1).unwrap();
            }
            runtime.advance_mcp_clock_for_tests(Duration::from_millis(1_500));
        }
    }));
    let answer = search(&mut checkout.hooked(hooks), "popular", json!({}));
    assert_eq!(hit(&answer)["callers"], json!({"omitted":"time"}));
    assert_eq!(reads.load(Ordering::Relaxed), 2);
}

/// A syntax ID names its declaration alone, also when a module is named like it (#2159). So the
/// callers are those of the hit, and the note leads to the next ones when `target` is the ID.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_named_like_the_syntax_id_changes_nothing() {
    let mut source = "export function greet() {}\n".to_owned();
    for caller in 0..10 {
        source += &format!("export function caller{caller}() {{ greet(); }}\n");
    }
    let temp = tempfile::tempdir().unwrap();
    let files = [("src/a.ts", source.as_str())];
    let (identity, topology) =
        crate::mcp_protocol::published_inactive_checkout(temp.path(), &files);
    let republish = || crate::rules_revisions::republish(temp.path(), &identity.root).1;
    let greet = crate::graph_fixtures::syntax_id(&republish(), "greet");
    // One is named like the lookup key, so that only the ID is left as `target`. The last one
    // only looks like an ID.
    let other = format!("sid:v1:{}", "0".repeat(32));
    let modules =
        ["src/a.ts::greet", &greet, &other].map(|name| format!("declare module \"{name}\" {{}}\n"));
    std::fs::write(identity.root.join("src/ambient.d.ts"), modules.concat()).unwrap();
    republish();
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let answer = search(&mut session, "greet", json!({}));
    let hit = hit(&answer);
    assert_eq!(hit["target"], greet, "{answer:#}");
    assert_eq!(hit["callers"]["page"]["total"], 10, "{answer:#}");
    assert_eq!(hit["callers"], explored(&mut session, &hit["target"]));
    let note = answer["data"]["note"].as_str().unwrap();
    assert!(note.contains("`offset:8`"), "{note}");
    let next = session.explore(
        json!({"schemaVersion":1,"kind":"symbol","target":hit["target"],
        "aspects":["callers"],"offset":8,"expectedBasis":answer["evidenceBasis"]}),
    );
    let rows = &crate::explore_catalog::section(&next, "callers")["rows"];
    let callers: Vec<_> = rows.as_array().unwrap().iter().collect();
    assert_eq!(callers.len(), 2, "{next:#}");
    let listed = hit["callers"]["rows"].as_array().unwrap();
    assert!(callers.iter().all(|row| !listed.contains(row)), "{next:#}");
    // The names are still found where no declaration has them as its ID.
    let named = |session: &mut Session, target: &str| {
        session.explore(json!({"schemaVersion":1,"kind":"symbol","target":target,
            "aspects":["declaration"]}))
    };
    let module = named(&mut session, &other);
    assert_eq!(
        module["data"]["resolved"]["path"], "src/ambient.d.ts",
        "{module:#}"
    );
    let both = named(&mut session, "src/a.ts::greet");
    assert!(both["data"]["resolved"].is_null(), "{both:#}");
}

/// A bound that Explore fails on leaves the callers out, and the search lists its hit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_past_a_bound_are_left_out() {
    // SAFETY: nextest gives this test its own process, and nothing reads the environment yet:
    // each thread takes its limit from it once, when it first needs one.
    unsafe { std::env::set_var("TRELLIS_TEST_SITE_LIMIT", "4") };
    let checkout = crate::explore_uses::mixed(8).await;
    let mut session = checkout.session();
    let target = "src/endpoint.rs::target";
    let failed = session.explore(json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":["callers"]}));
    assert_eq!(failed["error"]["code"], "bounded_work", "{failed:#}");
    let name = target.rsplit("::").next().unwrap();
    let answer = search(&mut session, name, json!({}));
    assert_eq!(hit(&answer)["callers"], json!({"omitted":"bounded_work"}));
}

/// Damaged evidence fails the search as it fails Explore.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damaged_evidence_fails_the_search() {
    let temp = tempfile::tempdir().unwrap();
    let files = [("src/lib.rs", SOURCE)];
    let (identity, topology) =
        crate::mcp_protocol::published_inactive_checkout(temp.path(), &files);
    let index_db = topology.index_db(&identity);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let before = search(&mut session, "popular", json!({}));
    assert!(hit(&before)["callers"]["rows"].is_array());
    let db = rusqlite::Connection::open(index_db).unwrap();
    db.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let changed = db
        .execute(
            "UPDATE native_version_calls SET id=X'00' WHERE owner_syntax_id IN \
             (SELECT syntax_id FROM native_version_declarations WHERE name='a1')",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(db);
    let answer = search(&mut checkout.session(), "popular", json!({}));
    assert_eq!(answer["error"]["code"], "store_unavailable", "{answer:#}");
    assert!(answer.get("data").is_none());
}

/// Answers with callers fit both schemas.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_with_callers_fit_both_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let checkout = imported("rust-analyzer", None).await;
    let runtime = checkout.runtime().await;
    let mut hooks = crate::mcp_protocol::paused_clock_hooks(&runtime);
    let mut answers = vec![search(&mut checkout.session(), "flat", json!({}))];
    hooks.explore = Some(Arc::new(move |_| {
        runtime.advance_mcp_clock_for_tests(Duration::from_secs(2));
    }));
    answers.push(search(&mut checkout.hooked(hooks), "flat", json!({})));
    assert!(hit(&answers[1])["callers"].get("omitted").is_some());
    let schema = |schemas| {
        advertised(schemas)
            .into_iter()
            .find(|entry| entry["name"] == "trellis_search")
            .unwrap()["outputSchema"]
            .clone()
    };
    let (full, envelope) = (schema(OutputSchemas::Full), schema(OutputSchemas::Envelope));
    let pairs: Vec<Value> = answers
        .into_iter()
        .map(|answer| {
            json!({"name":"trellis_search","structuredContent":answer,
                "fullSchema":full,"advertisedSchema":envelope})
        })
        .collect();
    crate::mcp_protocol::validate_structured_content(&pairs);
}
