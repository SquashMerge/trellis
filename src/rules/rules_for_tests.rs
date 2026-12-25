//! #1376: `rules_for(paths)` answers from the rules file and the paths, through the checker's
//! own layer matching and `$layers` table, so it agrees with `rules check`.
use super::access_tests::{check, snapshot};
use super::rules_for::{PathFacts, rules_for, valid_path};
use super::*;

/// The answer for new paths (none indexed) under `text`.
fn ask(text: &str, paths: &[&str]) -> Value {
    let facts: Vec<PathFacts> = paths
        .iter()
        .map(|path| PathFacts {
            path: (*path).to_owned(),
            stored: None,
        })
        .collect();
    rules_for(&parse(text).unwrap(), &facts, &[], &mut || Ok(())).unwrap()
}

/// The one answer for `path` in `answer`.
fn governance<'a>(answer: &'a Value, path: &str) -> &'a Value {
    answer["paths"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"] == path)
        .unwrap_or_else(|| panic!("no answer for {path}: {answer}"))
}

/// The `(status, key)` of a reference from `answer`'s path into `layer`.
fn verdict(answer: &Value, layer: &str) -> (String, String) {
    answer["references"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["layers"].as_array().unwrap().contains(&json!(layer)))
        .map(|group| {
            (
                group["status"].as_str().unwrap().to_owned(),
                group["key"].as_str().unwrap().to_owned(),
            )
        })
        .unwrap_or_else(|| panic!("no verdict for {layer}: {answer}"))
}

const ORDERED: &str = "version=1\n[layer_policy]\nshared_outbound='allow'\n\
    [layers.ui]\norder=1\npaths=['src/ui.rs']\n[layers.api]\norder=2\npaths=['src/api.rs']\n\
    [layers.peer]\norder=2\npaths=['src/peer.rs']\n[layers.shared]\nshared=true\npaths=['src/shared.rs']\n\
    [layers.base]\norder=3\npaths=['src/base.rs']\n";

const MODULES: [&str; 5] = ["ui", "api", "peer", "shared", "base"];

/// Every layer's file calls every other's.
fn crate_snapshot() -> crate::references::Snapshot {
    let lib = MODULES
        .iter()
        .map(|module| format!("pub mod {module};"))
        .collect::<String>();
    let files: Vec<(String, String)> = MODULES
        .iter()
        .map(|module| {
            let calls: String = MODULES
                .iter()
                .filter(|other| *other != module)
                .map(|other| format!("crate::{other}::f(); "))
                .collect();
            (
                format!("src/{module}.rs"),
                format!("pub fn f() {{ {calls}}}"),
            )
        })
        .collect();
    let mut all: Vec<(&str, &str)> = vec![("src/lib.rs", lib.as_str())];
    all.extend(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    snapshot(&all)
}

/// The layer each path falls in, and the `$layers` verdict of every reference between two
/// layered files, equal those `rules check` reports for the same files.
#[test]
fn layers_and_reference_verdicts_equal_the_checks() {
    let data = check(ORDERED, &crate_snapshot());
    let paths: Vec<String> = MODULES
        .iter()
        .map(|module| format!("src/{module}.rs"))
        .chain(["src/lib.rs".to_owned()])
        .collect();
    let answer = ask(
        ORDERED,
        &paths.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let rows: Vec<&Value> = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$layers" && row["destination"]["path"].is_string())
        .collect();
    assert_eq!(rows.len(), 20, "{data}");
    for row in rows {
        let source = governance(&answer, row["target"]["path"].as_str().unwrap());
        assert_eq!(source["layer"]["name"], row["sourceLayer"], "{row}");
        let (status, _) = verdict(source, row["destinationLayer"].as_str().unwrap());
        assert_eq!(status, row["status"].as_str().unwrap(), "{row}");
    }
    // `src/lib.rs` is in no layer: check calls its references unknown, and it has no table.
    let lib = governance(&answer, "src/lib.rs");
    assert!(lib["layer"].is_null());
    assert_eq!(lib["references"], json!([]));
    assert_eq!(lib["unassigned"], "allow");
    // Each verdict names the policy key that decides it.
    let api = governance(&answer, "src/api.rs");
    assert_eq!(
        api["layer"],
        json!({"name":"api","order":2,"app":null,"apps":null,"production":true})
    );
    for (layer, status, key) in [
        ("api", "conforms", "same_layer"),
        ("base", "conforms", "order"),
        ("ui", "deviates", "order"),
        ("peer", "deviates", "peers"),
        ("shared", "conforms", "shared"),
    ] {
        assert_eq!(
            verdict(api, layer),
            (status.to_owned(), key.to_owned()),
            "{layer}"
        );
    }
    assert_eq!(
        verdict(governance(&answer, "src/shared.rs"), "base"),
        ("conforms".to_owned(), "shared_outbound".to_owned())
    );
    assert_eq!(
        answer["layerPolicy"],
        json!({"peers":"forbid","sharedOutbound":"allow","unassigned":"allow"})
    );
    // Groups are ordered by status and key, their layers by name.
    assert_eq!(
        api["references"],
        json!([
            {"status":"conforms","key":"order","layers":["base"]},
            {"status":"conforms","key":"same_layer","layers":["api"]},
            {"status":"conforms","key":"shared","layers":["shared"]},
            {"status":"deviates","key":"order","layers":["ui"]},
            {"status":"deviates","key":"peers","layers":["peer"]},
        ])
    );
}

/// A path that does not exist yet is answered like any other, and the same twice.
#[test]
fn a_new_path_gets_the_layer_its_glob_gives_it() {
    let text = "version=1\n[layers.app]\norder=1\npaths=['src/app/**']\n[layers.exact]\norder=2\npaths=['src/app/special.py']\n";
    let answer = ask(text, &["src/app/new/module.py", "src/app/special.py"]);
    assert_eq!(
        governance(&answer, "src/app/new/module.py")["layer"]["name"],
        "app"
    );
    // An exact path beats a glob, as in check.
    assert_eq!(
        governance(&answer, "src/app/special.py")["layer"]["name"],
        "exact"
    );
    assert_eq!(
        answer,
        ask(text, &["src/app/new/module.py", "src/app/special.py"])
    );
    assert_eq!(answer["rulesForVersion"], "rules-for:v2");
    assert_eq!(answer["rulesFile"], descriptor(&parse(text).unwrap()));
    assert_eq!(answer["limitations"].as_array().unwrap().len(), 4);
}

/// `$unassigned` (#1267): a path in no layer carries the policy; a layered path carries none.
#[test]
fn a_path_in_no_layer_carries_the_unassigned_policy() {
    let layers = "[layers.app]\norder=1\npaths=['src/app/**']\n";
    for (policy, expected) in [
        ("", "allow"),
        ("[layer_policy]\nunassigned='allow'\n", "allow"),
        ("[layer_policy]\nunassigned='forbid'\n", "forbid"),
    ] {
        let answer = ask(
            &format!("version=1\n{policy}{layers}"),
            &["src/new.py", "src/app/a.py"],
        );
        let new = governance(&answer, "src/new.py");
        assert!(new["layer"].is_null(), "{answer}");
        assert_eq!(new["unassigned"], expected);
        assert_eq!(new["references"], json!([]));
        assert!(governance(&answer, "src/app/a.py")["unassigned"].is_null());
        assert_eq!(answer["layerPolicy"]["unassigned"], expected);
    }
}

/// #1131: across apps, a declared `may_use` decides; an undeclared app pair is unknown. The
/// verdicts are check's for the same files.
#[test]
fn cross_app_references_follow_may_use_as_check_does() {
    let import = "import { q } from '../db/query';\nimport { t } from '../third/tool';\nexport function s() { q(); t(); }\n";
    let snapshot = snapshot(&[
        ("db/query.ts", "export function q() {}\n"),
        ("db/other.ts", "export function o() {}\n"),
        ("main/storage.ts", import),
        ("third/tool.ts", "export function t() {}\n"),
    ]);
    let text = "version=1\n[apps.main]\nroots=['main']\nmay_use={db=['dblib']}\n[apps.db]\nroots=['db']\n[apps.third]\nroots=['third']\n\
        [layers.storage]\napp='main'\norder=1\npaths=['main/**']\n[layers.dblib]\napp='db'\norder=1\npaths=['db/query.ts']\n\
        [layers.dbother]\napp='db'\norder=2\npaths=['db/other.ts']\n[layers.tools]\napp='third'\norder=1\npaths=['third/**']\n";
    let data = check(text, &snapshot);
    let answer = ask(text, &["main/storage.ts"]);
    let storage = governance(&answer, "main/storage.ts");
    assert_eq!(storage["layer"]["app"], "main");
    assert_eq!(
        verdict(storage, "dblib"),
        ("conforms".to_owned(), "may_use".to_owned())
    );
    assert_eq!(
        verdict(storage, "dbother"),
        ("deviates".to_owned(), "may_use".to_owned())
    );
    assert_eq!(
        verdict(storage, "tools"),
        ("unknown".to_owned(), "cross_app".to_owned())
    );
    for row in data["instances"].as_array().unwrap() {
        if row["rule"] == "$layers" && row["destinationLayer"].is_string() {
            let (status, _) = verdict(storage, row["destinationLayer"].as_str().unwrap());
            assert_eq!(status, row["status"].as_str().unwrap(), "{row}");
        }
    }
}

const ACCESS: &str = "version=1\n[layers.api]\norder=1\npaths=['src/api.rs']\n[layers.storage]\norder=2\npaths=['src/storage.rs']\n\
    [layers.dblib]\norder=3\npaths=['src/db.rs']\n[layers.fixtures]\norder=4\npaths=['src/fixtures/**']\nproduction=false\n\
    [[access_rules]]\nid='db'\nselect=[{layer='dblib'},{language='rust',package='sqlx',stdlib=false}]\nallow_only_from=['storage','src/tools/*.rs']\nreason='Only storage.'\n\
    [[access_rules]]\nid='no-api'\nselect=[{layer='dblib'}]\nforbid_from=['api']\n\
    [[access_rules]]\nid='scoped'\nselect=[{language='typescript',npm_scope='@tauri-apps',stdlib=false}]\nforbid_from=['src/**']\n\
    [[access_rules]]\nid='quiet'\nselect=[{layer='dblib'}]\nwithin='forbid_calls'\n";

/// #1266: a path is a source of the rules that select something beyond its own layer, with
/// whether its layer or glob is allowed; a destination of those that select its layer; and
/// `within` when one forbids calls inside it. `reason` is not echoed.
#[test]
fn access_rules_apply_as_source_destination_and_within() {
    let answer = ask(
        ACCESS,
        &[
            "src/api.rs",
            "src/storage.rs",
            "src/tools/x.rs",
            "src/db.rs",
        ],
    );
    let rows = |path: &str| governance(&answer, path)["access"].clone();
    let source = |rule: &str, selects: Value, mode: &str, from: Value, allowed: bool| json!({"rule":rule,"as":"source","selects":selects,"mode":mode,"from":from,"allowed":allowed});
    // A rule's selectors are in the parser's order: packages, scopes, then layers.
    let db = json!([{"language":"rust","package":"sqlx","stdlib":false},{"layer":"dblib"}]);
    let db_from = json!(["storage", "src/tools/*.rs"]);
    let scoped = json!([{"language":"typescript","npm_scope":"@tauri-apps"}]);
    let non_production = |allowed: bool| {
        source(
            "$non_production",
            json!([{"layer":"fixtures"}]),
            "allow_only_from",
            json!([]),
            allowed,
        )
    };
    assert_eq!(
        rows("src/api.rs"),
        json!([
            source("db", db.clone(), "allow_only_from", db_from.clone(), false),
            source(
                "no-api",
                json!([{"layer":"dblib"}]),
                "forbid_from",
                json!(["api"]),
                false
            ),
            source(
                "scoped",
                scoped.clone(),
                "forbid_from",
                json!(["src/**"]),
                false
            ),
            non_production(false),
        ])
    );
    assert_eq!(rows("src/storage.rs")[0]["allowed"], true);
    assert_eq!(rows("src/storage.rs")[1]["allowed"], true);
    // A glob source entry allows a file in no layer.
    assert!(governance(&answer, "src/tools/x.rs")["layer"].is_null());
    assert_eq!(rows("src/tools/x.rs")[0]["allowed"], true);
    // The selected layer's own file: still a source of the package, then a destination, and
    // `within` forbids calls between its files.
    assert_eq!(
        rows("src/db.rs"),
        json!([
            source("db", json!([{"language":"rust","package":"sqlx","stdlib":false}]), "allow_only_from", db_from.clone(), false),
            {"rule":"db","as":"destination","selects":[{"layer":"dblib"}],"mode":"allow_only_from","from":db_from,"allowed":null},
            {"rule":"no-api","as":"destination","selects":[{"layer":"dblib"}],"mode":"forbid_from","from":["api"],"allowed":null},
            source("scoped", scoped, "forbid_from", json!(["src/**"]), false),
            {"rule":"quiet","as":"within","selects":[{"layer":"dblib"}],"mode":null,"from":[],"allowed":null},
            non_production(false),
        ])
    );
    assert!(!answer.to_string().contains("Only storage."));
}

/// #1268: a file in a `production = false` layer is no source `$non_production` judges, and
/// is that rule's destination.
#[test]
fn a_non_production_layer_is_a_destination_of_non_production_only() {
    let answer = ask(ACCESS, &["src/fixtures/seed.rs"]);
    let rows = governance(&answer, "src/fixtures/seed.rs")["access"].clone();
    let non_production: Vec<&Value> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$non_production")
        .collect();
    assert_eq!(
        non_production,
        [
            &json!({"rule":"$non_production","as":"destination","selects":[{"layer":"fixtures"}],
            "mode":"allow_only_from","from":[],"allowed":null})
        ]
    );
    assert_eq!(
        governance(&answer, "src/fixtures/seed.rs")["layer"]["production"],
        false
    );
}

/// #1269: a `declare_only_in` rule judges Cargo declarations, which a path cannot show, so
/// `access` lists only the reference rule beside it, and a limitation says where declaration
/// placement is judged.
#[test]
fn declaration_rules_are_left_to_check() {
    let text = "version=1\n[external_policy]\ndeny=[{language='rust',package='axum',stdlib=false,declarations=true}]\n\
        [layers.app]\norder=1\npaths=['src/**']\n\
        [[access_rules]]\nid='engine-only-in-daemon'\nselect=[{language='rust',package='rquickjs',stdlib=false}]\ndeclare_only_in=['daemon']\n\
        [[access_rules]]\nid='engine-users'\nselect=[{language='rust',package='rquickjs',stdlib=false}]\nallow_only_from=['src/engine/**']\n";
    let answer = ask(text, &["src/engine/run.rs", "src/web.rs"]);
    for path in ["src/engine/run.rs", "src/web.rs"] {
        let rules: Vec<&Value> = governance(&answer, path)["access"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["rule"])
            .collect();
        assert_eq!(rules, [&json!("engine-users")], "{answer}");
    }
    assert_eq!(
        governance(&answer, "src/web.rs")["access"][0]["allowed"],
        false
    );
    let limitations = answer["limitations"].as_array().unwrap();
    assert!(
        limitations.iter().any(|line| {
            let line = line.as_str().unwrap();
            line.contains("declare_only_in") && line.contains("left to `trellis rules check`")
        }),
        "{answer}"
    );
    // `declarations = true` keeps the package in the ordinary deny list.
    assert_eq!(
        answer["denied"],
        json!([{"language":"rust","package":"axum","stdlib":false}])
    );
}

/// `[external_policy] deny` is listed once for the answer.
#[test]
fn denied_packages_are_the_external_policy() {
    let text = "version=1\n[external_policy]\ndeny=[{language='rust',package='reqwest',stdlib=false},{language='python',package='os',stdlib=true}]\n[layers.app]\norder=1\npaths=['src/**']\n";
    let answer = ask(text, &["src/a.rs"]);
    assert_eq!(
        answer["denied"],
        json!([
            {"language":"python","package":"os","stdlib":true},
            {"language":"rust","package":"reqwest","stdlib":false},
        ])
    );
    assert_eq!(ask(ORDERED, &["src/a.rs"])["denied"], json!([]));
}

/// The roles that can select a path's declarations, with the rules over them and the rules
/// that target them; a name, `extends` or `implements` selector makes a role conditional.
#[test]
fn roles_list_the_rules_that_apply_to_a_paths_declarations() {
    let text = "version=1\n[roles.handler]\nselect={paths=['src/handlers/**'],name='*Handler'}\n\
        [roles.repo]\nselect={paths=['src/repo/**']}\n[roles.py]\nselect={language=['python']}\n\
        [[rules]]\nid='no-repo'\nfor_each='handler'\nforbid=[{calls='repo'}]\n";
    let answer = ask(
        text,
        &["src/handlers/user.rs", "src/repo/db.rs", "README.md"],
    );
    assert_eq!(
        governance(&answer, "src/handlers/user.rs")["roles"],
        json!([{"role":"handler","conditional":true,"forEach":["no-repo"],"targetOf":[]}])
    );
    assert_eq!(
        governance(&answer, "src/repo/db.rs")["roles"],
        json!([{"role":"repo","conditional":false,"forEach":[],"targetOf":["no-repo"]}])
    );
    // A file Trellis does not index has no declarations, so no role selects it.
    assert_eq!(governance(&answer, "README.md")["roles"], json!([]));
    assert_eq!(
        ask(text, &["src/a.py"])["paths"][0]["roles"],
        json!([{"role":"py","conditional":false,"forEach":[],"targetOf":[]}])
    );
}

/// The stored role of an indexed path, else the test-path convention; a new Rust file's
/// role depends on its parent, and a path Trellis does not index has none.
#[test]
fn role_is_stored_for_indexed_paths_and_by_convention_for_new_ones() {
    let facts = [
        ("src/a.py", Some(("python", "test"))),
        ("src/b.py", None),
        ("tests/c.py", None),
        ("src/d.rs", None),
        ("tests/e.rs", None),
        ("src/f.rs", Some(("rust", "production"))),
        ("docs/g.md", None),
    ];
    let facts: Vec<PathFacts> = facts
        .iter()
        .map(|(path, stored)| PathFacts {
            path: (*path).to_owned(),
            stored: stored.map(|(language, role)| (language.to_owned(), role.to_owned())),
        })
        .collect();
    let answer = rules_for(&parse(ORDERED).unwrap(), &facts, &[], &mut || Ok(())).unwrap();
    let field = |key: &str| -> Vec<Value> {
        answer["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[key].clone())
            .collect()
    };
    assert_eq!(
        field("role"),
        [
            "test",
            "production",
            "test",
            "unknown",
            "test",
            "production",
            "unknown"
        ]
        .map(|role| json!(role))
    );
    assert_eq!(
        field("indexed"),
        [true, false, false, false, false, true, false].map(|indexed| json!(indexed))
    );
    assert_eq!(
        field("language"),
        [
            json!("python"),
            json!("python"),
            json!("python"),
            json!("rust"),
            json!("rust"),
            json!("rust"),
            Value::Null
        ]
    );
}

/// The exceptions whose target or destination is the path.
#[test]
fn exceptions_that_name_a_path_are_listed() {
    let sid = format!("sid:v1:{}", "a".repeat(32));
    let text = format!(
        "version=1\n[layers.api]\norder=1\npaths=['src/api.rs']\n[layers.db]\norder=2\npaths=['src/db.rs']\n\
        [roles.all]\nselect={{paths=['src/**']}}\n[[rules]]\nid='no-calls'\nfor_each='all'\nforbid=[{{calls='all'}}]\n\
        [[exceptions]]\nrule='$layers'\ntarget={{language='rust',path='src/db.rs'}}\ndestination={{language='rust',path='src/api.rs'}}\nreason='Legacy callback.'\n\
        [[exceptions]]\nrule='no-calls'\ntarget={{source_set='s',language='rust',path='src/api.rs',sid='{sid}'}}\nreason='Bootstrap.'\n"
    );
    let answer = ask(&text, &["src/api.rs", "src/db.rs", "src/other.rs"]);
    let pair = json!({"rule":"$layers","reason":"Legacy callback.",
        "target":{"language":"rust","path":"src/db.rs"},
        "destination":{"language":"rust","path":"src/api.rs"}});
    assert_eq!(
        governance(&answer, "src/api.rs")["exceptions"],
        json!([pair.clone(), {"rule":"no-calls","reason":"Bootstrap.",
            "target":{"language":"rust","path":"src/api.rs","sid":sid},"destination":null}])
    );
    assert_eq!(
        governance(&answer, "src/db.rs")["exceptions"],
        json!([pair])
    );
    assert_eq!(governance(&answer, "src/other.rs")["exceptions"], json!([]));
}

/// A path that matches equally specific layers carries the located error check fails with,
/// and the other paths are answered.
#[test]
fn an_ambiguous_path_carries_checks_located_error() {
    let text = "version=1\n[layers.a]\norder=1\npaths=['src/a?.rs']\n[layers.b]\norder=2\npaths=['src/?b.rs']\n";
    let answer = ask(text, &["src/ab.rs", "src/ax.rs"]);
    let ambiguous = governance(&answer, "src/ab.rs");
    assert!(ambiguous["layer"].is_null());
    assert_eq!(ambiguous["diagnostic"]["code"], "invalid_rules");
    assert_eq!(ambiguous["diagnostic"]["kind"], "ambiguity");
    assert!(ambiguous["unassigned"].is_null());
    assert_eq!(ambiguous["access"], json!([]));
    let snapshot = snapshot(&[("src/ab.rs", "pub fn f() {}\n")]);
    let config = parse(text).unwrap();
    let refs = project_for_rules(&[&config], &snapshot, &[], None, None, &[], 5, &mut || {
        Ok(())
    })
    .unwrap();
    let error = evaluate(&config, &snapshot, &refs, &[], &mut || Ok(())).unwrap_err();
    assert_eq!(diagnostic(&error).unwrap(), ambiguous["diagnostic"]);
    assert_eq!(
        governance(&answer, "src/ax.rs")["layer"]["name"],
        "a",
        "{answer}"
    );
}

#[test]
fn a_path_is_a_relative_file_path_not_a_glob() {
    for good in ["a", "src/a.rs", "src/a:b.rs", "dir with space/x.py"] {
        assert!(valid_path(good), "{good}");
    }
    let long = "a".repeat(4097);
    for bad in [
        "",
        "/abs.rs",
        "src//a.rs",
        "src/./a.rs",
        "src/../a.rs",
        "..",
        "src/",
        "src\\a.rs",
        "src/a\0.rs",
        "src/*.rs",
        "src/a?.rs",
        long.as_str(),
    ] {
        assert!(!valid_path(bad), "{bad:?}");
    }
}

/// #1273: an endpoint access rule judges each calling file as a source, and names its
/// endpoint as the rules file spells it.
#[test]
fn an_endpoint_access_rule_applies_to_its_sources() {
    let text = "version=1\n[layers.api]\norder=2\npaths=['web/api/**']\n[layers.web]\norder=1\npaths=['web/*.js']\n\
        [[access_rules]]\nid='items-via-api'\nselect=[{resource='endpoint',path_template='/api/items/{id}',method='GET'}]\nallow_only_from=['api']\n";
    let answer = ask(text, &["web/page.js", "web/api/items.js"]);
    let access = |path: &str| governance(&answer, path)["access"].clone();
    let endpoint = json!({"resource":"endpoint","path_template":"/api/items/{id}","method":"GET"});
    assert_eq!(
        access("web/page.js"),
        json!([{"rule":"items-via-api","as":"source","selects":[endpoint],
            "mode":"allow_only_from","from":["api"],"allowed":false}]),
        "{answer}"
    );
    assert_eq!(access("web/api/items.js")[0]["allowed"], true, "{answer}");
}

/// #1270: a Rust package selector with a `path` is listed with it, as the rules file spells it
/// (a raw segment without `r#`), so it never reads as the whole package.
#[test]
fn a_rust_path_selector_is_listed_with_its_path() {
    let text = "version=1\n[layers.core]\norder=2\npaths=['src/core/**']\n\
        [[access_rules]]\nid='no-io'\nselect=[{language='rust',package='std',stdlib=true,path=['r#fs']},{language='rust',package='tokio',stdlib=false}]\nforbid_from=['core']\n";
    let answer = ask(text, &["src/core/a.rs"]);
    assert_eq!(
        governance(&answer, "src/core/a.rs")["access"],
        json!([{"rule":"no-io","as":"source","selects":[
            {"language":"rust","package":"tokio","stdlib":false},
            {"language":"rust","package":"std","stdlib":true,"path":["fs"]}],
            "mode":"forbid_from","from":["core"],"allowed":false}]),
        "{answer}"
    );
}
