#![cfg(feature = "test-support")]
//! Sections page independently; a page never drops a row silently (#1584).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_byte_fit_and_failures() {
    use crate::explore_catalog::{Checkout, rows, section, success};
    let names: Vec<_> = (0..40)
        .map(|at| format!("f{at:02}_{}", "x".repeat(1200)))
        .collect();
    let source = names
        .iter()
        .map(|name| format!("function {name}(x) {{ return x; }}\n"))
        .collect::<String>();
    let checkout = Checkout::with_files(&[("a.js", &source)]).await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let mut offset = 0;
        let mut basis = Value::Null;
        let mut actual = Vec::new();
        loop {
            let mut args = json!({"schemaVersion":1,"target":".","kind":"workspace",
                "aspects":["metrics"],"metric":"parameters","detail":detail,"limit":50});
            if !basis.is_null() {
                args["expectedBasis"] = basis.clone();
                args["offset"] = json!(offset);
            }
            let (answer, bytes) = session.explore_wire(args);
            success(&answer);
            assert!(
                bytes <= if detail == "compact" { 65_536 } else { 49_152 },
                "{detail}: {bytes} bytes"
            );
            basis = answer["basis"].clone();
            let page = section(&answer, "metrics");
            assert_eq!(page["page"]["total"], names.len());
            assert_eq!(page["meta"]["metrics"]["eligibleCount"], names.len());
            let values = rows(page, "metric");
            assert!(!values.is_empty());
            actual.extend(
                values
                    .iter()
                    .map(|row| row["name"].as_str().unwrap().to_owned()),
            );
            match page["page"]["nextOffset"].as_u64() {
                Some(next) => {
                    assert!(next > offset);
                    assert!(values.len() < 50, "must cut on bytes before the row limit");
                    offset = next;
                }
                None => break,
            }
        }
        assert_eq!(actual, names);
    }
    let huge = format!("function f{}() {{}}\n", "x".repeat(70_000));
    let checkout = Checkout::with_files(&[("a.js", &huge)]).await;
    for detail in ["compact", "full"] {
        let failed = checkout.session().explore(json!({"schemaVersion":1,
            "target":".","kind":"workspace","aspects":["metrics"],"detail":detail}));
        assert_eq!(failed["error"]["code"], "range_too_large", "{failed}");
        assert!(failed.get("data").is_none());
    }
    // Whole-scope partialFiles are required full metadata, even with no callable rows.
    let files: Vec<_> = (0..400)
        .map(|at| (format!("bad{at:03}.js"), "const broken = ;\n"))
        .collect();
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), *text))
        .collect();
    let checkout = Checkout::with_files(&borrowed).await;
    let compact = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["metrics"]}));
    success(&compact);
    assert_eq!(
        section(&compact, "metrics")["meta"]["metrics"]["partialFileCount"],
        400
    );
    let full = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["metrics"],"detail":"full"}));
    assert_eq!(full["error"]["code"], "range_too_large", "{full}");
    assert!(full.get("data").is_none());

    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", r#"{"name":"app"}"#),
            ("a.js", "function a() {}\n"),
            (
                ".trellis/rules.toml",
                "version=1\n[layers.local]\norder=1\npaths=['a.js']\n",
            ),
        ],
    );
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    let builds = scheduler.architecture_builds_for_tests();
    let native = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["metrics"]}));
    success(&native);
    assert_eq!(scheduler.architecture_builds_for_tests(), builds);
    let clock = std::sync::Arc::downgrade(&runtime);
    // Exhaust the publication wait while retaining the one-second answer reserve.
    runtime.set_mcp_building_gate_for_tests(std::sync::Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(std::time::Duration::from_secs(4));
    }));
    for (target, kind) in [("local", "layer"), ("package.json", "app")] {
        let clock = runtime.clone();
        let failed = checkout
            .hooked(trellis::mcp::TransportHooksForTests {
                paused_clock_for_tests: Some(std::sync::Arc::new(move || {
                    clock.mcp_call_clock_now_for_tests()
                })),
                ..Default::default()
            })
            .explore(json!({"schemaVersion":1,
            "target":target,"kind":kind,"aspects":["metrics"]}));
        assert_eq!(failed["error"]["code"], "building", "{failed}");
        assert_eq!(failed["error"]["retryable"], true);
        assert!(failed["error"].get("progress").is_some());
        assert!(failed["error"]["progress"].is_null() || failed["error"]["progress"].is_object());
        assert!(failed.get("data").is_none());
    }
    let clock = runtime.clone();
    let transport_clock = runtime.clone();
    let mut deadline = checkout.hooked(trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(std::sync::Arc::new(move || {
            transport_clock.mcp_call_clock_now_for_tests()
        })),
        explore: Some(std::sync::Arc::new(move |stage| {
            if stage == trellis::mcp::explore::Stage::Materialized {
                clock.advance_mcp_clock_for_tests(std::time::Duration::from_secs(60));
            }
        })),
        ..Default::default()
    });
    let failed = deadline.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["declaration","metrics"]}));
    assert_eq!(failed["error"]["code"], "deadline_exceeded", "{failed}");
    assert!(failed.get("data").is_none());
}

use crate::explore_catalog::{Checkout, Session, section, success};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_declaration_cursor_and_fit() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let whole = bounded_explore(
            &mut session,
            json!({"schemaVersion":1,
            "target":".","kind":"workspace","detail":detail,"limit":50}),
        );
        success(&whole);
        let declaration = section(&whole, "declaration");
        let mut fixed = crate::explore_catalog::typed_rows(declaration);
        let paged = |row: &Value| row["type"] == "app" || row["type"] == "no_app";
        let expected = fixed.split_off(fixed.iter().position(paged).unwrap());
        // The status, and the languages: only those with files in a compact answer (#1941).
        assert_eq!(fixed.len(), if detail == "full" { 6 } else { 3 });
        assert_eq!(declaration["page"]["total"], expected.len());
        assert!(expected.len() > 1);
        let mut actual = Vec::new();
        let mut offset = json!(0);
        while !offset.is_null() {
            let page = bounded_explore(
                &mut session,
                json!({"schemaVersion":1,
                "target":".","kind":"workspace","detail":detail,"aspects":["declaration"],
                "expectedBasis":whole["basis"],"offset":offset,"limit":1}),
            );
            success(&page);
            let declaration = section(&page, "declaration");
            let values = crate::explore_catalog::typed_rows(declaration);
            assert_eq!(&values[..fixed.len()], fixed.as_slice());
            assert_eq!(values.len(), fixed.len() + 1);
            actual.extend_from_slice(&values[fixed.len()..]);
            offset = declaration["page"]["nextOffset"].clone();
        }
        assert_eq!(actual, expected);
        let end = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "detail":detail,"aspects":["declaration"],"offset":expected.len()}));
        success(&end);
        assert_eq!(
            crate::explore_catalog::typed_rows(section(&end, "declaration")),
            fixed
        );
        assert_eq!(
            section(&end, "declaration")["page"]["nextOffset"],
            Value::Null
        );
        let past = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "aspects":["declaration"],"offset":expected.len()+1}));
        assert_eq!(past["error"]["code"], "range_too_large");
    }
    // Long app names force section-byte paging below limit, with the fixed
    // status/languages repeated and charged on every continuation.
    let manifests: Vec<_> = (0..30)
        .map(|index| {
            (
                format!("apps/a{index:02}/package.json"),
                format!("{{\"name\":\"app{index:02}{}\"}}\n", "x".repeat(1_200)),
            )
        })
        .collect();
    let sources: Vec<_> = (0..30)
        .map(|index| {
            (
                format!("apps/a{index:02}/index.js"),
                "export function a() {}\n".to_owned(),
            )
        })
        .collect();
    let files: Vec<_> = manifests
        .iter()
        .chain(&sources)
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let first = bounded_explore(
        &mut session,
        json!({"schemaVersion":1,
        "target":".","kind":"workspace","detail":"full","limit":50}),
    );
    success(&first);
    let declaration = section(&first, "declaration");
    let mut next = declaration["page"]["nextOffset"]
        .as_u64()
        .expect("byte cut before 30 apps");
    assert!(next < 30);
    let mut count = declaration["rows"].as_array().unwrap().len() - 6;
    loop {
        let page = bounded_explore(
            &mut session,
            json!({"schemaVersion":1,"target":".",
            "kind":"workspace","aspects":["declaration"],"detail":"full","limit":50,
            "expectedBasis":first["basis"],"offset":next}),
        );
        success(&page);
        let declaration = section(&page, "declaration");
        count += declaration["rows"].as_array().unwrap().len() - 6;
        let Some(offset) = declaration["page"]["nextOffset"].as_u64() else {
            break;
        };
        assert!(offset > next);
        next = offset;
    }
    assert_eq!(count as u64, declaration["page"]["total"].as_u64().unwrap());
    let manifest = format!("{{\"name\":\"{}\"}}\n", "x".repeat(70_000));
    let checkout = Checkout::with_files(&[
        ("package.json", &manifest),
        ("index.js", "export function a() {}\n"),
    ])
    .await;
    let failed = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","detail":"full","limit":1}));
    assert_eq!(failed["error"]["code"], "range_too_large", "{failed}");
    assert!(failed.get("data").is_none());
}

/// #1941: the largest apps come first, a page says how many it leaves out, and a compact
/// overview has no configuration and no rows for languages without files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_lists_the_largest_apps_first_and_says_what_is_left_out() {
    use crate::explore_catalog::rows;
    let sizes = [1, 3, 1, 2, 3];
    let mut files = Vec::new();
    for (app, size) in sizes.iter().enumerate() {
        files.push((
            format!("apps/a{app}/package.json"),
            format!("{{\"name\":\"a{app}\"}}\n"),
        ));
        for file in 0..*size {
            files.push((
                format!("apps/a{app}/f{file}.js"),
                "export function a() {}\n".to_owned(),
            ));
        }
    }
    for file in 0..5 {
        files.push((
            format!("loose/f{file}.js"),
            "export function a() {}\n".to_owned(),
        ));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let mut overview = |detail: &str, offset: u64, limit: u64| {
        let answer = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "aspects":["declaration"],"detail":detail,"offset":offset,"limit":limit}));
        success(&answer);
        answer
    };
    for detail in ["compact", "full"] {
        // Most files are in no app; equal apps keep the inventory's order.
        let listed: Vec<_> =
            crate::explore_catalog::typed_rows(section(&overview(detail, 0, 50), "declaration"))
                .iter()
                .filter_map(|row| match row["type"].as_str().unwrap() {
                    "app" => Some(row["row"]["app"]["name"].clone()),
                    "no_app" => Some(json!("none")),
                    _ => None,
                })
                .collect();
        assert_eq!(listed, ["none", "a1", "a4", "a3", "a0", "a2"], "{detail}");

        for (offset, limit, omitted) in [(0, 2, 4), (2, 3, 1), (5, 1, 0), (0, 6, 0), (6, 1, 0)] {
            let page = overview(detail, offset, limit);
            assert_eq!(
                section(&page, "declaration")["meta"]["workspace"]["apps"],
                json!({"state":"ready","total":5,"omitted":omitted}),
                "{page}"
            );
            assert_eq!(page["truncated"], omitted > 0, "{page}");
            let reason = page.get("truncationReason").cloned().unwrap_or_default();
            let expected = if omitted > 0 {
                json!("limit")
            } else {
                Value::Null
            };
            assert_eq!(reason, expected, "{page}");
        }
    }

    let compact = overview("compact", 0, 1);
    let declaration = section(&compact, "declaration");
    let workspace = &declaration["meta"]["workspace"];
    assert_eq!(
        workspace["languagesWithoutFiles"],
        json!(["java", "rust", "python", "typescript"])
    );
    assert_eq!(rows(declaration, "language").len(), 1);
    assert_eq!(rows(declaration, "language")[0]["language"], "javascript");
    assert!(
        workspace["next"]
            .as_str()
            .unwrap()
            .contains("`kind:\"symbol\"`")
    );
    assert!(workspace.get("limits").is_none());
    let full = overview("full", 0, 1);
    let declaration = section(&full, "declaration");
    assert!(declaration["meta"]["workspace"]["limits"].is_object());
    assert!(
        declaration["meta"]["workspace"]
            .get("languagesWithoutFiles")
            .is_none()
    );
    assert_eq!(rows(declaration, "language").len(), 5);
}

/// #1941: a page that bytes cut has that reason, and counts the apps after the cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_counts_the_apps_that_bytes_cut() {
    let checkout = many_apps().await;
    let answer = checkout
        .session()
        .explore(json!({"schemaVersion":1,"target":".",
        "kind":"workspace","detail":"full","limit":50}));
    success(&answer);
    assert_eq!(answer["truncated"], true, "{answer}");
    assert_eq!(answer["truncationReason"], "response_bytes", "{answer}");
    let declaration = section(&answer, "declaration");
    let shown = crate::explore_catalog::rows(declaration, "app").len();
    assert!(shown > 0 && shown < 50, "{shown}");
    assert_eq!(
        declaration["meta"]["workspace"]["apps"],
        json!({"state":"ready","total":50,"omitted":50 - shown}),
        "{answer}"
    );
}

/// #1953: an overview cut by the size of the whole answer says where it goes on, and isn't
/// `partial`, which is only about coverage here (#1744).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_cut_by_the_answer_is_not_partial() {
    let checkout = many_apps().await;
    let answer = checkout
        .text_session()
        .explore(json!({"schemaVersion":1,"target":".",
        "kind":"workspace","aspects":["declaration","rules"],"limit":50}));
    success(&answer);
    let declaration = section(&answer, "declaration");
    let next = declaration["page"]["nextOffset"].as_u64().unwrap();
    let total = declaration["page"]["total"].as_u64().unwrap();
    assert!(next > 0 && next < total, "{answer}");
    let omitted = answer["data"]["omitted"].as_array().unwrap();
    assert!(
        omitted.contains(&json!({"aspect":"declaration","reason":"over_budget",
            "offset":next,"count":total - next})),
        "{answer}"
    );
    assert_eq!(answer["truncated"], true, "{answer}");
    assert_eq!(answer["truncationReason"], "response_bytes", "{answer}");
    assert_ne!(answer["partial"], true, "{answer}");
}

/// Fifty detected apps with names and paths so long that no answer holds them all.
async fn many_apps() -> Checkout {
    let files: Vec<_> = (0..50)
        .flat_map(|app| {
            let name = format!("{app:02}{}", "n".repeat(190));
            let root = format!("apps/{name}/{name}");
            let manifest = format!("{{\"name\":\"{name}\"}}\n");
            [
                (format!("{root}/package.json"), manifest),
                (format!("{root}/a.js"), "export const a = 1;\n".to_owned()),
            ]
        })
        .collect();
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    Checkout::with_files(&files).await
}

/// A page's rows with each section-local document reference replaced by its document, and
/// the page's compact defaults written back (#1672), so rows from different pages compare.
fn page_rows(answer: &Value, aspect: &str) -> Vec<Value> {
    let section = section(answer, aspect);
    let documents = &section["meta"]["native"]["documents"];
    let mut rows = crate::explore_catalog::expanded_rows(section);
    for row in &mut rows {
        if let Some(doc) = row["row"]["value"]["doc"].as_u64() {
            let mut document = documents[doc as usize].clone();
            document.as_object_mut().unwrap().remove("ref");
            row["row"]["value"]["doc"] = document;
        }
    }
    rows
}

/// The first page holds every requested section's first page, each with its own cursor;
/// continuing one aspect with its offset returns exactly the rows the larger page holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_paging_sections_continue_independently() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let first = session.explore(json!({"schemaVersion":1,"target":"src","limit":2}));
    success(&first);
    for aspect in ["declaration", "references", "rules"] {
        let whole = session
            .explore(json!({"schemaVersion":1,"target":"src","aspects":[aspect],"limit":50}));
        let expected = page_rows(&whole, aspect);
        let total = section(&whole, aspect)["page"]["total"].clone();
        assert_eq!(section(&whole, aspect)["page"]["nextOffset"], Value::Null);
        let mut rows = page_rows(&first, aspect);
        let mut page = section(&first, aspect)["page"].clone();
        assert_eq!(page["total"], total, "{aspect}");
        while let Some(offset) = page["nextOffset"].as_u64() {
            let next = session.explore(json!({"schemaVersion":1,"target":"src",
                "aspects":[aspect],"offset":offset,"limit":2}));
            success(&next);
            assert_eq!(next["data"]["sections"].as_array().unwrap().len(), 1);
            rows.extend(page_rows(&next, aspect));
            page = section(&next, aspect)["page"].clone();
            assert_eq!(page["offset"], offset);
            assert_eq!(page["total"], total, "{aspect}");
        }
        assert_eq!(rows, expected, "{aspect}");
    }
    // `declaration` has more rows than the limit, so the first page continues it.
    assert_eq!(section(&first, "declaration")["page"]["nextOffset"], 2);
}

/// #2183: a page of a folder's declarations reads only the files on it. A file whose stored source
/// is damaged fails the page it is on, as before, and no page is ever a part of an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_declaration_pages_fail_only_on_a_damaged_file_of_their_own() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &[
            ("src/a.js", "function a() {}\n"),
            ("src/b.js", "function b() {}\n"),
            ("src/z.js", "function z() {}\n"),
        ],
    );
    let index = topology.index_db(&identity);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    // Each file is a membership row and its declaration.
    let mut page = |offset: u64, detail: &str| {
        session.explore(json!({"schemaVersion":1,"target":"src","kind":"directory",
            "aspects":["declaration"],"offset":offset,"limit":2,"detail":detail}))
    };
    let whole = page(0, "full");
    success(&whole);
    assert_eq!(section(&whole, "declaration")["page"]["total"], 6);
    let db = rusqlite::Connection::open(&index).unwrap();
    db.busy_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    let damaged = db
        .execute(
            "UPDATE document_versions SET source_bytes=zeroblob(byte_length) WHERE path='src/z.js'",
            [],
        )
        .unwrap();
    assert_eq!(damaged, 1);
    drop(db);
    for detail in ["full", "compact"] {
        let first = page(0, detail);
        success(&first);
        let shown = section(&first, "declaration");
        assert_eq!(shown["page"]["total"], 6, "{first}");
        assert_eq!(shown["page"]["nextOffset"], 2, "{first}");
        if detail == "full" {
            assert_eq!(first["data"], whole["data"]);
        }
    }
    let failed = page(4, "full");
    assert_eq!(failed["error"]["code"], "store_unavailable", "{failed}");
    assert!(failed.get("data").is_none(), "{failed}");
}

/// `offset` needs exactly one explicit aspect; an offset at the total is an empty last page
/// and one past it fails `range_too_large`.
/// #2183: a page of a folder's declarations reads only the files on it. A file whose stored source
/// is damaged fails the page it is on, as before, and no page is ever a part of an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_declaration_pages_fail_only_on_a_damaged_file_of_their_own() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &[
            ("src/a.js", "function a() {}\n"),
            ("src/b.js", "function b() {}\n"),
            ("src/z.js", "function z() {}\n"),
        ],
    );
    let index = topology.index_db(&identity);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    // Each file is a membership row and its declaration.
    let mut page = |offset: u64, detail: &str| {
        session.explore(json!({"schemaVersion":1,"target":"src","kind":"directory",
            "aspects":["declaration"],"offset":offset,"limit":2,"detail":detail}))
    };
    let whole = page(0, "full");
    success(&whole);
    assert_eq!(section(&whole, "declaration")["page"]["total"], 6);
    let db = rusqlite::Connection::open(&index).unwrap();
    db.busy_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    let damaged = db
        .execute(
            "UPDATE document_versions SET source_bytes=zeroblob(byte_length) WHERE path='src/z.js'",
            [],
        )
        .unwrap();
    assert_eq!(damaged, 1);
    drop(db);
    for detail in ["full", "compact"] {
        let first = page(0, detail);
        success(&first);
        let shown = section(&first, "declaration");
        assert_eq!(shown["page"]["total"], 6, "{first}");
        assert_eq!(shown["page"]["nextOffset"], 2, "{first}");
        if detail == "full" {
            assert_eq!(first["data"], whole["data"]);
        }
    }
    let failed = page(4, "full");
    assert_eq!(failed["error"]["code"], "store_unavailable", "{failed}");
    assert!(failed.get("data").is_none(), "{failed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_paging_offset_rules() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    for arguments in [
        json!({"schemaVersion":1,"target":"target","offset":0}),
        json!({"schemaVersion":1,"target":"target","aspects":["callers","declaration"],"offset":0}),
    ] {
        let answer = session.explore(arguments.clone());
        assert_eq!(answer["error"]["code"], "invalid_request", "{arguments}");
    }
    let end = session
        .explore(json!({"schemaVersion":1,"target":"target","aspects":["callers"],"offset":5}));
    success(&end);
    assert_eq!(
        crate::list_status::section_cursor(section(&end, "callers")),
        json!({"offset":5,"nextOffset":null,"total":5})
    );
    assert_eq!(page_rows(&end, "callers"), Vec::<Value>::new());
    let past = session
        .explore(json!({"schemaVersion":1,"target":"target","aspects":["callers"],"offset":6}));
    assert_eq!(past["error"]["code"], "range_too_large", "{past}");
}

/// The same input on the same index gives the same bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_paging_answers_are_deterministic() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    for target in ["target", "src/lib.rs", "src", "srv", "GET /health", "web"] {
        let request = json!({"schemaVersion":1,"target":target,
            "aspects":["declaration","callers","callees","references","rules","endpoints","source"]});
        let request = if target == "web" {
            json!({"schemaVersion":1,"target":target})
        } else {
            request
        };
        let mut first = session.explore(request.clone());
        let mut second = session.explore(request);
        first["requestId"] = Value::Null;
        second["requestId"] = Value::Null;
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap(),
            "{target}"
        );
    }
}

/// A section that does not fit the response is cut at a row boundary. The cut is listed in
/// `omitted` as `over_budget` at the section's `nextOffset`, and the total still counts
/// every row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_paging_over_budget_cut_is_disclosed_and_resumable() {
    let mut files = crate::explore_catalog::files();
    let many: String = (0..50)
        .map(|i| {
            format!(
                "pub fn caller_{}_{i:03}() {{ crate::target(); }}\n",
                "x".repeat(1_450)
            )
        })
        .collect();
    files.push(("src/many.rs", &many));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let mut arguments = json!({"schemaVersion":1,"target":"src/lib.rs::target",
        "aspects":["declaration","callers"],"limit":50});
    let compact = assert_over_budget_is_resumable(&mut session, arguments.clone());
    arguments["detail"] = json!("full");
    let full = assert_over_budget_is_resumable(&mut session, arguments);
    assert!(compact >= full, "compact {compact}, full {full}");
}

fn bounded_explore(session: &mut Session, arguments: Value) -> Value {
    let reply = session.request(
        "tools/call",
        json!({"name":"trellis_explore","arguments":arguments}),
    );
    assert!(serde_json::to_vec(&reply).unwrap().len() < trellis::mcp::wire::RESPONSE_BYTES);
    let summary = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(summary.len() <= 512);
    reply["result"]["structuredContent"].clone()
}

fn assert_over_budget_is_resumable(session: &mut Session, mut arguments: Value) -> u64 {
    let answer = bounded_explore(session, arguments.clone());
    success(&answer);
    let callers = section(&answer, "callers");
    let total = callers["page"]["total"].as_u64().unwrap();
    assert_eq!(total, 55);
    let next = callers["page"]["nextOffset"].as_u64().expect("a cut page");
    assert_eq!(callers["rows"].as_array().unwrap().len() as u64, next);
    let cut: Vec<_> = answer["data"]["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|omission| omission["reason"] == "over_budget")
        .cloned()
        .collect();
    assert_eq!(
        cut,
        [json!({"aspect":"callers","reason":"over_budget","offset":next,"count":total - next})]
    );
    assert_eq!(
        callers["meta"]["labels"]["truncationReason"],
        "response_bytes"
    );
    assert_eq!(answer["truncated"], true);
    // A compact call list doesn't set the flag for a cut (#1972).
    let full = arguments["detail"] == "full";
    assert_eq!(answer["partial"] == true, full, "{answer}");
    // The declaration section is whole.
    assert_eq!(
        section(&answer, "declaration")["page"]["nextOffset"],
        Value::Null
    );
    let mut seen = callers["rows"].as_array().unwrap().len() as u64;
    let mut offset = Some(next);
    arguments["aspects"] = json!(["callers"]);
    arguments["expectedBasis"] = answer["basis"].clone();
    while let Some(at) = offset {
        arguments["offset"] = json!(at);
        let page = bounded_explore(session, arguments.clone());
        success(&page);
        let callers = section(&page, "callers");
        seen += callers["rows"].as_array().unwrap().len() as u64;
        offset = callers["page"]["nextOffset"].as_u64();
    }
    assert_eq!(seen, total);
    next
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_paging_source_byte_bound_applies_to_both_detail_modes() {
    let line = format!("// {}\n", "x".repeat(1000));
    let source = line.repeat(40);
    let checkout = Checkout::with_files(&[("a.rs", &source)]).await;
    let mut session = checkout.session();
    let mut args = json!({"schemaVersion":1,"target":"a.rs","kind":"file","aspects":["source"],
        "limit":50});
    for detail in [None, Some("full")] {
        if let Some(detail) = detail {
            args["detail"] = json!(detail);
        }
        let page = bounded_explore(&mut session, args.clone());
        success(&page);
        let source = section(&page, "source");
        let rows = source["rows"].as_array().unwrap();
        let text_bytes: usize = rows
            .iter()
            .map(|row| row["row"]["text"].as_str().unwrap().len())
            .sum();
        assert_eq!(rows.len(), 16);
        assert!(text_bytes <= 16_384 && text_bytes + line.len() > 16_384);
        assert_eq!(
            source["page"],
            json!({"offset":0,"nextOffset":16,"total":40})
        );
        assert_eq!(page["partial"], true);
        assert_eq!(page["truncationReason"], "limit");
    }
}

/// A shared layer serving many apps allows one row per app pair. The rows are compact,
/// page by bytes like the rest of the rules section, and concatenate to the whole relation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_paging_shared_layer_policy_rows_page_compactly() {
    const APPS: usize = 24;
    let mut rules = String::from("version=1\n[layer_policy]\nshared_outbound='allow'\n");
    let mut files: Vec<(String, String)> = Vec::new();
    for app in 0..APPS {
        rules.push_str(&format!("[apps.a{app:02}]\nroots=['a{app:02}']\n"));
        files.push((
            format!("a{app:02}/lib.js"),
            format!("export function f{app}() {{}}\n"),
        ));
    }
    let names: Vec<_> = (0..APPS).map(|app| format!("'a{app:02}'")).collect();
    rules.push_str(&format!(
        "[layers.shared]\nshared=true\napps=[{}]\npaths=['shared/**']\n",
        names.join(",")
    ));
    files.push((
        "shared/util.js".into(),
        "export function util() {}\n".into(),
    ));
    files.push((".trellis/rules.toml".into(), rules));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let target = json!({"schemaVersion":1,"target":"shared","kind":"layer","aspects":["rules"]});
    let first = bounded_explore(&mut session, target.clone());
    success(&first);
    let rules = section(&first, "rules");
    let total = rules["page"]["total"].as_u64().unwrap();
    assert!(serde_json::to_vec(rules).unwrap().len() <= 24_576);
    let mut rows = crate::explore_catalog::typed_rows(rules);
    let mut next = rules["page"]["nextOffset"].as_u64();
    assert!(next.is_some(), "{APPS}² policy rows fit one page");
    assert_eq!(first["truncated"], false);
    let mut full_target = target.clone();
    full_target["detail"] = json!("full");
    let full = bounded_explore(&mut session, full_target);
    success(&full);
    let full_rules = section(&full, "rules");
    assert!(serde_json::to_vec(full_rules).unwrap().len() <= 24_576);
    assert_eq!(full_rules["page"]["total"], total);
    assert!(full_rules["page"]["nextOffset"].is_number(), "{full_rules}");
    assert_eq!(full["truncated"], false);
    while let Some(offset) = next {
        let mut arguments = target.clone();
        arguments["offset"] = json!(offset);
        let page = bounded_explore(&mut session, arguments);
        success(&page);
        let rules = section(&page, "rules");
        assert_eq!(rules["page"]["total"], total);
        rows.extend(crate::explore_catalog::typed_rows(rules));
        next = rules["page"]["nextOffset"].as_u64();
    }
    assert_eq!(rows.len() as u64, total);
    let dependencies: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "configured_dependency")
        .map(|row| &row["row"])
        .collect();
    assert_eq!(dependencies.len(), APPS * APPS);
    let pairs: std::collections::BTreeSet<_> = dependencies
        .iter()
        .map(|row| {
            (
                row["sourceApp"].as_u64().unwrap(),
                row["destinationApp"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(pairs.len(), APPS * APPS);
    for row in dependencies {
        assert_eq!(row["source"], "shared");
        assert_eq!(row["destination"], "shared");
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_call_page_continues_after_native_rows() {
    use crate::explore_catalog::{Checkout, completeness, section, success, typed_rows};
    use crate::graph_query_store::ReferenceCheckout;
    use serde_json::json;

    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::publish(true);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let mut arguments = json!({"schemaVersion":1,"kind":"symbol","target":"src/lib.rs::caller",
            "aspects":["callees"],"limit":1,"detail":detail});
        let first_answer = session.explore(arguments.clone());
        success(&first_answer);
        let first = section(&first_answer, "callees");
        assert_eq!(typed_rows(first)[0]["type"], "outgoing_call");
        // #1790: the native call carries the native status, scoped to native calls.
        assert_eq!(first["rows"][0]["row"]["list"]["scope"], "nativeCalls");
        assert_eq!(
            crate::list_status::section_cursor(first),
            json!({"offset":0,"nextOffset":1,"total":2})
        );
        // #1783: a page with a next offset is never the whole section, and the labels say so
        // too. A compact answer's are the envelope's (#1852).
        assert_eq!(first_answer["truncated"], true);
        assert_eq!(first_answer["truncationReason"], "limit");
        if detail == "full" {
            assert_eq!(completeness(first)["truncated"], true, "{first}");
            assert_eq!(first["meta"]["labels"]["truncated"], true);
            assert_eq!(first["meta"]["labels"]["truncationReason"], "limit");
            assert_eq!(first["meta"]["referenceProvenance"], json!([]));
        }
        arguments["offset"] = first["page"]["nextOffset"].clone();
        let next_answer = session.explore(arguments.clone());
        success(&next_answer);
        let mut pinned = arguments.clone();
        pinned["expectedBasis"] = next_answer["basis"].clone();
        let pinned = session.explore(pinned);
        success(&pinned);
        let pinned = completeness(section(&pinned, "callees"));
        let next = section(&next_answer, "callees");
        assert_eq!(typed_rows(next)[0]["type"], "references");
        let unpinned = completeness(next);
        assert_eq!(unpinned["status"], "gaps");
        assert_eq!(
            unpinned["reasons"],
            json!(["unmeasuredSource", "basisNotPinned"]),
            "{next_answer}"
        );
        assert_eq!(next_answer["truncated"], false);
        // Pinned or not, it counts the whole relation (#1972).
        assert_eq!(pinned["boundSites"], 1, "{pinned}");
        if detail == "full" {
            assert_eq!(unpinned["truncated"], false);
            let note = unpinned["note"].as_str().unwrap();
            assert!(note.contains("pass expectedBasis"), "{note}");
            assert_ne!(pinned["note"], unpinned["note"]);
        }
        // #1790: a page that starts in the producer segment has no native call to mark, and a
        // producer reference never carries the native status.
        assert!(next["rows"][0]["row"].get("list").is_none(), "{next}");
        assert_eq!(
            crate::list_status::section_cursor(next),
            json!({"offset":1,"nextOffset":null,"total":2})
        );
        assert_eq!(
            unpinned["boundSites"], 1,
            "#1972: every page counts the whole relation"
        );
        // A compact row has no proof (#1852).
        assert_eq!(
            next["rows"][0]["row"].get("provenanceId"),
            next["meta"]["referenceProvenance"][0].get("id")
        );
        arguments["offset"] = json!(2);
        let end = session.explore(arguments.clone());
        success(&end);
        let end = section(&end, "callees");
        assert_eq!(end["rows"], json!([]));
        assert_eq!(
            crate::list_status::section_cursor(end),
            json!({"offset":2,"nextOffset":null,"total":2})
        );
        if detail == "full" {
            assert_eq!(end["meta"]["referenceProvenance"], json!([]));
        }

        arguments["offset"] = json!(3);
        assert_eq!(
            session.explore(arguments)["error"]["code"],
            "range_too_large"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_reference_byte_cut_resumes_the_first_unreturned_row() {
    use crate::graph_query_store::ReferenceCheckout;
    use std::collections::BTreeSet;

    const REFERENCES: u16 = 90;
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::publish_repeated(true, REFERENCES);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let mut compact = Vec::new();
    for detail in ["compact", "full"] {
        let mut offset = 0;
        let mut emitted = Vec::new();
        loop {
            let answer = bounded_explore(
                &mut session,
                json!({"schemaVersion":1,
                "kind":"symbol","target":"src/lib.rs::caller","aspects":["callees"],
                "limit":50,"detail":detail,"offset":offset}),
            );
            success(&answer);
            let page = section(&answer, "callees");
            assert_eq!(page["page"]["total"], REFERENCES + 1);
            assert_eq!(page["page"]["offset"], offset);
            let rows = crate::explore_catalog::typed_rows(page);
            let proof_ids = page["meta"]["referenceProvenance"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|proof| proof["id"].as_str().unwrap())
                .collect::<BTreeSet<_>>();
            let mut used = BTreeSet::new();
            for row in &rows {
                if row["type"] == "references" {
                    used.extend(row["row"]["provenanceId"].as_str());
                    emitted.push(row["row"].clone());
                } else {
                    assert_eq!(offset, 0, "native row appeared after a reference");
                    assert_eq!(row["type"], "outgoing_call");
                }
            }
            assert_eq!(used, proof_ids);
            if detail == "full" {
                assert_eq!(
                    page["meta"]["labels"]["truncated"],
                    page["page"]["nextOffset"].is_number(),
                    "{page}"
                );
            }
            let Some(next) = page["page"]["nextOffset"].as_u64() else {
                break;
            };
            assert_eq!(next, offset + rows.len() as u64);
            assert!(next > offset);
            // Fifty compact rows fit one page (#1852).
            if offset == 0 && detail == "full" {
                assert!(
                    next < 50,
                    "the first page must cut on bytes, not just limit"
                );
            }
            offset = next;
        }
        assert_eq!(emitted.len(), usize::from(REFERENCES));
        // Every reference is listed once, and a compact row leaves out only its proof (#1852).
        let distinct: BTreeSet<_> = emitted.iter().map(Value::to_string).collect();
        assert_eq!(distinct.len(), usize::from(REFERENCES));
        if detail == "compact" {
            compact = emitted;
        } else {
            for (row, full) in compact.iter().zip(&emitted) {
                for (field, value) in row.as_object().unwrap() {
                    assert_eq!(value, &full[field], "{field}: {row}");
                }
            }
        }
    }
}
