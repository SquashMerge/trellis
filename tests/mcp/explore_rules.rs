#![cfg(feature = "test-support")]
//! #1705: Explore answers rule and rule-instance targets itself, with the rows of the whole
//! rules check and explain, and names no tool its session does not list.
use crate::explore_catalog::{Checkout, Session, rows, section, success};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The catalog fixture with an authored rule whose name is also a layer's (`server`), one
/// that is also an app's (`srv`), and one of its own (`no-calls`).
fn rules_files(rules: &str) -> Vec<(&'static str, &str)> {
    let mut files: Vec<(&str, &str)> = crate::explore_catalog::files();
    files.last_mut().unwrap().1 = rules;
    files
}

fn rules_text() -> String {
    format!(
        "{}\n[roles.any]\nselect={{language=['rust']}}\n\
         [[rules]]\nid='no-calls'\nfor_each='any'\nforbid=[{{calls='any'}}]\n\
         [[rules]]\nid='server'\nfor_each='any'\nforbid=[{{calls='any'}}]\n\
         [[rules]]\nid='srv'\nfor_each='any'\nforbid=[{{calls='any'}}]\n",
        crate::explore_catalog::RULES
    )
}

const TAGS: [(&str, &str); 4] = [
    ("rule_instance", "instances"),
    ("rule_test_only", "testOnly"),
    ("rule_unassigned", "unassigned"),
    ("rule_external_package", "externalPackages"),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_rules_parity_and_atomicity() {
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    let basis = explore(
        &mut session,
        json!({"schemaVersion":1,"target":".","kind":"workspace"}),
    )["basis"]
        .clone();
    for paths in [json!([]), json!(["src/lib.rs"]), json!(["absent/**"])] {
        let mut direct_header = checkout.whole("check", json!({"paths":paths})).await;
        let mut expected = Vec::new();
        for (tag, field) in TAGS {
            let values = with_bases(
                direct_header[field].as_array().unwrap().clone(),
                &direct_header["semanticBases"],
            );
            expected.extend(values.into_iter().map(|row| json!({"type":tag,"row":row})));
        }
        for field in [
            "instances",
            "testOnly",
            "unassigned",
            "externalPackages",
            "semanticBases",
            "rulesFile",
            "page",
        ] {
            direct_header.as_object_mut().unwrap().remove(field);
        }
        let mut actual = Vec::new();
        let mut offset = json!(0);
        while !offset.is_null() {
            let page = explore(
                &mut session,
                json!({"schemaVersion":1,"target":".","kind":"workspace",
                "aspects":["rules"],"paths":paths,"detail":"full","limit":1,
                "offset":offset,"expectedBasis":basis}),
            );
            success(&page);
            assert_eq!(page["basis"], basis);
            assert_eq!(page["partial"], true);
            let checked = section(&page, "rules");
            assert_eq!(checked["meta"]["rules"]["check"], direct_header);
            for tagged in checked["rows"].as_array().unwrap() {
                let tag = tagged["type"].as_str().unwrap();
                assert!(TAGS.iter().any(|(expected, _)| *expected == tag));
                let mut row = with_bases(
                    vec![tagged["row"].clone()],
                    &checked["meta"]["rules"]["semanticBases"],
                )
                .pop()
                .unwrap();
                take_hint(&mut row, Some(&basis));
                actual.push(json!({"type":tag,"row":row}));
            }
            offset = checked["page"]["nextOffset"].clone();
        }
        assert_eq!(actual, expected, "{paths}");
    }
    let conflict = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["declaration","rules","endpoints"],"expectedBasis":{
            "indexGeneration":"00000000-0000-4000-8000-000000000001","indexRevision":1}}));
    assert_eq!(conflict["error"]["code"], "revision_conflict");
    assert!(conflict.get("data").is_none());
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let clock = runtime.clone();
    let mut deadline = checkout.hooked(trellis::mcp::TransportHooksForTests {
        explore: Some(std::sync::Arc::new(move |stage| {
            if stage == trellis::mcp::explore::Stage::Materialized {
                clock.advance_mcp_clock_for_tests(std::time::Duration::from_secs(60));
            }
        })),
        ..Default::default()
    });
    let failed = deadline.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["declaration","rules","endpoints"]}));
    assert_eq!(failed["error"]["code"], "deadline_exceeded", "{failed}");
    assert!(failed.get("data").is_none());
    for (text, code) in [
        (None, "rules_not_found"),
        (Some("version=["), "invalid_rules"),
    ] {
        let mut files = crate::explore_catalog::files();
        files.retain(|(path, _)| *path != ".trellis/rules.toml");
        if let Some(text) = text {
            files.push((".trellis/rules.toml", text));
        }
        let checkout = Checkout::with_files(&files).await;
        let failed = checkout.session().explore(json!({"schemaVersion":1,
            "target":".","kind":"workspace","aspects":["declaration","rules","endpoints"]}));
        assert_eq!(failed["error"]["code"], code, "{failed}");
        assert!(failed.get("data").is_none());
        if code == "invalid_rules" {
            assert!(failed["error"]["diagnostic"].is_object());
        }
    }
}

/// Explore builds no core of its own when the published whole core is over budget
/// (outside N1–N7).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_bounded_core() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &crate::explore_catalog::files(),
    );
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    {
        let _bound = trellis::references::set_reference_work_limit_for_tests(0);
        scheduler.capture_architecture_work_limit_for_tests();
    }
    scheduler.architecture_hint();
    let idle = scheduler.clone();
    tokio::task::spawn_blocking(move || idle.await_architecture_idle_for_tests())
        .await
        .unwrap();
    let builds = scheduler.architecture_builds_for_tests();
    let basis = checkout
        .session()
        .explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "aspects":["declaration"]}))["basis"]
        .clone();
    let failed = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["rules"],"paths":["web/app.js"],
        "expectedBasis":basis,"limit":50}));
    assert_eq!(failed["error"]["code"], "bounded_work", "{failed}");
    assert_eq!(failed["error"]["currentBasis"], basis);
    assert!(failed.get("data").is_none());
    // #1783: an app target's check, and `structure`, fail the same way.
    let mut session = checkout.session();
    for (target, kind, aspect, paths) in [
        ("web/package.json", "app", "rules", json!(["web/app.js"])),
        ("web", "directory", "structure", Value::Null),
        (".", "workspace", "structure", json!(["web/**"])),
        ("web/package.json", "app", "structure", json!(["web/**"])),
    ] {
        let mut asked = json!({"schemaVersion":1,"target":target,"kind":kind,
            "aspects":[aspect],"expectedBasis":basis});
        if !paths.is_null() {
            asked["paths"] = paths;
        }
        let failed = session.explore(asked);
        assert_eq!(
            failed["error"]["code"], "bounded_work",
            "{target} {aspect}: {failed}"
        );
        assert_eq!(failed["error"]["currentBasis"], basis);
        assert!(failed.get("data").is_none());
    }
    assert_eq!(
        scheduler.architecture_builds_for_tests(),
        builds,
        "Explore should not request another owner core"
    );
}

/// Each evidence `basisRef` replaced by the basis it names, since a page numbers its own
/// bases.
fn with_bases(mut rows: Vec<Value>, bases: &Value) -> Vec<Value> {
    fn walk(value: &mut Value, bases: &Value) {
        match value {
            Value::Object(fields) => {
                if let Some(reference) = fields.remove("basisRef") {
                    let basis = reference.as_u64().map_or(Value::Null, |index| {
                        let mut basis = bases[index as usize].clone();
                        basis.as_object_mut().unwrap().remove("ref");
                        basis
                    });
                    fields.insert("basis".into(), basis);
                }
                for field in fields.values_mut() {
                    walk(field, bases);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, bases)),
            _ => {}
        }
    }
    for row in &mut rows {
        walk(row, bases);
    }
    rows
}

/// Take a sampled row's hint, after checking that it is the Explore call that explains the row.
fn take_hint(row: &mut Value, basis: Option<&Value>) {
    let Some(call) = row.as_object_mut().unwrap().remove("nextCall") else {
        assert!(row["omittedEvidence"].as_u64().unwrap_or(0) == 0, "{row}");
        return;
    };
    assert_eq!(call["tool"], "trellis_explore");
    let mut instance = json!({"target":row["target"]});
    if !row["destination"].is_null() {
        instance["destination"] = row["destination"].clone();
    }
    // The limit that lists every reference, up to the most a call can have.
    let references =
        row["evidence"].as_array().unwrap().len() as u64 + row["omittedEvidence"].as_u64().unwrap();
    let mut expected = json!({"schemaVersion":1,"target":row["rule"],"kind":"rule",
        "instance":instance,"limit":references.min(50)});
    if let Some(basis) = basis {
        expected["expectedBasis"] = basis.clone();
    }
    assert_eq!(call["arguments"], expected, "{row}");
}

/// Every `tool` field an answer carries is Explore's, and its texts name no removed tool.
pub(crate) fn names_only_explore(answer: &Value) {
    fn walk(value: &Value, answer: &Value) {
        match value {
            Value::Object(fields) => {
                if let Some(tool) = fields.get("tool") {
                    assert_eq!(tool, "trellis_explore", "{answer}");
                }
                fields.values().for_each(|field| walk(field, answer));
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, answer)),
            Value::String(text) => {
                for (at, _) in text.match_indices("trellis_") {
                    let name: String = text[at..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    // The message for a removed tool's name offers search as well.
                    assert!(
                        ["trellis_explore", "trellis_search"].contains(&name.as_str()),
                        "{text}: {answer}"
                    );
                }
            }
            _ => {}
        }
    }
    walk(answer, answer);
}

fn explore(session: &mut Session, arguments: Value) -> Value {
    let answer = session.explore(arguments);
    names_only_explore(&answer);
    answer
}

/// A rule target's rows are the whole check's rows of that rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_rule_target_equals_check_rows() {
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    // The whole check, each row with its bases.
    let whole = checkout.whole("check", json!({})).await;
    let mut check: Vec<(&str, Value)> = Vec::new();
    for (_, field) in TAGS {
        let rows = whole[field].as_array().unwrap().clone();
        for row in with_bases(rows, &whole["semanticBases"]) {
            check.push((field, row));
        }
    }
    for (target, kind) in [
        ("$layers", None),
        ("no-calls", None),
        ("server", Some("rule")),
    ] {
        let mut arguments = json!({"schemaVersion":1,"target":target,"detail":"full","limit":50});
        if let Some(kind) = kind {
            arguments["kind"] = json!(kind);
        }
        let answer = explore(&mut session, arguments);
        success(&answer);
        let resolved = &answer["data"]["resolved"];
        assert_eq!(resolved["kind"], "rule", "{answer}");
        assert_eq!(resolved["lookupKey"], target);
        assert_eq!(resolved["path"], ".trellis/rules.toml");
        assert_eq!(resolved["identity"]["rule"], target);
        assert_eq!(answer["data"]["sections"].as_array().unwrap().len(), 1);
        // Every page of the rule's section, each row with its page's bases.
        let mut pages = Vec::new();
        let mut page = answer;
        loop {
            let rules = section(&page, "rules").clone();
            let next = rules["page"]["nextOffset"].clone();
            pages.push(rules);
            if next.is_null() {
                break;
            }
            let mut arguments = json!({"schemaVersion":1,"target":target,"detail":"full",
                "limit":50,"aspects":["rules"],"offset":next});
            if let Some(kind) = kind {
                arguments["kind"] = json!(kind);
            }
            page = explore(&mut session, arguments);
            success(&page);
        }
        let explored = |tag: &str| -> Vec<Value> {
            pages
                .iter()
                .flat_map(|rules| {
                    with_bases(rows(rules, tag), &rules["meta"]["rules"]["semanticBases"])
                })
                .collect()
        };
        for (tag, field) in TAGS {
            // Support rows stay whole; instances are the rule's.
            let expected: Vec<Value> = check
                .iter()
                .filter(|(from, row)| {
                    *from == field
                        && (matches!(tag, "rule_unassigned" | "rule_external_package")
                            || row["rule"] == target)
                })
                .map(|(_, row)| row.clone())
                .collect();
            let mut got = explored(tag);
            got.iter_mut().for_each(|row| take_hint(row, None));
            assert_eq!(got, expected, "{target} {field}");
        }
        assert!(!explored("rule_instance").is_empty(), "{target}");
    }
}

/// A rule instance's rows are the explain read's for the same arguments (what
/// `trellis rules explain` prints): evidence, unknowns, exceptions and `omittedEvidence`, byte
/// for byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_instance_equals_explain() {
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    for rule in ["$layers", "no-calls"] {
        let answer = explore(
            &mut session,
            json!({"schemaVersion":1,"target":rule,"detail":"full","limit":50}),
        );
        let instances = rows(section(&answer, "rules"), "rule_instance");
        let row = &instances[0];
        let mut instance = json!({"target":row["target"]});
        if !row["destination"].is_null() {
            instance["destination"] = row["destination"].clone();
        }
        // A row's own hint is the call, when it has one.
        if let Some(call) = row.get("nextCall") {
            assert_eq!(call["tool"], "trellis_explore");
            assert_eq!(call["arguments"]["instance"], instance);
            assert_eq!(call["arguments"]["target"], rule);
            assert_eq!(call["arguments"]["kind"], "rule");
        }
        for limit in [None, Some(1), Some(50)] {
            let mut arguments = json!({"schemaVersion":1,"target":rule,"kind":"rule",
                "instance":instance,"detail":"full"});
            let mut explain = json!({"rule":rule,"target":instance["target"]});
            if let Some(destination) = instance.get("destination") {
                explain["destination"] = destination.clone();
            }
            if let Some(limit) = limit {
                arguments["limit"] = json!(limit);
                explain["limit"] = json!(limit);
            }
            let answer = explore(&mut session, arguments);
            success(&answer);
            assert_eq!(answer["data"]["resolved"]["identity"]["instance"], instance);
            let rules = section(&answer, "rules");
            let explained = checkout.whole("explain", explain).await;
            assert_eq!(rules["page"]["nextOffset"], Value::Null);
            for (tag, field) in TAGS {
                let got = with_bases(rows(rules, tag), &rules["meta"]["rules"]["semanticBases"]);
                let expected = with_bases(
                    explained[field].as_array().unwrap().clone(),
                    &explained["semanticBases"],
                );
                assert_eq!(
                    serde_json::to_string(&got).unwrap(),
                    serde_json::to_string(&expected).unwrap(),
                    "{rule} {limit:?} {field}"
                );
            }
            let explained_rows = rows(rules, "rule_instance");
            assert!(!explained_rows.is_empty());
            assert!(
                explained_rows
                    .iter()
                    .all(|row| row.get("nextCall").is_none())
            );
        }
        // The compact default answers the same call too.
        let answer = explore(
            &mut session,
            json!({"schemaVersion":1,"target":rule,"instance":instance}),
        );
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], "rule");
    }
    // An instance that no row has is `not_found`, as explain answers it.
    let answer = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"no-calls","instance":{"target":{
            "sourceSetId":"none","language":"rust","path":"src/none.rs",
            "sid":"sid:v1:00000000000000000000000000000000"}}}),
    );
    assert_eq!(answer["error"]["code"], "not_found", "{answer}");
}

/// #985: a check row samples one reference. Its hint's `limit` has Explore list them all, past
/// the five that an explained instance has without a `limit`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_instance_limit_lists_more_than_the_default_sample() {
    let checkout = Checkout::with_files(&[
        ("app_main.js", "export const y = 1;\n"),
        ("lib_000.js", &"import './app_main.js';\n".repeat(8)),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.app]\norder = 1\npaths = [\"app_main.js\"]\n\
             [layers.lib]\norder = 2\npaths = [\"lib_*.js\"]\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    let pair = |answer: &Value| {
        success(answer);
        rows(section(answer, "rules"), "rule_instance")
            .into_iter()
            .find(|row| row["destination"]["path"] == "app_main.js")
            .unwrap_or_else(|| panic!("no lib to app instance: {answer}"))
    };
    let lines = |row: &Value| -> BTreeSet<u64> {
        let evidence = row["evidence"].as_array().unwrap();
        let lines: BTreeSet<_> = evidence
            .iter()
            .map(|site| site["lines"]["start"].as_u64().unwrap())
            .collect();
        // Each entry is a different reference.
        assert_eq!(lines.len(), evidence.len(), "{row}");
        lines
    };
    let listed = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"$layers","detail":"full","limit":50}),
    );
    let sampled = pair(&listed);
    assert_eq!(sampled["referenceCount"], 8, "{sampled}");
    assert_eq!(lines(&sampled).len(), 1, "{sampled}");
    assert_eq!(sampled["omittedEvidence"], 7, "{sampled}");

    let hint = sampled["nextCall"]["arguments"].clone();
    assert_eq!(hint["limit"], 8, "{sampled}");
    let answer = explore(&mut session, hint.clone());
    assert_eq!(pair(&answer)["evidence"].as_array().unwrap().len(), 8);
    for (limit, kept) in [(Some(8), 8), (Some(50), 8), (Some(6), 6), (None, 5)] {
        let mut arguments = hint.clone();
        arguments["detail"] = json!("full");
        match limit {
            Some(limit) => arguments["limit"] = json!(limit),
            None => drop(arguments.as_object_mut().unwrap().remove("limit")),
        }
        let row = pair(&explore(&mut session, arguments));
        assert_eq!(row["referenceCount"], 8, "{limit:?}: {row}");
        assert_eq!(lines(&row).len(), kept, "{limit:?}: {row}");
        assert_eq!(row["omittedEvidence"], 8 - kept, "{limit:?}: {row}");
        assert_eq!(row["evidence"][0], sampled["evidence"][0], "{limit:?}");
    }
}

/// #1903: `groupBy:"declaration"` in a rule `instance` sums that instance's references by the
/// declaration that owns them. The section pages the groups.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_instance_sums_references_by_declaration() {
    const ONCE: usize = 22;
    let mut source = String::from(
        "use crate::db::save;\npub fn often() { crate::db::save(); crate::db::save(); crate::db::save(); }\n",
    );
    for index in 0..ONCE {
        source.push_str(&format!(
            "pub fn once{index:02}() {{ crate::db::save(); }}\n"
        ));
    }
    source.push_str("#[cfg(test)]\nmod tests { fn check() { crate::db::save(); } }\n");
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod app;\nmod both;\nmod db;\n"),
        ("src/db.rs", "pub fn save() {}\n"),
        ("src/app.rs", &source),
        (
            "src/both.rs",
            "use crate::gone::thing;\npub fn both() { crate::db::save(); }\n",
        ),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.db]\norder = 1\npaths = [\"src/db.rs\"]\n\
             [layers.app]\norder = 2\npaths = [\"src/app.rs\", \"src/both.rs\"]\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    let listed = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"$layers","detail":"full","limit":50}),
    );
    let row = rows(section(&listed, "rules"), "rule_instance")
        .into_iter()
        .find(|row| {
            row["target"]["path"] == "src/app.rs" && row["destination"]["path"] == "src/db.rs"
        })
        .unwrap_or_else(|| panic!("no app to db instance: {listed}"));
    let instance = json!({"target":row["target"],"destination":row["destination"],
        "groupBy":"declaration"});
    let basis = listed["basis"].clone();
    // The largest first, then by position; what no declaration owns comes last.
    let mut names = vec![json!("often")];
    names.extend((0..ONCE).map(|index| json!(format!("once{index:02}"))));
    names.push(Value::Null);
    let total = names.len();

    // Every group of both rows, page by page; each page keeps both rows.
    let mut walk = |detail: &str, limit: Option<usize>| {
        let (mut production, mut tests) = (Vec::new(), Vec::new());
        let mut offset = 0;
        loop {
            let mut arguments = json!({"schemaVersion":1,"target":"$layers","kind":"rule",
                "instance":instance,"detail":detail,"aspects":["rules"],"offset":offset,
                "expectedBasis":basis});
            if let Some(limit) = limit {
                arguments["limit"] = json!(limit);
            }
            let answer = explore(&mut session, arguments);
            success(&answer);
            let rules = section(&answer, "rules");
            assert_eq!(rules["page"]["offset"], offset, "{answer}");
            assert_eq!(rules["page"]["total"], total, "{answer}");
            let production_rows = rows(rules, "rule_instance");
            let test_rows = rows(rules, "rule_test_only");
            assert_eq!((production_rows.len(), test_rows.len()), (1, 1), "{answer}");
            let page = production_rows[0]["declarationGroups"]["groups"]
                .as_array()
                .unwrap()
                .clone();
            assert!(
                !page.is_empty() && page.len() <= limit.unwrap_or(20),
                "{answer}"
            );
            production.extend(page);
            // A compact row past its last group has no `groups`.
            let page = test_rows[0]["declarationGroups"]["groups"].as_array();
            tests.extend(page.into_iter().flatten().cloned());
            let summary = &production_rows[0]["declarationGroups"];
            assert_eq!(summary["totalGroups"], total);
            let shown: u64 = summary["groups"]
                .as_array()
                .unwrap()
                .iter()
                .map(|group| group["referenceCount"].as_u64().unwrap())
                .sum();
            // `often` has three references and each other group one.
            assert_eq!(summary["omittedReferences"], total as u64 + 2 - shown);
            match rules["page"]["nextOffset"].as_u64() {
                Some(next) => {
                    assert_eq!(next as usize, production.len(), "{answer}");
                    offset = next as usize;
                }
                None => return (production, tests),
            }
        }
    };
    let (full, full_tests) = walk("full", None);
    // Pages of 6 end exactly at the last group, and a page never has more than 20 of them.
    for limit in [5, 6, 50] {
        assert_eq!(
            walk("full", Some(limit)),
            (full.clone(), full_tests.clone()),
            "{limit}"
        );
    }
    let (compact, compact_tests) = walk("compact", None);
    assert_eq!(
        walk("compact", Some(6)),
        (compact.clone(), compact_tests.clone())
    );
    let mut summaries = |detail: &str, limit: usize, offset: usize| {
        let answer = explore(
            &mut session,
            json!({"schemaVersion":1,"target":"$layers","kind":"rule","instance":instance,
                "detail":detail,"aspects":["rules"],"limit":limit,"offset":offset,
                "expectedBasis":basis}),
        );
        success(&answer);
        let rules = section(&answer, "rules");
        ["rule_instance", "rule_test_only"].map(|tag| {
            let row = rows(rules, tag).remove(0);
            let evidence = row["evidence"].as_array().unwrap().len();
            let mut summary = row["declarationGroups"].clone();
            let groups = summary.as_object_mut().unwrap().remove("groups");
            let groups = groups.map(|groups| groups.as_array().unwrap().len());
            (evidence, groups, summary)
        })
    };
    let paged = |(offset, next, omitted): (usize, Option<usize>, usize),
                 (total, references, left): (usize, usize, usize)| {
        json!({"groupLimit":20,"offset":offset,"nextOffset":next,"totalGroups":total,
            "omittedGroups":omitted,"referenceCount":references,"omittedReferences":left})
    };
    // Each row counts its own groups; the test row's one group is on the first page.
    assert_eq!(
        summaries("full", 6, 0),
        [
            (6, Some(6), paged((0, Some(6), 18), (total, 26, 18))),
            (1, Some(1), paged((0, None, 0), (1, 1, 0))),
        ]
    );
    assert_eq!(
        summaries("full", 6, 18),
        [
            (6, Some(6), paged((18, None, 18), (total, 26, 20))),
            (1, Some(0), paged((18, None, 1), (1, 1, 1))),
        ]
    );
    // The page right after the last group has the rows, and no group.
    assert_eq!(
        summaries("full", 6, total),
        [
            (6, Some(0), paged((total, None, total), (total, 26, 26))),
            (1, Some(0), paged((total, None, 1), (1, 1, 1))),
        ]
    );
    // A compact row leaves out an empty list and a zero. A limit above 20 lists all 26
    // references, and still 20 groups a page.
    let slim = |total: usize, left: usize| match left {
        0 => json!({"totalGroups":total}),
        left => json!({"totalGroups":total,"omittedReferences":left}),
    };
    assert_eq!(
        summaries("compact", 50, 0),
        [(26, Some(20), slim(total, 4)), (1, Some(1), slim(1, 0)),]
    );
    assert_eq!(
        summaries("compact", 6, 0),
        [(6, Some(6), slim(total, 18)), (1, Some(1), slim(1, 0)),]
    );
    assert_eq!(
        summaries("compact", 6, total),
        [(6, None, slim(total, 26)), (1, None, slim(1, 1))]
    );

    let named: Vec<_> = full
        .iter()
        .map(|group| group["declaration"]["name"].clone())
        .collect();
    assert_eq!(named, names);
    assert_eq!(full_tests.len(), 1);
    assert_eq!(full_tests[0]["declaration"]["name"], "check");
    let owned = |name: &str, count: usize| {
        json!({"owner":format!("src/app.rs::{name}"),"referenceCount":count,
            "kindCounts":{"call":count}})
    };
    let mut expected = vec![owned("often", 3)];
    expected.extend((0..ONCE).map(|index| owned(&format!("once{index:02}"), 1)));
    expected.push(json!({"referenceCount":1,"kindCounts":{"import":1}}));
    assert_eq!(compact, expected);
    assert_eq!(compact_tests, [owned("tests::check", 1)]);

    // Without a destination: a target whose rows all have one asks for it, one without rows is
    // not found, and one that also has a row without a destination answers with that row.
    let mut without = |target: &Value| {
        explore(
            &mut session,
            json!({"schemaVersion":1,"target":"$layers","kind":"rule","detail":"full",
                "instance":{"target":target,"groupBy":"declaration"}}),
        )
    };
    let answer = without(&row["target"]);
    assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(message.contains("`destination`"), "{message}");
    let answer = without(&row["destination"]);
    assert_eq!(answer["error"]["code"], "not_found", "{answer}");
    let both: Vec<_> = rows(section(&listed, "rules"), "rule_instance")
        .into_iter()
        .filter(|row| row["target"]["path"] == "src/both.rs")
        .collect();
    let unresolved = both
        .iter()
        .find(|row| row["destination"].is_null())
        .unwrap_or_else(|| panic!("no unresolved instance: {listed}"));
    assert!(
        both.iter()
            .any(|row| row["destination"]["path"] == "src/db.rs")
    );
    let answer = without(&unresolved["target"]);
    success(&answer);
    let explained = rows(section(&answer, "rules"), "rule_instance");
    assert_eq!(explained.len(), 1, "{answer}");
    assert!(explained[0]["destination"].is_null(), "{answer}");
    assert_eq!(explained[0]["declarationGroups"]["referenceCount"], 1);

    let mut past = json!({"schemaVersion":1,"target":"$layers","kind":"rule",
        "instance":instance,"aspects":["rules"],"offset":total + 1});
    let answer = explore(&mut session, past.clone());
    assert_eq!(answer["error"]["code"], "range_too_large", "{answer}");
    past["offset"] = json!(0);
    past["instance"]["groupBy"] = json!("file");
    let answer = explore(&mut session, past);
    assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
    // An endpoint's `instance` takes no `groupBy`. Without it this one is valid, and is of no
    // rules file that the checkout has.
    let mut endpoint = json!({"schemaVersion":1,"target":"GET /health","kind":"endpoint",
        "instance":{"ordinal":0,"configuration":null},"expectedBasis":basis});
    let answer = explore(&mut session, endpoint.clone());
    assert_eq!(answer["error"]["code"], "revision_conflict", "{answer}");
    endpoint["instance"]["groupBy"] = json!("declaration");
    let answer = explore(&mut session, endpoint);
    assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
}

/// Groups too long for one page end it early. The next page starts with the first group left
/// out, and the counts are those of the groups that the page lists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_declaration_groups_cut_by_bytes_resume_where_they_ended() {
    let names: Vec<String> = (0..20)
        .map(|index| format!("caller_{index:02}_{}", "x".repeat(900)))
        .collect();
    let source: String = names
        .iter()
        .map(|name| format!("pub fn {name}() {{ crate::db::save(); }}\n"))
        .collect();
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod app;\nmod db;\n"),
        ("src/db.rs", "pub fn save() {}\n"),
        ("src/app.rs", &source),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.db]\norder = 1\npaths = [\"src/db.rs\"]\n\
             [layers.app]\norder = 2\npaths = [\"src/app.rs\"]\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    let listed = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"$layers","detail":"full","limit":50}),
    );
    let row = rows(section(&listed, "rules"), "rule_instance")
        .into_iter()
        .find(|row| row["target"]["path"] == "src/app.rs")
        .unwrap_or_else(|| panic!("no app to db instance: {listed}"));
    let mut arguments = json!({"schemaVersion":1,"target":"$layers","kind":"rule",
        "instance":{"target":row["target"],"destination":row["destination"],
            "groupBy":"declaration"},
        "detail":"full","aspects":["rules"],"offset":0,"expectedBasis":listed["basis"]});
    let mut found = Vec::new();
    let mut pages = 0;
    loop {
        let answer = explore(&mut session, arguments.clone());
        success(&answer);
        let rules = section(&answer, "rules");
        let summary = &rows(rules, "rule_instance")[0]["declarationGroups"];
        let groups = summary["groups"].as_array().unwrap();
        let start = found.len();
        found.extend(
            groups
                .iter()
                .map(|group| group["declaration"]["name"].as_str().unwrap().to_owned()),
        );
        pages += 1;
        let more = found.len() < names.len();
        let next = more.then_some(found.len());
        assert!(!groups.is_empty(), "{answer}");
        assert_eq!(
            rules["page"],
            json!({"offset":start,"nextOffset":next,"total":20})
        );
        assert_eq!(summary["offset"], start);
        assert_eq!(summary["nextOffset"], json!(next));
        assert_eq!(summary["omittedGroups"], 20 - groups.len());
        assert_eq!(summary["omittedReferences"], 20 - groups.len());
        if !more {
            break;
        }
        arguments["offset"] = json!(found.len());
    }
    assert!(pages > 1, "the bytes cut a page of 20");
    assert_eq!(found, names);
}

/// A layer or app sharing a rule's name resolves as itself unless `kind:"rule"` is given;
/// a name no rule has is a typed miss, with rule suggestions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_routing_is_deterministic() {
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    for (target, kind) in [("server", "layer"), ("srv", "app")] {
        let answer = explore(&mut session, json!({"schemaVersion":1,"target":target}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], kind, "{answer}");
        let answer = explore(
            &mut session,
            json!({"schemaVersion":1,"target":target,"kind":"rule"}),
        );
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], "rule", "{answer}");
        assert_eq!(
            answer["data"]["omitted"],
            json!([{"reason":"not_requested","aspects":["declaration","callers","callees",
                "references","endpoints","source","metrics","structure"]}])
        );
        let metrics = explore(
            &mut session,
            json!({"schemaVersion":1,"target":target,
            "kind":"rule","aspects":["metrics"]}),
        );
        success(&metrics);
        assert_eq!(metrics["data"]["sections"], json!([]));
        assert_eq!(
            metrics["data"]["omitted"],
            json!([{"aspect":"metrics","reason":"not_applicable"},
                {"reason":"not_requested","aspects":["declaration","callers","callees",
                    "references","rules","endpoints","source","structure"]}])
        );
    }
    for (arguments, candidates) in [
        (
            json!({"schemaVersion":1,"target":"$layer","kind":"rule"}),
            json!([{"kind":"rule","target":"$layers"}]),
        ),
        (
            json!({"schemaVersion":1,"target":"no-call"}),
            // #1783: without a kind, a valid path may be a file about to be written.
            json!([{"kind":"rule","target":"no-calls"},{"kind":"file","target":"no-call"}]),
        ),
        (
            json!({"schemaVersion":1,"target":"no_such_rule_anywhere","kind":"rule"}),
            json!([]),
        ),
    ] {
        let answer = explore(&mut session, arguments.clone());
        assert_eq!(answer["error"]["code"], "not_found", "{answer}");
        assert_eq!(answer["error"].get("attemptedKind"), arguments.get("kind"));
        assert_eq!(answer["error"]["candidates"], candidates, "{answer}");
        assert_eq!(
            answer["error"]["acceptedKinds"],
            json!([
                "symbol",
                "file",
                "directory",
                "endpoint",
                "layer",
                "app",
                "rule",
                "workspace"
            ])
        );
    }
    // Another explicit kind misses a rule's name, and points at the rule.
    let answer = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"$layers","kind":"layer"}),
    );
    assert_eq!(answer["error"]["code"], "unsupported_target", "{answer}");
    let alternative = &answer["error"]["alternative"];
    assert_eq!(alternative, &json!({"kind":"rule","target":"$layers"}));
    let answer = explore(
        &mut session,
        json!({"schemaVersion":1,"target":alternative["target"],"kind":alternative["kind"]}),
    );
    success(&answer);
    // #1783: as an explicit file, the same text is the path of a file about to be written.
    let answer = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"$layers","kind":"file"}),
    );
    success(&answer);
    assert_eq!(
        answer["data"]["resolved"]["identity"],
        json!({"path":"$layers","indexed":false}),
        "{answer}"
    );
    // A malformed instance is `invalid_request`.
    let target = json!({"sourceSetId":"s","language":"rust","path":"src/lib.rs",
        "sid":"sid:v1:00000000000000000000000000000000"});
    for arguments in [
        json!({"schemaVersion":1,"target":"$layers","kind":"file","instance":{"target":target}}),
        json!({"schemaVersion":1,"target":"$layers","instance":{}}),
        json!({"schemaVersion":1,"target":"$layers","instance":{"target":target,"extra":1}}),
        json!({"schemaVersion":1,"target":"$layers","instance":{"target":"src/lib.rs"}}),
        json!({"schemaVersion":1,"target":"$layers","instance":{"target":target,"destination":"x"}}),
        json!({"schemaVersion":1,"target":"x".repeat(257),"instance":{"target":target}}),
    ] {
        let answer = explore(&mut session, arguments.clone());
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{arguments}: {answer}"
        );
    }
}

/// Every answer across kinds, successes and failures, names no tool but `trellis_explore`:
/// no `nextCall.tool`, `error.tool` or text does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_answers_name_only_explore() {
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    let mut hints = 0;
    for target in [
        "src/lib.rs::target",
        "src/lib.rs",
        "src",
        "GET /health",
        "web",
        "srv",
        "$layers",
        "$external",
        "$non_production",
        "$unassigned",
        "$declarations",
        "no-calls",
        ".trellis/rules.toml",
        "./.trellis/rules.toml",
        "trellis_explore",
        "src/",
        "no_such_thing",
    ] {
        for detail in ["compact", "full"] {
            let answer = explore(
                &mut session,
                json!({"schemaVersion":1,"target":target,"detail":detail,"limit":50}),
            );
            hints += answer.to_string().matches("nextCall").count();
            if target.contains(".trellis/rules.toml") {
                assert_eq!(answer["error"]["code"], "unsupported_target", "{answer}");
                assert!(answer["error"].get("tool").is_none());
            }
        }
    }
    // Instances with omitted evidence carry hints (#1672's fixture); each one is Explore's.
    let checkout = Checkout::with_files(&[
        (
            "app_main.js",
            "import('external');\nimport('external');\nimport('external');\n",
        ),
        (
            "lib_000.js",
            "import './app_main.js';\nimport { y } from './app_main.js';\n",
        ),
        ("lib_001.js", "import './app_main.js';\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.app]\norder = 1\npaths = [\"app_main.js\"]\n\
             [layers.lib]\norder = 2\npaths = [\"lib_*.js\"]\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    for target in ["lib", "app", "lib_000.js", "$layers", "$external"] {
        for detail in ["compact", "full"] {
            let answer = explore(
                &mut session,
                json!({"schemaVersion":1,"target":target,"detail":detail}),
            );
            success(&answer);
            hints += answer.to_string().matches("nextCall").count();
        }
    }
    assert!(hints > 0, "no answer carried a hint");
}

/// The first `no-calls` instance as Explore's `instance` argument.
fn first_instance(session: &mut Session) -> Value {
    let answer = explore(
        session,
        json!({"schemaVersion":1,"target":"no-calls","detail":"full","limit":50}),
    );
    let row = &rows(section(&answer, "rules"), "rule_instance")[0];
    let mut instance = json!({"target":row["target"]});
    if !row["destination"].is_null() {
        instance["destination"] = row["destination"].clone();
    }
    instance
}

/// Review of #1710: an instance is explained from the rules file the attempt captured. A
/// rules edit after capture leaves the answer naming and evaluating that one file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_instance_reads_only_the_captured_rules_file() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    let instance = first_instance(&mut session);
    let arguments =
        json!({"schemaVersion":1,"target":"no-calls","instance":instance,"detail":"full"});
    let before = explore(&mut session, arguments.clone());
    success(&before);
    let captured = before["data"]["resolved"]["identity"]["configuration"].clone();
    assert!(captured["contentHash"].is_string(), "{before}");
    // Once the next attempt has captured the file, an edit renames every rule.
    let path = checkout.identity.root.join(".trellis/rules.toml");
    let edited = rules.replace("id='no-calls'", "id='renamed'");
    let fired = std::sync::Arc::new(AtomicBool::new(false));
    let seen = fired.clone();
    let hook: trellis::mcp::explore::TestHook = std::sync::Arc::new(move |stage| {
        if stage == trellis::mcp::explore::Stage::Captured && !seen.swap(true, Ordering::AcqRel) {
            std::fs::write(&path, &edited).unwrap();
        }
    });
    let mut hooked = checkout.hooked(trellis::mcp::TransportHooksForTests {
        explore: Some(hook),
        ..Default::default()
    });
    let answer = explore(&mut hooked, arguments);
    assert!(fired.load(Ordering::Acquire));
    success(&answer);
    assert_eq!(
        answer["data"]["resolved"]["identity"]["configuration"],
        captured
    );
    let rules = section(&answer, "rules");
    assert_eq!(rules["meta"]["rules"]["rulesFile"], captured, "{answer}");
    assert_eq!(
        rows(rules, "rule_instance"),
        rows(section(&before, "rules"), "rule_instance")
    );
}

/// Review of #1710: with no published core for the captured rules file, an instance answers
/// `building` as Explore's other routes do, and never asks the owner for a core.
///
/// #1782: every worker step reads the live rules file and hints the owner when it changed
/// (#798), so a step after the edit below would build a core no read asked for. The test
/// holds the worker over the edit and the call: held, only a read can ask the owner for a
/// core, so every counted owner turn is the call's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rules_instance_never_requests_a_core() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let rules = rules_text();
    let checkout = Checkout::with_files(&rules_files(&rules)).await;
    let mut session = checkout.session();
    let instance = first_instance(&mut session);
    let runtime = checkout
        .registry
        .lock()
        .await
        .activate(&checkout.identity.root_key)
        .unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    // Taking the hold waits out the iteration in flight, which read the old file; a turn
    // that iteration hinted ends before the count starts. No await runs while it is held.
    let worker = scheduler.hold_worker_for_tests();
    scheduler.await_architecture_idle_for_tests();
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = requests.clone();
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| {
        if matches!(
            point,
            "architecture_read_waiting"
                | "architecture_step_started"
                | "architecture_build_started"
        ) {
            counted.fetch_add(1, Ordering::AcqRel);
        }
    }));
    // The file no published core was built for; with the worker held, nothing hints the owner.
    std::fs::write(
        checkout.identity.root.join(".trellis/rules.toml"),
        format!("{rules}\n[[rules]]\nid='extra'\nfor_each='any'\nforbid=[{{calls='any'}}]\n"),
    )
    .unwrap();
    // A found-building attempt ends; spend the call's time so it answers at once.
    let clock = runtime.clone();
    runtime.set_mcp_building_gate_for_tests(std::sync::Arc::new(move || {
        clock.advance_mcp_clock_for_tests(std::time::Duration::from_secs(3600));
    }));
    let answer = explore(
        &mut session,
        json!({"schemaVersion":1,"target":"no-calls","instance":instance}),
    );
    assert_eq!(answer["error"]["code"], "building", "{answer}");
    assert_eq!(answer["error"]["retryable"], true, "{answer}");
    // A turn the call asked for is due by now, and ends before the count is read.
    scheduler.await_architecture_idle_for_tests();
    assert_eq!(requests.load(Ordering::Acquire), 0);
    drop(worker);
}
