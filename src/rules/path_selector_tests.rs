//! #1270: module and item paths in access rules. Each resolver form, the named reasons a path
//! stays unknown with, exact counts past sampling, and validation.
use super::access_tests::{check, invalid, line_of, owned, row, rows, snapshot};
use super::*;
use crate::references::Snapshot;
use crate::references::item_path::{THROUGH_GLOB, THROUGH_MACRO, THROUGH_REEXPORT};

/// Layers named as in the issue's example. `src/domain/**` is the protected core.
const LAYERS: &str = "version=1\n[layers.core]\norder=3\npaths=['src/domain/**']\n[layers.ports]\norder=2\npaths=['src/ports/**']\n[layers.model]\norder=4\npaths=['src/model/**']\n[layers.adapters]\norder=1\npaths=['src/adapters/**','src/lib.rs']\n";

/// The issue's `core-does-no-io` rule, for `std` alone (no manifest declares `tokio` here).
const NO_IO: &str = r#"[[access_rules]]
id = "core-does-no-io"
select = [
  { language = "rust", package = "std", stdlib = true, path = ["fs"] },
  { language = "rust", package = "std", stdlib = true, path = ["process"] },
  { language = "rust", package = "std", stdlib = true, path = ["net"] },
]
forbid_from = ["core", "ports", "model"]
"#;
const RULE: &str = "core-does-no-io";

/// A crate whose core layer holds each of `files` as a module, with `extra` files beside.
fn crate_with(files: &[(&str, &str)], extra: &[(&str, &str)]) -> Snapshot {
    let modules: String = files
        .iter()
        .map(|(name, _)| format!("pub mod {name};\n"))
        .collect();
    let mut all: Vec<(String, String)> = vec![
        (
            "src/lib.rs".into(),
            "pub mod domain;\npub mod adapters;\n".into(),
        ),
        ("src/domain/mod.rs".into(), modules),
    ];
    all.extend(
        files
            .iter()
            .map(|(name, text)| (format!("src/domain/{name}.rs"), (*text).to_owned())),
    );
    if !extra.iter().any(|(path, _)| *path == "src/adapters/mod.rs") {
        all.push(("src/adapters/mod.rs".into(), String::new()));
    }
    all.extend(
        extra
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned())),
    );
    let borrowed: Vec<(&str, &str)> = all
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    snapshot(&borrowed)
}

fn no_io(snapshot: &Snapshot) -> Value {
    check(&format!("{LAYERS}{NO_IO}"), snapshot)
}

/// The (line, spelling) of each evidence site of `row`, sorted.
fn sites(row: &Value) -> Vec<(u64, String)> {
    let mut found: Vec<_> = row["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| {
            (
                site["lines"]["start"].as_u64().unwrap(),
                site["spelling"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    found.sort();
    found
}

/// The 1-based line of the first `needle` in `text`.
fn line(text: &str, needle: &str) -> u64 {
    (text[..text.find(needle).unwrap()].matches('\n').count() + 1) as u64
}

/// The one deviating instance of `NO_IO` from the core file `name`: its sites.
fn deviation(text: &str) -> Vec<(u64, String)> {
    let data = no_io(&crate_with(&[("io", text)], &[]));
    let found = row(&data, RULE, "src/domain/io.rs", "std");
    assert_eq!(found["status"], "deviates", "{data}");
    assert_eq!(found["unresolved"], json!([]), "{data}");
    assert_eq!(
        found["referenceCount"].as_u64().unwrap(),
        found["evidence"].as_array().unwrap().len() as u64
    );
    sites(found)
}

/// The reason the one unresolved site spelled `spelling` in `path` has, as the references read
/// gives it.
fn reason(snapshot: &Snapshot, path: &str, spelling: &str) -> String {
    let data = crate::references::project(snapshot, &[], 5, &mut || Ok(()))
        .unwrap()
        .data;
    let found: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == path && row["site"]["spelling"] == spelling)
        .map(|row| row["reason"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(found.len(), 1, "{spelling} in {path}: {data}");
    found[0].clone()
}

#[test]
fn an_import_and_a_use_through_it_deviate() {
    let text = "use std::fs;\npub fn f() {\n    let _ = fs::read(\"x\");\n}\n";
    assert_eq!(
        deviation(text),
        vec![(1, "std::fs".into()), (3, "fs::read".into())]
    );
}

#[test]
fn an_absolute_import_and_a_use_through_it_deviate() {
    let text = "use ::std::fs;\npub fn f(p: &str) {\n    fs::read(p);\n}\n";
    assert_eq!(
        deviation(text),
        vec![(1, "::std::fs".into()), (3, "fs::read".into())]
    );
}

#[test]
fn an_absolute_crate_alias_reaches_its_paths() {
    let text = "use ::std as s;\npub fn f() {\n    s::net::TcpListener::bind(\"x\");\n}\n";
    assert_eq!(
        deviation(text),
        vec![(3, "s::net::TcpListener::bind".into())]
    );
}

#[test]
fn a_use_list_leaf_deviates_alone() {
    // `io` is std's too, but no selected path names it.
    let text = "use std::{io, fs};\npub fn f() -> io::Result<Vec<u8>> {\n    fs::read(\"x\")\n}\n";
    assert_eq!(
        deviation(text),
        vec![(1, "fs".into()), (3, "fs::read".into())]
    );
}

#[test]
fn a_raw_identifier_segment_deviates() {
    let text = "pub fn f() {\n    let _ = std::r#fs::read(\"x\");\n}\n";
    assert_eq!(deviation(text), vec![(2, "std::r#fs::read".into())]);
}

#[test]
fn a_leading_double_colon_path_deviates() {
    let text = "pub fn f() {\n    let _ = ::std::fs::read_to_string(\"x\");\n}\n";
    assert_eq!(
        deviation(text),
        vec![(2, "::std::fs::read_to_string".into())]
    );
}

#[test]
fn an_item_alias_and_a_use_through_it_deviate() {
    let text =
        "use std::process::Command as Cmd;\npub fn f() {\n    let _ = Cmd::new(\"ls\");\n}\n";
    assert_eq!(
        deviation(text),
        vec![
            (1, "std::process::Command as Cmd".into()),
            (3, "Cmd::new".into())
        ]
    );
}

#[test]
fn a_crate_root_alias_reaches_its_paths() {
    // `use std as s;` names the root, under no selected path.
    let text = "use std as s;\npub fn f() {\n    let _ = s::net::TcpListener::bind(\"x\");\n}\n";
    assert_eq!(
        deviation(text),
        vec![(3, "s::net::TcpListener::bind".into())]
    );
}

#[test]
fn an_import_through_an_alias_deviates() {
    let text = "use std as s;\nuse s::net;\npub fn f() {\n    let _ = net::TcpStream::connect(\"x\");\n}\n";
    assert_eq!(
        deviation(text),
        vec![(2, "s::net".into()), (4, "net::TcpStream::connect".into())]
    );
}

#[test]
fn aliases_are_followed_for_four_imports_and_no_more() {
    let chain = "use std as a;\nuse a as b;\nuse b as c;\nuse c as d;\n";
    let four = format!("{chain}pub fn f() {{\n    let _ = d::fs::read(\"x\");\n}}\n");
    assert_eq!(deviation(&four), vec![(6, "d::fs::read".into())]);
    let five = format!("{chain}use d as e;\npub fn f() {{\n    let _ = e::fs::read(\"x\");\n}}\n");
    let snapshot = crate_with(&[("io", &five)], &[]);
    let data = no_io(&snapshot);
    assert!(rows(&data, "instances", RULE).is_empty(), "{data}");
    assert_eq!(
        reason(&snapshot, "src/domain/io.rs", "e::fs::read"),
        "rust_export_name_set_unknown"
    );
}

#[test]
fn a_glob_of_a_parent_stays_unknown_with_its_reason() {
    // Acceptance 2: the glob may bring `fs` in, so neither site is assumed to match or not.
    let text = "use std::*;\npub fn f() {\n    let _ = fs::read(\"x\");\n}\n";
    let snapshot = crate_with(&[("io", text)], &[]);
    let data = no_io(&snapshot);
    let found = row(&data, RULE, "src/domain/io.rs", "std");
    assert_eq!(found["status"], "unknown", "{data}");
    assert_eq!(found["unresolved"], json!([THROUGH_GLOB]));
    assert_eq!(found["referenceCount"], 1);
    assert_eq!(sites(found), vec![(1, "std::*".into())]);
    assert_eq!(
        reason(&snapshot, "src/domain/io.rs", "fs::read"),
        THROUGH_GLOB
    );
    // A glob of a selected path itself is a use of it.
    assert_eq!(
        deviation("use std::fs::*;\npub fn f() {\n    let _ = read(\"x\");\n}\n"),
        vec![(1, "std::fs::*".into())]
    );
}

#[test]
fn a_proved_match_wins_over_a_glob_in_the_same_instance() {
    let text = "use std::*;\npub fn f() {\n    let _ = std::fs::read(\"x\");\n}\n";
    let data = no_io(&crate_with(&[("io", text)], &[]));
    let found = row(&data, RULE, "src/domain/io.rs", "std");
    assert_eq!(found["status"], "deviates");
    // The uncertainty stays in the details.
    assert_eq!(found["unresolved"], json!([THROUGH_GLOB]));
    assert_eq!(found["referenceCount"], 1);
    assert_eq!(sites(found), vec![(3, "std::fs::read".into())]);
}

#[test]
fn a_reexport_stays_unknown_with_its_reason() {
    let text = "use crate::adapters::platform::fs;\npub fn f() {\n    let _ = crate::adapters::platform::fs::read(\"x\");\n    let _ = fs::read(\"y\");\n}\n";
    let snapshot = crate_with(
        &[("io", text)],
        &[
            ("src/adapters/mod.rs", "pub mod platform;\n"),
            ("src/adapters/platform.rs", "pub use std::fs;\n"),
        ],
    );
    let data = no_io(&snapshot);
    assert!(
        rows(&data, "instances", RULE)
            .iter()
            .all(|(source, _, _)| source != "src/domain/io.rs"),
        "{data}"
    );
    for spelling in [
        "crate::adapters::platform::fs",
        "crate::adapters::platform::fs::read",
        "fs::read",
    ] {
        assert_eq!(
            reason(&snapshot, "src/domain/io.rs", spelling),
            THROUGH_REEXPORT,
            "{spelling}"
        );
    }
    // The re-exporting adapter itself uses `std::fs`, and may.
    assert_eq!(
        row(&data, RULE, "src/adapters/platform.rs", "std")["status"],
        "conforms"
    );
}

#[test]
fn an_absolute_named_reexport_stays_unknown_with_its_reason() {
    let snapshot = crate_with(
        &[(
            "io",
            "pub fn f() { crate::adapters::platform::io::read(\"x\"); }",
        )],
        &[
            (
                "Cargo.toml",
                "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
            ),
            ("src/adapters/mod.rs", "pub mod platform;\n"),
            (
                "src/adapters/platform.rs",
                "mod std {} pub use ::std::fs as io;\n",
            ),
        ],
    );
    assert_eq!(
        reason(
            &snapshot,
            "src/domain/io.rs",
            "crate::adapters::platform::io::read",
        ),
        THROUGH_REEXPORT
    );
}

/// #1512 review: a re-export through an alias of a package path, and a `pub` glob through a
/// crate-root alias (of the root or of a module below it), stay unknown with the re-export
/// reason, never a generic one.
#[test]
fn a_reexport_through_an_alias_or_a_glob_stays_unknown_with_its_reason() {
    for (platform, spelling) in [
        (
            "use std::fs as disk;\npub use disk as io;\n",
            "crate::adapters::platform::io::read",
        ),
        (
            "use std as s;\npub use s::*;\n",
            "crate::adapters::platform::fs::read",
        ),
        (
            "use std as s;\npub use s::fs::*;\n",
            "crate::adapters::platform::read",
        ),
    ] {
        let text = format!("pub fn f() {{\n    let _ = {spelling}(\"x\");\n}}\n");
        let snapshot = crate_with(
            &[("io", &text)],
            &[
                ("src/adapters/mod.rs", "pub mod platform;\n"),
                ("src/adapters/platform.rs", platform),
            ],
        );
        let data = no_io(&snapshot);
        assert!(
            rows(&data, "instances", RULE)
                .iter()
                .all(|(source, _, _)| source != "src/domain/io.rs"),
            "{platform}: {data}"
        );
        assert_eq!(
            reason(&snapshot, "src/domain/io.rs", spelling),
            THROUGH_REEXPORT,
            "{platform}"
        );
    }
}

#[test]
fn a_macro_scope_stays_unknown_with_its_reason() {
    let text = "use std::fs;\npub fn f() {\n    unknown_macro!();\n    let _ = fs::read(\"x\");\n}\npub fn g() {\n    unknown_macro!();\n    let _ = std::fs::read(\"y\");\n}\n";
    let snapshot = crate_with(&[("io", text)], &[]);
    let data = no_io(&snapshot);
    assert_eq!(
        reason(&snapshot, "src/domain/io.rs", "fs::read"),
        THROUGH_MACRO
    );
    assert_eq!(
        reason(&snapshot, "src/domain/io.rs", "std::fs::read"),
        THROUGH_MACRO
    );
    // The import, in a scope no macro touches, still deviates.
    let found = row(&data, RULE, "src/domain/io.rs", "std");
    assert_eq!(found["status"], "deviates");
    assert_eq!(sites(found), vec![(1, "std::fs".into())]);
}

#[test]
fn comments_strings_and_test_items_are_not_production_sites() {
    // Acceptance 3.
    let text = "// std::fs::read(\"comment\");\npub fn f() -> &'static str {\n    \"std::fs::read\"\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        let _ = std::fs::read(\"x\");\n    }\n}\n";
    let data = no_io(&crate_with(&[("io", text)], &[]));
    assert!(rows(&data, "instances", RULE).is_empty(), "{data}");
    assert_eq!(
        rows(&data, "testOnly", RULE),
        owned(&[("src/domain/io.rs", "std", "deviates")])
    );
    let test = data["testOnly"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == RULE)
        .unwrap();
    assert_eq!(test["unresolved"], json!(["test_only"]));
    assert_eq!(sites(test), vec![(9, "std::fs::read".into())]);
}

#[test]
fn a_path_matches_whole_segments_only() {
    // Acceptance 4, with `std`'s own paths: a sibling item and a sibling module never match.
    let text = "pub fn f() {\n    let _ = std::net::UdpSocket::bind(\"x\");\n    let _ = std::sync::Mutex::new(1);\n    let _ = std::netx::y();\n}\n";
    let snapshot = crate_with(&[("io", text)], &[]);
    let rule = |paths: &str| {
        format!("{LAYERS}[[access_rules]]\nid='r'\nselect=[{paths}]\nforbid_from=['core']\n")
    };
    let listener = check(
        &rule("{language='rust',package='std',stdlib=true,path=['net','TcpListener']}"),
        &snapshot,
    );
    assert!(rows(&listener, "instances", "r").is_empty(), "{listener}");
    let net = check(
        &rule("{language='rust',package='std',stdlib=true,path=['net']}"),
        &snapshot,
    );
    let found = row(&net, "r", "src/domain/io.rs", "std");
    assert_eq!(sites(found), vec![(2, "std::net::UdpSocket::bind".into())]);
    // A raw segment in the rule is the plain one.
    let raw = check(
        &rule("{language='rust',package='std',stdlib=true,path=['r#net']}"),
        &snapshot,
    );
    assert_eq!(
        row(&raw, "r", "src/domain/io.rs", "std")["referenceCount"],
        1
    );
}

#[test]
fn non_matching_sites_emit_nothing_and_allowed_sources_conform() {
    let quiet = "pub fn f() {\n    let _ = std::mem::size_of::<u8>();\n}\n";
    let adapter = "pub fn g() {\n    let _ = std::fs::read(\"x\");\n}\n";
    let data = no_io(&crate_with(
        &[("quiet", quiet)],
        &[
            ("src/adapters/mod.rs", "pub mod disk;\n"),
            ("src/adapters/disk.rs", adapter),
        ],
    ));
    assert_eq!(
        rows(&data, "instances", RULE),
        owned(&[("src/adapters/disk.rs", "std", "conforms")])
    );
}

#[test]
fn a_whole_package_selector_wins_over_its_paths() {
    let text = "pub fn f() {\n    let _ = std::mem::size_of::<u8>();\n    let _ = std::fs::read(\"x\");\n}\n";
    let data = check(
        &format!(
            "{LAYERS}[[access_rules]]\nid='r'\nselect=[{{language='rust',package='std',stdlib=true,path=['fs']}},{{language='rust',package='std',stdlib=true}}]\nforbid_from=['core']\n"
        ),
        &crate_with(&[("io", text)], &[]),
    );
    assert_eq!(
        row(&data, "r", "src/domain/io.rs", "std")["referenceCount"],
        2
    );
}

#[test]
fn per_path_counts_are_exact_past_the_sample() {
    // More `io` calls than a revision's core samples come first, so every `fs` site is kept
    // only as a witness of its path.
    let mut text = String::from("pub fn f() {\n");
    for _ in 0..55 {
        text.push_str("    let _ = std::io::stdin();\n");
    }
    for _ in 0..7 {
        text.push_str("    let _ = std::fs::remove_file(\"x\");\n");
    }
    for _ in 0..3 {
        text.push_str("    let _ = std::process::id();\n");
    }
    text.push_str("}\n");
    let data = no_io(&crate_with(&[("io", &text)], &[]));
    let found = row(&data, RULE, "src/domain/io.rs", "std");
    assert_eq!(found["referenceCount"], 10, "{found}");
    assert_eq!(found["kindCounts"]["call"], 10);
    // The first five in site order, all of them `fs` calls.
    let first = line(&text, "std::fs::remove_file");
    assert_eq!(
        sites(found),
        (first..first + 5)
            .map(|line| (line, "std::fs::remove_file".to_owned()))
            .collect::<Vec<_>>()
    );
    // The edge itself counts every site.
    assert_eq!(
        row(&data, "$layers", "src/domain/io.rs", "std")["referenceCount"],
        65
    );
}

#[test]
fn declaration_groups_follow_the_winning_path_class() {
    let path = "src/domain/io.rs";
    let glob = "use std::*;\n";
    let matched = format!(
        "{glob}pub fn unrelated() {{ std::io::stdin(); }}\npub fn read() {{ {} }}\n",
        "std::fs::read(\"x\");".repeat(65)
    );
    let config = parse(&format!("{LAYERS}{NO_IO}")).unwrap();
    for (text, status, owner, kind, total) in [
        (glob, "unknown", Value::Null, "import", 1),
        (matched.as_str(), "deviates", json!("read"), "call", 65),
    ] {
        let shot = crate_with(&[("io", text)], &[]);
        let refs = project_for_rules_with_groups(
            &[&config],
            &shot,
            &[],
            None,
            None,
            &[],
            5,
            Some(path),
            &mut || Ok(()),
        )
        .unwrap();
        let plain = evaluate(&config, &shot, &refs, &[], &mut || Ok(())).unwrap();
        let expected = row(&plain, RULE, path, "std");
        let args =
            json!({"rule":RULE,"target":expected["target"],"destination":expected["destination"]});
        let doc = shot.documents.iter().find(|doc| doc.key.path == path);
        let mut grouping = ExplanationGroups::new(&args, doc, 100_000);
        let grouped =
            evaluate_with_groups(&config, &shot, &refs, &[], &mut grouping, &mut || Ok(()))
                .unwrap();
        assert_eq!(grouped, plain);
        let explained = grouping.explain(grouped, None, &mut || Ok(())).unwrap();
        let row = &explained["instances"][0];
        assert_eq!(row["status"], status);
        assert_eq!(row["referenceCount"], total);
        let summary = &row["declarationGroups"];
        assert_eq!(summary["referenceCount"], total);
        assert_eq!(summary["totalGroups"], 1);
        assert_eq!(summary["groups"][0]["declaration"]["name"], owner);
        assert_eq!(summary["groups"][0]["referenceCount"], total);
        assert_eq!(summary["groups"][0]["kindCounts"][kind], total);
    }
}

#[test]
fn each_invalid_path_fails_at_its_key() {
    let rule = |select: &str, mode: &str| {
        format!("{LAYERS}[[access_rules]]\nid='a'\nselect=[{select}]\n{mode}\n")
    };
    let forbid = "forbid_from=['core']";
    let rust = "language='rust',package='std',stdlib=true";
    // Each case: the rules text and the text the error is located at.
    for (text, at) in [
        (rule(&format!("{{{rust},path=[]}}"), forbid), "[]}"),
        (
            rule(&format!("{{{rust},path=['fs','1x']}}"), forbid),
            "'1x'",
        ),
        (
            rule(&format!("{{{rust},path=['fs::read']}}"), forbid),
            "'fs::read'",
        ),
        (rule(&format!("{{{rust},path=['self']}}"), forbid), "'self'"),
        (
            rule(
                "{language='typescript',package='left-pad',stdlib=false,path=['x']}",
                forbid,
            ),
            "['x']",
        ),
        (
            rule(
                "{language='typescript',npm_scope='@x',stdlib=false,path=['x']}",
                forbid,
            ),
            "['x']",
        ),
        (rule("{layer='model',path=['x']}", forbid), "['x']"),
        (
            rule(
                "{resource='endpoint',path_template='/api/x',path=['x']}",
                forbid,
            ),
            "['x']",
        ),
        (
            rule(
                "{language='rust',package='serde',stdlib=false,path=['de']}",
                "declare_only_in=['app']",
            ),
            "['de']",
        ),
    ] {
        let error = parse(&text).err().expect("invalid rules");
        let d = diagnostic(&error).unwrap();
        assert_eq!(d["kind"], "selector", "{text}");
        assert_eq!(
            d["range"]["start"].as_u64().unwrap() as usize,
            text.find(at).unwrap(),
            "{text}"
        );
    }
    // `path` is not a key of `deny` or of a layer's `external`.
    for text in [
        "version=1\n[external_policy]\ndeny=[{language='rust',package='std',stdlib=true,path=['fs']}]\n",
        "version=1\n[layers.a]\nshared=true\nexternal=[{language='rust',package='std',stdlib=true,path=['fs']}]\n",
    ] {
        let (kind, at) = invalid(text);
        assert_eq!(kind, "schema", "{text}");
        assert_eq!(at, line_of(text, "path", "path"), "{text}");
    }
    // A path that is not a list of strings is a decode error.
    let text = rule(&format!("{{{rust},path='fs'}}"), forbid);
    assert_eq!(invalid(&text).0, "schema");
}

#[test]
fn a_unicode_identifier_segment_matches_its_site() {
    // #1512 review: `x` and a combining acute accent is one XID identifier, in a selected path
    // and in a site's path alike.
    let text =
        "pub fn f() {\n    let _ = std::fs::x\u{301}(\"x\");\n    let _ = std::fs::x(\"y\");\n}\n";
    let data = check(
        &format!(
            "{LAYERS}[[access_rules]]\nid='r'\nselect=[{{language='rust',package='std',stdlib=true,path=['fs','x\u{301}']}}]\nforbid_from=['core']\n"
        ),
        &crate_with(&[("io", text)], &[]),
    );
    let found = row(&data, "r", "src/domain/io.rs", "std");
    assert_eq!(
        sites(found),
        vec![(2, "std::fs::x\u{301}".into())],
        "{data}"
    );
}
