//! #1266: access rules. Validation, the modes between layers, `within` and exceptions.
use super::*;
use crate::references::{DocumentInput, Snapshot};
use std::sync::atomic::AtomicBool;

/// The admitted snapshot of `files`, indexed with no producer evidence.
pub(super) fn snapshot(files: &[(&str, &str)]) -> Snapshot {
    snapshot_in(&tempfile::tempdir().unwrap(), files)
}

/// `files` in the checkout `root`. Declaration IDs hold the checkout's source set, so the
/// revisions that a diff compares must share one.
pub(super) fn snapshot_in(root: &tempfile::TempDir, files: &[(&str, &str)]) -> Snapshot {
    for (path, text) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let identity =
        crate::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let (graph, native) = crate::indexer::index_workspace_with_native(
        &crate::indexer::IndexOptions::new(root.path().to_owned()),
        &identity.record_id,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let documents = graph
        .files
        .into_iter()
        .map(|file| {
            let key = native
                .revision
                .documents
                .iter()
                .find(|d| d.key.path == file.path)
                .unwrap()
                .key
                .clone();
            DocumentInput {
                declarations: native
                    .declarations
                    .iter()
                    .filter(|d| *d.document == key)
                    .cloned()
                    .collect(),
                calls: native
                    .calls
                    .iter()
                    .filter(|c| *c.document == key)
                    .cloned()
                    .collect(),
                semantic: Default::default(),
                key,
                file,
            }
        })
        .collect();
    Snapshot {
        pin: crate::model::IndexPin {
            index_generation: uuid::Uuid::new_v4(),
            index_revision: 4,
        },
        documents,
        manifests: vec![],
        root_tsconfig: None,
        specifiers: Default::default(),
        evidence_gaps: Default::default(),
        unparsed: Default::default(),
    }
}

/// `rules check` of `text` over `snapshot`, with `paths` selecting sources.
pub(super) fn check_paths(text: &str, snapshot: &Snapshot, paths: &[String]) -> Value {
    let config = parse(text).unwrap();
    let refs = project_for_rules(&[&config], snapshot, paths, None, None, &[], 5, &mut || {
        Ok(())
    })
    .unwrap();
    let data = evaluate(&config, snapshot, &refs, paths, &mut || Ok(())).unwrap();
    // #1852: a compact Explore answer has a code for each text, or knows it is fixed.
    for text in data["limitations"].as_array().unwrap() {
        assert!(limitation_codes(text.as_str().unwrap()).is_some(), "{text}");
    }
    data
}

pub(super) fn check(text: &str, snapshot: &Snapshot) -> Value {
    check_paths(text, snapshot, &[])
}

/// The rows of `rule` in `field`, as (source path, destination path or package, status).
pub(super) fn rows(data: &Value, field: &str, rule: &str) -> Vec<(String, String, String)> {
    data[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == rule)
        .map(|row| {
            let destination = &row["destination"];
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                destination["path"]
                    .as_str()
                    .or(destination["package"].as_str())
                    .unwrap_or("")
                    .to_owned(),
                row["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

pub(super) fn row<'a>(data: &'a Value, rule: &str, source: &str, destination: &str) -> &'a Value {
    data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == rule
                && row["target"]["path"] == source
                && (row["destination"]["path"] == destination
                    || row["destination"]["package"] == destination)
        })
        .unwrap_or_else(|| panic!("no {rule} row {source} -> {destination}: {data}"))
}

pub(super) fn owned(rows: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    rows.iter()
        .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
        .collect()
}

/// The located error of an invalid `text`: its kind and line.
pub(super) fn invalid(text: &str) -> (String, usize) {
    let error = parse(text).err().expect("expected invalid rules");
    let d = diagnostic(&error).unwrap();
    (
        d["kind"].as_str().unwrap().to_owned(),
        d["line"].as_u64().unwrap() as usize,
    )
}

const LAYERS: &str = "version=1\n[layers.api]\norder=1\npaths=['src/api.rs']\n[layers.storage]\norder=2\npaths=['src/storage.rs']\n[layers.dblib]\norder=3\npaths=['src/db.rs']\n[layers.libs]\nshared=true\nexternal=[{language='rust',package='std',stdlib=true}]\n";

/// The line of the first `marker` in `text` after `from`.
pub(super) fn line_of(text: &str, from: &str, marker: &str) -> usize {
    let start = text.find(from).unwrap();
    let at = start + text[start..].find(marker).unwrap();
    text[..at].matches('\n').count() + 1
}

#[test]
fn each_invalid_access_rule_is_a_located_error_of_its_kind() {
    let rule = |body: &str| format!("{LAYERS}[[access_rules]]\nid='a'\n{body}\n");
    // Each case: the body, the error kind and where it is located: the first line of
    // `marker` in the access rule (the table's own line for a table-wide error).
    const TABLE: &str = "[[access_rules]]";
    for (body, kind, marker) in [
        // schema
        (
            "select=[{layer='dblib'}]\nallow_only_from=['storage']\nextra=1",
            "schema",
            "extra",
        ),
        ("allow_only_from=['storage']", "schema", TABLE),
        ("select=[]\nallow_only_from=['storage']", "schema", "select"),
        (
            "select=[{layer='dblib'}]\nallow_only_from=['storage']\nforbid_from=['api']",
            "schema",
            "forbid_from",
        ),
        ("select=[{layer='dblib'}]", "schema", TABLE),
        (
            "select=[{layer='dblib'}]\nallow_only_from=[]",
            "schema",
            "allow_only_from",
        ),
        (
            "select=[{layer='dblib'}]\nwithin='forbid_types'",
            "schema",
            "within",
        ),
        (
            "select=[{layer='dblib'}]\nallow_only_from=['storage']\nreason=' '",
            "schema",
            "reason",
        ),
        // selector
        (
            "select=[{language='rust',package='std',stdlib=true,layer='dblib'}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='rust',stdlib=true}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{layer='dblib',stdlib=false}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='rust',package='Bad Name',stdlib=false}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='rust',package='std'}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='typescript',npm_scope='tauri-apps',stdlib=false}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='typescript',npm_scope='@tauri/apps',stdlib=false}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='rust',npm_scope='@tauri-apps',stdlib=false}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{language='typescript',npm_scope='@tauri-apps',stdlib=true}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{layer='libs'}]\nallow_only_from=['api']",
            "selector",
            "select",
        ),
        (
            "select=[{layer='dblib'},{language='rust',package='std',stdlib=true}]\nwithin='forbid_calls'",
            "selector",
            "within",
        ),
        // reference
        (
            "select=[{layer='nowhere'}]\nallow_only_from=['api']",
            "reference",
            "select",
        ),
        (
            "select=[{layer='dblib'}]\nallow_only_from=['nowhere']",
            "reference",
            "allow_only_from",
        ),
        (
            "select=[{layer='dblib'}]\nallow_only_from=['dblib']",
            "reference",
            "allow_only_from",
        ),
        // glob
        (
            "select=[{layer='dblib'}]\nforbid_from=['src/[a].rs']",
            "glob",
            "forbid_from",
        ),
    ] {
        let text = rule(body);
        let line = line_of(&text, TABLE, marker);
        assert_eq!(invalid(&text), (kind.to_owned(), line), "{body}");
    }
    // `npm_scope` and `layer` stay out of `deny` and a layer's `external`.
    for text in [
        "version=1\n[external_policy]\ndeny=[{language='typescript',npm_scope='@x',stdlib=false}]\n",
        "version=1\n[layers.a]\nshared=true\nexternal=[{layer='b'}]\n",
    ] {
        assert_eq!(invalid(text).0, "schema", "{text}");
    }
    // An access-rule exception is a literal file pair: a declaration form or an external
    // destination is rejected.
    let exception = |target: &str, destination: &str| {
        format!(
            "{}[[exceptions]]\nrule='a'\ntarget={target}\n{destination}reason='r'\n",
            rule("select=[{layer='dblib'}]\nallow_only_from=['storage']")
        )
    };
    let declaration = exception(
        "{source_set='s',language='rust',path='src/api.rs',sid='sid:v1:00000000000000000000000000000000'}",
        "",
    );
    assert_eq!(
        invalid(&declaration),
        (
            "reference".to_owned(),
            line_of(&declaration, "[[exceptions]]", "[[exceptions]]")
        )
    );
    assert_eq!(
        invalid(&exception(
            "{language='rust',path='src/api.rs'}",
            "destination={language='rust',package='std',stdlib=true}\n"
        ))
        .0,
        "schema"
    );
    assert!(
        parse(&exception(
            "{language='rust',path='src/api.rs'}",
            "destination={language='rust',path='src/db.rs'}\n"
        ))
        .is_ok()
    );
}

#[test]
fn too_many_access_rules_are_too_large() {
    let rules: String = (0..=COLLECTION_LIMIT)
        .map(|i| format!("[[access_rules]]\nid='a{i}'\nselect=[{{layer='dblib'}}]\nallow_only_from=['storage']\n"))
        .collect();
    assert_eq!(invalid(&format!("{LAYERS}{rules}")).0, "too_large");
}

#[test]
fn access_rule_ids_share_one_set_with_rules() {
    let rule = "[roles.any]\nselect={language=['rust']}\n[[rules]]\nid='x'\nfor_each='any'\nforbid=[{calls='any'}]\n";
    let access = |id: &str| {
        format!(
            "[[access_rules]]\nid='{id}'\nselect=[{{layer='dblib'}}]\nallow_only_from=['storage']\n"
        )
    };
    // A repeat across the two tables, a repeat within one, a reserved and a blank ID: each
    // located at the access rule's `id`, the last one's for the repeat.
    for text in [
        format!("{LAYERS}{rule}{}", access("x")),
        format!("{LAYERS}{}{}", access("y"), access("y")),
        format!("{LAYERS}{}", access("$y")),
        format!("{LAYERS}{}", access(" ")),
    ] {
        let last = text.rfind("[[access_rules]]").unwrap();
        let line = text[..last].matches('\n').count() + 2;
        assert_eq!(invalid(&text), ("reference".to_owned(), line), "{text}");
    }
    // Both kinds of ID are names an exception can use.
    let config = parse(&format!(
        "{LAYERS}{rule}{}[[exceptions]]\nrule='y'\ntarget={{language='rust',path='src/api.rs'}}\ndestination={{language='rust',path='src/db.rs'}}\nreason='r'\n",
        access("y")
    ))
    .unwrap();
    assert_eq!(config.exception_count(), 1);
}

#[test]
fn a_scope_selector_matches_proved_non_standard_packages_of_its_scope() {
    let config = parse(&format!(
        "{LAYERS}[[access_rules]]\nid='t'\nselect=[{{language='typescript',npm_scope='@tauri-apps',stdlib=false}}]\nallow_only_from=['api']\n"
    ))
    .unwrap();
    let package = |package: &str, stdlib: bool, language: &str| ExternalSelector {
        language: language.into(),
        package: package.into(),
        stdlib,
    };
    let index = &config.access_index;
    assert_eq!(
        index.matching(Some(&package("@tauri-apps/api", false, "typescript")), None),
        BTreeSet::from([0])
    );
    for other in [
        package("@tauri-apps/api", false, "javascript"),
        package("@tauri-appsx/api", false, "typescript"),
        package("tauri-apps", false, "typescript"),
        package("@tauri-apps/api", true, "typescript"),
    ] {
        assert!(index.matching(Some(&other), None).is_empty(), "{other:?}");
    }
}

/// Storage, API and test code that use the database library and `std`.
fn database() -> Snapshot {
    snapshot(&[
        (
            "src/lib.rs",
            "pub mod api; pub mod storage; pub mod db; pub mod other;",
        ),
        ("src/db.rs", "pub fn query() {}"),
        (
            "src/storage.rs",
            "pub fn save() { crate::db::query(); crate::db::query(); }",
        ),
        (
            "src/api.rs",
            "pub fn get() { crate::db::query(); std::mem::drop(1); } #[cfg(test)] mod tests { fn t() { crate::db::query(); } }",
        ),
        ("src/other.rs", "pub fn other() { crate::db::query(); }"),
    ])
}

#[test]
fn allow_only_from_judges_each_edge_into_a_selected_layer() {
    let data = check(
        &format!(
            "{LAYERS}[[access_rules]]\nid='db'\nselect=[{{layer='dblib'}}]\nallow_only_from=['storage']\nreason='Only storage talks to the database.'\n"
        ),
        &database(),
    );
    assert_eq!(
        rows(&data, "instances", "db"),
        owned(&[
            ("src/api.rs", "src/db.rs", "deviates"),
            // A source with no layer is outside every listed layer.
            ("src/other.rs", "src/db.rs", "deviates"),
            ("src/storage.rs", "src/db.rs", "conforms"),
        ])
    );
    // The pair's references and evidence, as for `$layers`.
    let storage = row(&data, "db", "src/storage.rs", "src/db.rs");
    assert_eq!(storage["referenceCount"], 2);
    assert_eq!(storage["kindCounts"]["call"], 2);
    assert_eq!(storage["evidence"].as_array().unwrap().len(), 2);
    assert_eq!(storage["sourceLayer"], "storage");
    assert_eq!(storage["destinationLayer"], "dblib");
    assert_eq!(
        storage["evidence"],
        row(&data, "$layers", "src/storage.rs", "src/db.rs")["evidence"]
    );
    // Test code is reported apart and never fails.
    let tests = rows(&data, "testOnly", "db");
    assert_eq!(tests, owned(&[("src/api.rs", "src/db.rs", "deviates")]));
    let test_row = data["testOnly"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "db")
        .unwrap();
    assert_eq!(test_row["unresolved"], json!(["test_only"]));
    // `reason` is not echoed, and the one limitation is there.
    assert!(!data.to_string().contains("Only storage talks"));
    assert!(data["limitations"].as_array().unwrap().iter().any(|line| {
        line.as_str()
            .unwrap()
            .starts_with("Access rules: 0 unresolved references and 0 calls")
    }));
}

#[test]
fn forbid_from_takes_globs_and_two_rules_judge_one_edge() {
    let data = check(
        &format!(
            "{LAYERS}[[access_rules]]\nid='no-api'\nselect=[{{layer='dblib'}}]\nforbid_from=['src/api.rs','src/o*.rs']\n[[access_rules]]\nid='only-storage'\nselect=[{{layer='dblib'}}]\nallow_only_from=['storage']\n"
        ),
        &database(),
    );
    assert_eq!(
        rows(&data, "instances", "no-api"),
        owned(&[
            ("src/api.rs", "src/db.rs", "deviates"),
            ("src/other.rs", "src/db.rs", "deviates"),
            ("src/storage.rs", "src/db.rs", "conforms"),
        ])
    );
    assert_eq!(rows(&data, "instances", "only-storage").len(), 3);
}

#[test]
fn a_package_selector_judges_its_external_identity() {
    let data = check(
        &format!(
            "{LAYERS}[[access_rules]]\nid='std'\nselect=[{{language='rust',package='std',stdlib=true}}]\nallow_only_from=['storage']\n"
        ),
        &database(),
    );
    assert_eq!(
        rows(&data, "instances", "std"),
        owned(&[("src/api.rs", "std", "deviates")])
    );
    let std = row(&data, "std", "src/api.rs", "std");
    assert_eq!(std["destination"]["kind"], "externalPackage");
    assert_eq!(std["destinationLayer"], "libs");
}

#[test]
fn source_paths_narrow_the_judged_sources() {
    let text = format!(
        "{LAYERS}[[access_rules]]\nid='db'\nselect=[{{layer='dblib'}}]\nallow_only_from=['storage']\n"
    );
    let data = check_paths(&text, &database(), &["src/api.rs".into()]);
    assert_eq!(
        rows(&data, "instances", "db"),
        owned(&[("src/api.rs", "src/db.rs", "deviates")])
    );
}

#[test]
fn removing_access_rows_leaves_the_evaluation_without_the_table() {
    let snapshot = database();
    let without = check(LAYERS, &snapshot);
    let with = check(
        &format!(
            "{LAYERS}[[access_rules]]\nid='db'\nselect=[{{layer='dblib'}}]\nallow_only_from=['storage']\n[[access_rules]]\nid='std'\nselect=[{{language='rust',package='std',stdlib=true}}]\nforbid_from=['api']\n"
        ),
        &snapshot,
    );
    for field in ["instances", "testOnly"] {
        let kept: Vec<&Value> = with[field]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["rule"].as_str().unwrap().starts_with('$'))
            .collect();
        assert_eq!(
            serde_json::to_string(&kept).unwrap(),
            serde_json::to_string(without[field].as_array().unwrap()).unwrap(),
            "{field}"
        );
    }
    for field in [
        "unassigned",
        "unassignedFileCount",
        "externalPackages",
        "partialFiles",
    ] {
        assert_eq!(with[field], without[field], "{field}");
    }
}

#[test]
fn an_access_rule_judges_edges_across_apps_beside_cross_app_layers() {
    // Acceptance 3: the database library is its own app's layer. The main app's storage
    // layer may use it; another main layer and a third app may not.
    let import = "import { q } from '../db/query';\nexport function go() { q(); }\n";
    let snapshot = snapshot(&[
        ("db/query.ts", "export function q() {}\n"),
        ("main/storage.ts", import),
        ("main/api.ts", import),
        ("third/tool.ts", import),
    ]);
    let text = "version=1\n[apps.main]\nroots=['main']\n[apps.db]\nroots=['db']\n[apps.third]\nroots=['third']\n[layers.storage]\napp='main'\norder=2\npaths=['main/storage.ts']\n[layers.api]\napp='main'\norder=1\npaths=['main/api.ts']\n[layers.dblib]\napp='db'\norder=1\npaths=['db/**']\n[layers.tools]\napp='third'\norder=1\npaths=['third/**']\n[[access_rules]]\nid='db'\nselect=[{layer='dblib'}]\nallow_only_from=['storage']\n";
    let data = check(text, &snapshot);
    assert_eq!(
        rows(&data, "instances", "db"),
        owned(&[
            ("main/api.ts", "db/query.ts", "deviates"),
            ("main/storage.ts", "db/query.ts", "conforms"),
            ("third/tool.ts", "db/query.ts", "deviates"),
        ])
    );
    for source in ["main/api.ts", "main/storage.ts", "third/tool.ts"] {
        let layers = row(&data, "$layers", source, "db/query.ts");
        assert_eq!(layers["status"], "unknown", "{source}");
        assert_eq!(layers["unresolved"], json!(["cross_app"]), "{source}");
    }
    // Per-app counts follow the source's app.
    let apps: BTreeMap<&str, &Value> = data["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| (app["name"].as_str().unwrap(), &app["counts"]))
        .collect();
    assert_eq!(apps["third"]["deviates"], 1);
    assert_eq!(apps["main"]["deviates"], 1);
}

/// A listener layer of Rust files that call each other.
fn listeners() -> Snapshot {
    snapshot(&[
        ("src/lib.rs", "pub mod listeners; pub mod handlers;"),
        (
            "src/listeners/mod.rs",
            "pub mod a; pub mod b; pub mod c; pub mod d; pub mod e;",
        ),
        // A free function calls another listener file, and a helper of its own.
        (
            "src/listeners/a.rs",
            "pub fn handle() { super::b::run(); helper(); }\nfn helper() {}\n",
        ),
        ("src/listeners/b.rs", "pub struct Event;\npub fn run() {}\n"),
        // Only an import and a type.
        (
            "src/listeners/c.rs",
            "use super::b::Event;\npub fn typed(_e: Event) {}\n",
        ),
        // A function passed as a value, never called.
        (
            "src/listeners/d.rs",
            "pub fn pass() -> fn() { super::b::run }\n",
        ),
        // A call in test code.
        (
            "src/listeners/e.rs",
            "pub fn e() {}\n#[cfg(test)]\nmod tests {\n    fn t() { super::super::b::run(); }\n}\n",
        ),
        ("src/handlers/mod.rs", "pub mod h;"),
        (
            "src/handlers/h.rs",
            "pub fn h() { crate::listeners::b::run(); }\n",
        ),
    ])
}

const LISTENERS: &str = "version=1\n[layers.listeners]\norder=2\npaths=['src/listeners/**']\n[layers.handlers]\norder=1\npaths=['src/handlers/**','src/lib.rs']\n";

#[test]
fn within_forbids_judged_calls_between_files_of_one_layer() {
    let data = check(
        &format!(
            "{LISTENERS}[[access_rules]]\nid='quiet'\nselect=[{{layer='listeners'}}]\nwithin='forbid_calls'\n"
        ),
        &listeners(),
    );
    // Only a.rs calls b.rs: the import- and type-only edge from c.rs, the function passed as
    // a value from d.rs and a.rs's own helper are no instance. No mode judges handlers.
    assert_eq!(
        rows(&data, "instances", "quiet"),
        owned(&[("src/listeners/a.rs", "src/listeners/b.rs", "deviates")])
    );
    let a = row(&data, "quiet", "src/listeners/a.rs", "src/listeners/b.rs");
    assert_eq!(a["referenceCount"], 1);
    assert_eq!(
        a["kindCounts"],
        json!({"call":1,"type":0,"import":0,"reference":0})
    );
    let evidence = a["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0]["relationKind"], "call");
    assert_eq!(evidence[0]["spelling"], "super::b::run");
    assert_eq!(
        rows(&data, "testOnly", "quiet"),
        owned(&[("src/listeners/e.rs", "src/listeners/b.rs", "deviates")])
    );
    // The edges from c.rs and d.rs exist, and their `$layers` rows conform.
    for source in ["src/listeners/c.rs", "src/listeners/d.rs"] {
        assert_eq!(
            row(&data, "$layers", source, "src/listeners/b.rs")["status"],
            "conforms"
        );
    }
}

#[test]
fn declaration_groups_count_only_calls_judged_by_within() {
    let path = "src/listeners/a.rs";
    let source = format!(
        "use super::b::Event;\npub fn handle(_: Event) {{ {} }}\n\
         #[cfg(feature=\"test-fixture\")]\npub fn fixture() {{ super::b::run(); }}",
        "super::b::run();".repeat(65)
    );
    let shot = snapshot(&[
        ("src/lib.rs", "pub mod listeners;"),
        ("src/listeners/mod.rs", "pub mod a; pub mod b;"),
        (path, &source),
        ("src/listeners/b.rs", "pub struct Event; pub fn run() {}"),
    ]);
    let config = parse(&format!(
        "test_features=['test-fixture']\n{LISTENERS}[[access_rules]]\n\
         id='quiet'\nselect=[{{layer='listeners'}}]\nwithin='forbid_calls'\n"
    ))
    .unwrap();
    let refs = project_for_rules_with_groups(
        &[&config],
        &shot,
        &[],
        None,
        None,
        config.test_features(),
        5,
        Some(path),
        &mut || Ok(()),
    )
    .unwrap();
    let plain = evaluate(&config, &shot, &refs, &[], &mut || Ok(())).unwrap();
    let expected = row(&plain, "quiet", path, "src/listeners/b.rs");
    let args =
        json!({"rule":"quiet","target":expected["target"],"destination":expected["destination"]});
    let doc = shot.documents.iter().find(|doc| doc.key.path == path);
    let mut grouping = ExplanationGroups::new(&args, doc, 100_000);
    let grouped =
        evaluate_with_groups(&config, &shot, &refs, &[], &mut grouping, &mut || Ok(())).unwrap();
    assert_eq!(grouped, plain);
    let explained = grouping.explain(grouped, None, &mut || Ok(())).unwrap();
    for (field, name, total) in [("instances", "handle", 65), ("testOnly", "fixture", 1)] {
        let row = &explained[field][0];
        let summary = &row["declarationGroups"];
        assert_eq!(summary["referenceCount"], row["referenceCount"]);
        assert_eq!(summary["referenceCount"], total);
        assert_eq!(summary["totalGroups"], 1);
        assert_eq!(summary["groups"][0]["declaration"]["name"], name);
        assert_eq!(summary["groups"][0]["kindCounts"]["call"], total);
    }
}

#[test]
fn a_two_layer_select_routes_within_and_between_layers() {
    let data = check(
        &format!(
            "{LISTENERS}[[access_rules]]\nid='both'\nselect=[{{layer='listeners'}},{{layer='handlers'}}]\nwithin='forbid_calls'\nforbid_from=['src/handlers/**']\n"
        ),
        &listeners(),
    );
    let both = rows(&data, "instances", "both");
    // Within listeners: `within`. From handlers into listeners: the mode.
    assert!(both.contains(&(
        "src/listeners/a.rs".into(),
        "src/listeners/b.rs".into(),
        "deviates".into()
    )));
    assert!(both.contains(&(
        "src/handlers/h.rs".into(),
        "src/listeners/b.rs".into(),
        "deviates".into()
    )));
    // The edges within listeners with no call are judged by neither.
    assert!(
        !both
            .iter()
            .any(|(source, _, _)| source == "src/listeners/c.rs")
    );
}

#[test]
fn an_access_file_pair_exception_is_shown_and_excluded() {
    let data = check(
        &format!(
            "{LISTENERS}[[access_rules]]\nid='quiet'\nselect=[{{layer='listeners'}}]\nwithin='forbid_calls'\n[[exceptions]]\nrule='quiet'\ntarget={{language='rust',path='src/listeners/a.rs'}}\ndestination={{language='rust',path='src/listeners/b.rs'}}\nreason='Reviewed: the dispatcher.'\n"
        ),
        &listeners(),
    );
    let a = row(&data, "quiet", "src/listeners/a.rs", "src/listeners/b.rs");
    assert_eq!(a["status"], "deviates");
    assert_eq!(a["excepted"], true);
    assert_eq!(a["exceptionReason"], "Reviewed: the dispatcher.");
    assert_eq!(data["counts"]["deviates"], 0);
    assert_eq!(data["counts"]["excepted"], 1);
    // Explain shows it with its destination.
    let explained = explain(
        data.clone(),
        "quiet",
        &a["target"],
        Some(&a["destination"]),
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(explained["instances"].as_array().unwrap().len(), 1);
    assert_eq!(explained["instances"][0]["excepted"], true);
}

#[test]
fn an_unclassified_projection_is_refused_for_within() {
    let snapshot = listeners();
    let config = parse(&format!(
        "{LISTENERS}[[access_rules]]\nid='quiet'\nselect=[{{layer='listeners'}}]\nwithin='forbid_calls'\n"
    ))
    .unwrap();
    let refs = crate::references::project(&snapshot, &[], 5, &mut || Ok(())).unwrap();
    let error = evaluate(&config, &snapshot, &refs, &[], &mut || Ok(())).unwrap_err();
    assert!(
        error.to_string().starts_with("store_unavailable"),
        "{error}"
    );
}

#[test]
fn the_rules_diff_sees_access_rule_changes() {
    use super::diff::{DiffSide, SemanticStanding};
    let text = format!(
        "{LISTENERS}[[access_rules]]\nid='quiet'\nselect=[{{layer='listeners'}}]\nwithin='forbid_calls'\n"
    );
    let base = check(&text, &listeners());
    // A later revision adds a listener call from c.rs, and changes every SID of a.rs.
    let mut files: Vec<(&str, &str)> = vec![
        ("src/lib.rs", "pub mod listeners; pub mod handlers;"),
        (
            "src/listeners/mod.rs",
            "pub mod a; pub mod b; pub mod c; pub mod d; pub mod e;",
        ),
        (
            "src/listeners/a.rs",
            "// moved down\npub fn handle() { super::b::run(); helper(); }\nfn helper() {}\n",
        ),
        ("src/listeners/b.rs", "pub struct Event;\npub fn run() {}\n"),
        (
            "src/listeners/c.rs",
            "use super::b::Event;\npub fn typed(_e: Event) { super::b::run(); }\n",
        ),
        (
            "src/listeners/d.rs",
            "pub fn pass() -> fn() { super::b::run }\n",
        ),
        ("src/listeners/e.rs", "pub fn e() {}\n"),
    ];
    files.push(("src/handlers/mod.rs", "pub mod h;"));
    files.push(("src/handlers/h.rs", "pub fn h() {}\n"));
    let head = check(&text, &snapshot(&files));
    let standing: BTreeMap<_, _> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|name| {
            (
                ("rust".to_owned(), format!("src/listeners/{name}.rs")),
                SemanticStanding::None,
            )
        })
        .collect();
    let diff = super::diff(
        DiffSide {
            check: &base,
            standing: &standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        DiffSide {
            check: &head,
            standing: &standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        &mut || Ok(()),
    )
    .unwrap();
    let new: Vec<_> = diff["new"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["rule"].clone(), row["source"]["path"].clone()))
        .collect();
    assert_eq!(
        new,
        vec![(json!("quiet"), json!("src/listeners/c.rs"))],
        "{diff}"
    );
    // a.rs's pair is the same pair at both revisions.
    let unchanged: Vec<_> = diff["unchanged"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["rule"].clone(), row["source"]["path"].clone()))
        .collect();
    assert!(
        unchanged.contains(&(json!("quiet"), json!("src/listeners/a.rs"))),
        "{diff}"
    );
}
