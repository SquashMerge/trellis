#![cfg(feature = "test-support")]
//! #1783: Explore's `structure` aspect equals the whole architecture answer grouped by app and
//! by directory (#775, #837), read as one section.
use crate::explore_catalog::{Checkout, Session, rows, section, success};
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trellis::mcp::catalog::{OutputSchemas, advertised};

/// Two apps share the name `shop`; `lib` is in no app. Sources have test, external,
/// unresolved and self references.
fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "web/package.json",
            "{\"name\":\"shop\",\"dependencies\":{\"react\":\"18.0.0\"}}\n",
        ),
        (
            "web/src/main.js",
            "import '../../lib/util.js';\nimport './view.js';\nimport React from 'react';\nimport './missing.js';\n",
        ),
        (
            "web/src/view.js",
            "import '../shared/s.js';\nexport const v = 1;\n",
        ),
        ("web/src/view.test.js", "import './view.js';\n"),
        ("web/shared/s.js", "export const s = 1;\n"),
        (
            "admin/package.json",
            "{\"name\":\"shop\",\"dependencies\":{\"react\":\"18.0.0\",\"lodash\":\"4.0.0\"}}\n",
        ),
        (
            "admin/main.js",
            "import '../lib/util.js';\nimport '../web/src/view.js';\nimport React from 'react';\nimport _ from 'lodash';\n",
        ),
        ("lib/util.js", "export const u = 1;\n"),
        ("lib/other.js", "import './util.js';\n"),
    ]
}

fn explore(session: &mut Session, fields: Value) -> Value {
    let mut arguments = json!({"schemaVersion":1,"aspects":["structure"],"limit":50});
    arguments
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let answer = session.explore(arguments);
    let full = advertised(OutputSchemas::Full)[0]["outputSchema"].clone();
    let envelope = advertised(OutputSchemas::Envelope)[0]["outputSchema"].clone();
    validate_structured_content(&[json!({"name":"trellis_explore",
        "structuredContent":answer,"fullSchema":full,"advertisedSchema":envelope})]);
    answer
}

/// The whole grouped references of `fields`, which one view of a section pages.
async fn grouped(checkout: &Checkout, fields: Value) -> Value {
    checkout.whole("references", fields).await
}

/// One view's rows as the grouped references: the group texts, not their selectors.
fn view(answer: &Value, view: &str) -> Vec<Value> {
    let section = section(answer, "structure");
    rows(section, "reference_group")
        .into_iter()
        .filter(|row| {
            *row.get("view")
                .unwrap_or(&section["meta"]["defaults"]["view"])
                == view
        })
        .map(|row| {
            let end = |end: &Value| end.get("group").unwrap_or(end).clone();
            json!({"source":end(&row["source"]),"target":end(&row["target"]),
                "sites":row["sites"],"production":row["production"],"test":row["test"]})
        })
        .collect()
}

fn groups(answer: &Value) -> Vec<Value> {
    let mut groups = answer["groups"].as_array().unwrap().clone();
    for group in &mut groups {
        group.as_object_mut().unwrap().remove("list");
    }
    groups
}

fn sites(rows: &[Value]) -> u64 {
    rows.iter().map(|row| row["sites"].as_u64().unwrap()).sum()
}

/// The sums themselves, with fixed numbers: each import counts, test references have their own
/// column, an unresolved one has no target, and `depth` counts below the target directory. The
/// largest group comes first, then source and target in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_sums_fixed_rows() {
    let checkout = Checkout::with_files(&[
        ("web/package.json", "{\"name\":\"web\"}\n"),
        (
            "web/src/a/x.js",
            "import '../b/y.js';\nimport '../b/y.js';\nimport '../b/y.js';\n\
             import '../../../shared/z.js';\nimport './missing.js';\n",
        ),
        ("web/src/a/x.test.js", "import './x.js';\n"),
        ("web/src/b/y.js", "export const y = 1;\n"),
        ("cli/package.json", "{\"name\":\"cli\"}\n"),
        (
            "cli/main.js",
            "import '../web/src/b/y.js';\nimport '../web/src/b/y.js';\n",
        ),
        ("shared/z.js", &"import '../cli/main.js';\n".repeat(5)),
    ])
    .await;
    let mut session = checkout.session();
    let row = |source: &str, target: Value, production: u64, test: u64| {
        json!({"source":source,"target":target,"sites":production + test,
            "production":production,"test":test})
    };

    let whole = explore(
        &mut session,
        json!({"target":".","kind":"workspace","detail":"full"}),
    );
    let (web, cli) = ("web/package.json", "cli/package.json");
    assert_eq!(
        view(&whole, "app"),
        [
            row("noApp", json!(cli), 5, 0),
            row(web, json!(web), 3, 1),
            row(cli, json!(web), 2, 0),
            row(web, json!("noApp"), 1, 0),
            row(web, Value::Null, 1, 0),
        ]
    );
    for (depth, expected) in [
        (
            json!({}),
            vec![
                row("web/src/a", json!("web/src/b"), 3, 0),
                row("web/src/a", json!("shared"), 1, 0),
                row("web/src/a", json!("web/src/a"), 0, 1),
                row("web/src/a", Value::Null, 1, 0),
            ],
        ),
        (
            json!({"depth":1}),
            vec![
                row("web/src", json!("web/src"), 3, 1),
                row("web/src", json!("shared"), 1, 0),
                row("web/src", Value::Null, 1, 0),
            ],
        ),
    ] {
        let mut fields = json!({"target":"web","kind":"directory","detail":"full"});
        fields
            .as_object_mut()
            .unwrap()
            .extend(depth.as_object().unwrap().clone());
        let answer = explore(&mut session, fields);
        assert_eq!(view(&answer, "directory"), expected, "{depth}");
    }
}

/// Every target kind's views equal the grouped references, in their order, and every
/// view of one answer sums the same relation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_equals_the_grouped_references() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session();

    // The workspace: the app view only. Two apps of one name stay apart, by manifest.
    let whole = explore(
        &mut session,
        json!({"target":".","kind":"workspace","detail":"full"}),
    );
    success(&whole);
    let package = grouped(&checkout, json!({"groupBy":"package"})).await;
    let apps = view(&whole, "app");
    assert_eq!(apps, groups(&package));
    assert!(view(&whole, "directory").is_empty());
    let ends: BTreeSet<_> = apps
        .iter()
        .filter_map(|row| row["source"].as_str())
        .collect();
    assert_eq!(
        ends.into_iter().collect::<Vec<_>>(),
        ["admin/package.json", "noApp", "web/package.json"]
    );
    assert!(apps.iter().any(|row| row["target"].is_object()));
    assert!(
        apps.iter()
            .any(|row| row["source"] == row["target"] && row["test"] == 1),
        "{apps:?}"
    );
    let meta = &section(&whole, "structure")["meta"];
    assert_eq!(
        meta["structure"]["views"],
        json!([{"view":"app","depth":null,"total":apps.len()}])
    );
    // An unresolved import is a row without a target.
    assert!(apps.iter().any(|row| row["target"].is_null()), "{apps:?}");
    // #1688: one completeness, the grouped answer's own.
    let header = &meta["references"]["out"];
    assert_eq!(header["counts"], package["counts"]);
    assert_eq!(header["completeness"], package["completeness"]);
    assert!(header.get("groupBy").is_none());
    assert_eq!(whole["truncated"], false);
    assert_eq!(
        section(&whole, "structure")["meta"]["labels"]["partial"],
        header["completeness"]["status"] == "partial"
    );

    // A directory: the directory view only, `depth` below it; destinations are unfiltered.
    for (depth, prefix) in [(json!({}), "web"), (json!({"depth":1}), "web")] {
        let mut fields = json!({"target":prefix,"kind":"directory","detail":"full"});
        fields
            .as_object_mut()
            .unwrap()
            .extend(depth.as_object().unwrap().clone());
        let answer = explore(&mut session, fields);
        success(&answer);
        let mut fields = json!({"groupBy":"directory","prefix":prefix});
        fields
            .as_object_mut()
            .unwrap()
            .extend(depth.as_object().unwrap().clone());
        let expected = grouped(&checkout, fields).await;
        assert_eq!(view(&answer, "directory"), groups(&expected), "{depth}");
        assert!(view(&answer, "app").is_empty());
        assert!(
            view(&answer, "directory")
                .iter()
                .any(|row| row["target"] == "lib")
        );
        assert_eq!(
            section(&answer, "structure")["meta"]["structure"]["views"][0]["depth"],
            depth.get("depth").cloned().unwrap_or(Value::Null)
        );
    }
    let root = explore(
        &mut session,
        json!({"target":".","kind":"directory","depth":1,"detail":"full"}),
    );
    assert_eq!(
        view(&root, "directory"),
        groups(&grouped(&checkout, json!({"groupBy":"directory","depth":1})).await)
    );

    // An app: both views over its files, with equal totals.
    let app = explore(
        &mut session,
        json!({"target":"web/package.json","kind":"app","depth":2,"detail":"full"}),
    );
    success(&app);
    let app_rows = view(&app, "app");
    let directories = view(&app, "directory");
    assert_eq!(
        app_rows,
        groups(
            &grouped(
                &checkout,
                json!({"groupBy":"package","app":"web/package.json"})
            )
            .await
        )
    );
    assert_eq!(
        directories,
        groups(
            &grouped(
                &checkout,
                json!({"groupBy":"directory","app":"web/package.json","depth":2})
            )
            .await
        )
    );
    assert_eq!(sites(&app_rows), sites(&directories));

    // N6: a prefix is a `paths` pattern, and its depth counts from the root for an app.
    let under = explore(
        &mut session,
        json!({"target":".","kind":"workspace","paths":["web/**"],"detail":"full"}),
    );
    assert_eq!(
        view(&under, "app"),
        groups(&grouped(&checkout, json!({"groupBy":"package","prefix":"web"})).await)
    );
    let both = explore(
        &mut session,
        json!({"target":"web/package.json","kind":"app","paths":["web/src/**"],
            "depth":3,"detail":"full"}),
    );
    assert_eq!(
        view(&both, "directory"),
        groups(
            &grouped(
                &checkout,
                json!({"groupBy":"directory","app":"web/package.json","prefix":"web/src","depth":1})
            )
            .await
        )
    );
}

/// One cursor pages both views without a gap or a repeat. Each page has the external
/// packages of its own rows and the whole relation's header.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_pages_across_views() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session();
    let target = json!({"target":"web/package.json","kind":"app","detail":"full"});
    let whole = explore(&mut session, target.clone());
    let whole_section = section(&whole, "structure").clone();
    let expected = whole_section["rows"].as_array().unwrap().clone();
    let total = expected.len();
    let mut any_crossed = false;
    for limit in [1, 2, 3] {
        let mut listed = Vec::new();
        let mut crossed = false;
        let mut offset = 0;
        loop {
            let mut fields = target.clone();
            fields["limit"] = json!(limit);
            fields["offset"] = json!(offset);
            fields["expectedBasis"] = whole["basis"].clone();
            let page = explore(&mut session, fields);
            success(&page);
            let page = section(&page, "structure");
            assert_eq!(page["page"]["total"], total);
            assert_eq!(
                page["meta"]["references"],
                whole_section["meta"]["references"]
            );
            assert_eq!(
                page["meta"]["structure"]["views"],
                whole_section["meta"]["structure"]["views"]
            );
            let rows = page["rows"].as_array().unwrap();
            assert!(!rows.is_empty() && rows.len() <= limit, "{page}");
            let views: BTreeSet<_> = rows
                .iter()
                .map(|row| row["row"]["view"].as_str().unwrap())
                .collect();
            crossed |= views.len() == 2;
            // #908: exactly this page's external targets.
            let external: BTreeSet<_> = rows
                .iter()
                .map(|row| &row["row"]["target"])
                .filter(|target| target.is_object() && target.get("group").is_none())
                .map(Value::to_string)
                .collect();
            let described: BTreeSet<_> = page["meta"]["structure"]["externalPackages"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|package| package["identity"].to_string())
                .collect();
            assert_eq!(described, external, "{page}");
            for (index, row) in rows.iter().enumerate() {
                let mut row = row.clone();
                // #1790: a page marks its own first row.
                let marked = row["row"].as_object_mut().unwrap().remove("list");
                assert_eq!(marked.is_some(), index == 0, "{page}");
                listed.push(row);
            }
            match page["page"]["nextOffset"].as_u64() {
                Some(next) => offset = next as usize,
                None => break,
            }
        }
        let mut expected = expected.clone();
        expected[0]["row"].as_object_mut().unwrap().remove("list");
        assert_eq!(listed, expected, "limit {limit}");
        let first_view = whole_section["meta"]["structure"]["views"][0]["total"]
            .as_u64()
            .unwrap() as usize;
        assert_eq!(crossed, !first_view.is_multiple_of(limit), "limit {limit}");
        any_crossed |= crossed;
    }
    assert!(any_crossed, "some page holds rows of both views");
}

/// #908: a page's external descriptors count toward its byte target, each with the first row
/// that needs it, so such rows page by bytes before `limit`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_charges_descriptors_to_the_page() {
    const PACKAGES: usize = 50;
    const PAGE: usize = 24_576;
    let names: Vec<_> = (0..PACKAGES)
        .map(|index| format!("package-{index:02}-{}", "x".repeat(150)))
        .collect();
    let dependencies: serde_json::Map<_, _> = names
        .iter()
        .map(|name| (name.clone(), json!("1.0.0")))
        .collect();
    let manifest = json!({"name":"web","dependencies":dependencies}).to_string();
    let source: String = names
        .iter()
        .map(|name| format!("import '{name}';\n"))
        .collect();
    let checkout =
        Checkout::with_files(&[("web/package.json", &manifest), ("web/main.js", &source)]).await;
    let mut session = checkout.session();
    let bytes = |value: &Value| serde_json::to_vec(value).unwrap().len();
    let mut fields = json!({"target":".","kind":"workspace","detail":"full"});
    let mut pages = Vec::new();
    loop {
        let answer = explore(&mut session, fields.clone());
        success(&answer);
        let page = section(&answer, "structure").clone();
        assert!(bytes(&page) <= PAGE, "{} bytes", bytes(&page));
        let external: BTreeSet<_> = rows(&page, "reference_group")
            .iter()
            .map(|row| row["target"].to_string())
            .collect();
        let described: BTreeSet<_> = page["meta"]["structure"]["externalPackages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|package| package["identity"].to_string())
            .collect();
        assert_eq!(described, external);
        fields["expectedBasis"] = answer["basis"].clone();
        fields["offset"] = page["page"]["nextOffset"].clone();
        pages.push(page);
        if fields["offset"].is_null() {
            break;
        }
    }
    let listed: usize = pages
        .iter()
        .map(|page| page["rows"].as_array().unwrap().len())
        .sum();
    assert_eq!(listed, PACKAGES);
    // The first page's next row would fit without the descriptors.
    assert!(pages.len() > 1);
    let mut bare = pages[0].clone();
    bare["meta"]["structure"]["externalPackages"] = json!([]);
    assert!(bytes(&bare) + bytes(&pages[1]["rows"][0]) < PAGE);
}

/// Each native end's `target` opens its group, `noApp` opens none, and a compact row leaves
/// a selector out only when the view and the group text already say it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_selectors_round_trip() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session();
    for target in [
        json!({"target":".","kind":"workspace"}),
        json!({"target":"web/package.json","kind":"app"}),
    ] {
        let mut full = target.clone();
        full["detail"] = json!("full");
        let full = explore(&mut session, full);
        let compact = explore(&mut session, target);
        let full = section(&full, "structure");
        let compact = section(&compact, "structure");
        assert!(compact.to_string().len() < full.to_string().len());
        let defaults = &compact["meta"]["defaults"];
        for (full, compact) in full["rows"]
            .as_array()
            .unwrap()
            .iter()
            .zip(compact["rows"].as_array().unwrap())
        {
            let (full, compact) = (&full["row"], &compact["row"]);
            let view = compact.get("view").unwrap_or(&defaults["view"]);
            assert_eq!(*view, full["view"]);
            for side in ["source", "target"] {
                let (end, short) = (&full[side], &compact[side]);
                let Some(group) = end.get("group") else {
                    continue;
                };
                let implied = json!({"kind":view,"target":group});
                assert_eq!(short["group"], *group);
                assert_eq!(*short.get("target").unwrap_or(&implied), end["target"]);
                if *group == json!("noApp") && *view == json!("app") {
                    assert!(end["target"].is_null());
                    continue;
                }
                let opened = session.explore(json!({"schemaVersion":1,
                    "kind":end["target"]["kind"],"target":end["target"]["target"],
                    "aspects":["structure"]}));
                success(&opened);
                assert_eq!(opened["data"]["resolved"]["kind"], *view, "{opened}");
            }
        }
    }
}

/// `structure` applies to the targets that hold files. A directory view reads no rules, so an
/// invalid file fails only the app view.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_applicability_and_invalid_rules() {
    let mut with_rules = files();
    // A layer names its app, so the names here are distinct.
    with_rules[0].1 = "{\"name\":\"web\"}\n";
    with_rules.push((
        ".trellis/rules.toml",
        "version = 1\n[layers.web]\napp = \"web\"\norder = 1\npaths = [\"web/**\"]\n",
    ));
    let checkout = Checkout::with_files(&with_rules).await;
    let mut session = checkout.session();
    let layer = explore(
        &mut session,
        json!({"target":"web","kind":"layer","detail":"full"}),
    );
    success(&layer);
    assert_eq!(
        sites(&view(&layer, "app")),
        sites(&view(&layer, "directory"))
    );
    assert!(!view(&layer, "directory").is_empty());
    // The layer's own paths select the same sources.
    for (name, by) in [("app", "package"), ("directory", "directory")] {
        assert_eq!(
            view(&layer, name),
            groups(&grouped(&checkout, json!({"groupBy":by,"paths":["web/**"]})).await),
            "{name}"
        );
    }
    for (target, kind) in [("lib/util.js", "file"), ("$layers", "rule")] {
        let answer = explore(&mut session, json!({"target":target,"kind":kind}));
        success(&answer);
        assert_eq!(answer["data"]["sections"], json!([]));
        assert!(
            answer["data"]["omitted"]
                .as_array()
                .unwrap()
                .contains(&json!({"aspect":"structure","reason":"not_applicable"})),
            "{answer}"
        );
    }
    let before = explore(
        &mut session,
        json!({"target":"web","kind":"directory","detail":"full"}),
    );
    std::fs::write(
        checkout.identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.web]\norder = \"first\"\npaths = [\"web/**\"]\n",
    )
    .unwrap();
    let directory = explore(
        &mut session,
        json!({"target":"web","kind":"directory","detail":"full"}),
    );
    success(&directory);
    assert_eq!(view(&directory, "directory"), view(&before, "directory"));
    let workspace = explore(&mut session, json!({"target":".","kind":"workspace"}));
    assert_eq!(workspace["error"]["code"], "invalid_rules", "{workspace}");
    // Without a `kind`, or without `aspects`, the call reads the core for more than the view.
    let unkinded = explore(&mut session, json!({"target":"web"}));
    assert_eq!(unkinded["error"]["code"], "invalid_rules", "{unkinded}");
    let defaults = session.explore(json!({"schemaVersion":1,"target":"web","kind":"directory"}));
    assert_eq!(defaults["error"]["code"], "invalid_rules", "{defaults}");
}

/// An authored app has no manifest: its group is #837's `[apps.<name>]`, which its name opens.
/// A checkout without an app has one group, `noApp`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_structure_authored_apps_and_no_apps() {
    let mut authored = files();
    authored.push((
        ".trellis/rules.toml",
        "version = 1\n[apps.console]\nroots = [\"admin\"]\n",
    ));
    let checkout = Checkout::with_files(&authored).await;
    let mut session = checkout.session();
    let answer = explore(
        &mut session,
        json!({"target":".","kind":"workspace","detail":"full"}),
    );
    success(&answer);
    assert_eq!(
        view(&answer, "app"),
        groups(&grouped(&checkout, json!({"groupBy":"package"})).await)
    );
    let rows_of = rows(section(&answer, "structure"), "reference_group");
    let console = rows_of
        .iter()
        .find(|row| row["source"]["group"] == "[apps.console]")
        .expect("the authored app's group");
    assert_eq!(
        console["source"]["target"],
        json!({"kind":"app","target":"console"})
    );
    let opened = explore(&mut session, json!({"target":"console","kind":"app"}));
    success(&opened);

    let checkout = Checkout::with_files(&[
        ("a/one.js", "import '../b/two.js';\n"),
        ("b/two.js", "export const two = 2;\n"),
    ])
    .await;
    let answer = explore(
        &mut checkout.session(),
        json!({"target":".","kind":"workspace"}),
    );
    success(&answer);
    assert_eq!(
        view(&answer, "app")
            .iter()
            .map(|row| (
                row["source"].clone(),
                row["target"].clone(),
                row["sites"].clone()
            ))
            .collect::<Vec<_>>(),
        [(json!("noApp"), json!("noApp"), json!(1))]
    );
}
