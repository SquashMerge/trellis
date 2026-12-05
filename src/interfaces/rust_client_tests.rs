//! #1274: Rust HTTP client calls (`reqwest`, `ureq`, `hyper`) as endpoint client sites, each
//! gated on its crate being a proved external package of the calling document's own crate.
use super::{CallRole, Extraction, bind_client_crates, extract, extract_keeping};
use crate::references::{DocumentInput, Snapshot, work::Work};
use std::sync::{Arc, atomic::AtomicBool};

/// `files` with no manifest.
fn bare(files: &[(&str, &str)]) -> Snapshot {
    bare_in(tempfile::tempdir().unwrap().path(), files)
}

/// `files`, written over what `root` already holds, with no manifest.
fn bare_in(root: &std::path::Path, files: &[(&str, &str)]) -> Snapshot {
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let identity = crate::store::topology::WorkspaceIdentity::discover(Some(root), root).unwrap();
    let (graph, native) = crate::indexer::index_workspace_with_native(
        &crate::indexer::IndexOptions::new(root.to_owned()),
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
                semantic: Default::default(),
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
                key,
                file,
            }
        })
        .collect();
    Snapshot {
        pin: crate::model::IndexPin {
            index_generation: uuid::Uuid::new_v4(),
            index_revision: 1,
        },
        documents,
        manifests: vec![],
        root_tsconfig: None,
        specifiers: Default::default(),
        evidence_gaps: Default::default(),
        unparsed: Default::default(),
    }
}

/// `files`, each crate a workspace member whose manifest binds every client crate.
fn bound(files: &[(&str, &str)]) -> Snapshot {
    let mut shot = bare(files);
    bind_client_crates(&mut shot);
    shot
}

/// `files` with these manifests, `(path, text)`.
fn with_manifests(files: &[(&str, &str)], manifests: &[(&str, &str)]) -> Snapshot {
    add_manifests(bare(files), manifests)
}

/// `shot` with these manifests too, `(path, text)`.
fn add_manifests(mut shot: Snapshot, manifests: &[(&str, &str)]) -> Snapshot {
    use sha2::Digest;
    let source_set = shot.documents[0].key.source_set_id.clone();
    for (path, text) in manifests {
        shot.manifests
            .push(crate::references::external::ManifestInput {
                source_set_id: source_set.clone(),
                native_revision_id: "native".into(),
                dependency_hash: "dependencies".into(),
                path: (*path).into(),
                content_hash: Some(hex::encode(sha2::Sha256::digest(text.as_bytes()))),
                bytes: Some(text.as_bytes().to_vec()),
            });
    }
    shot
}

fn run(shot: &Snapshot) -> Extraction {
    extract(
        shot,
        &[],
        &Default::default(),
        &mut Work::new(usize::MAX),
        &mut || Ok(()),
    )
    .unwrap()
}

/// Each production call as `METHOD path`, `?` for what is unreadable.
fn calls(found: &Extraction) -> Vec<String> {
    found
        .calls
        .iter()
        .map(|call| {
            format!(
                "{} {}",
                call.method.as_deref().unwrap_or("?"),
                call.path_template.as_deref().unwrap_or("?")
            )
        })
        .collect()
}

/// Each production call as `METHOD path -> route`, or `-> unresolved`.
fn outcomes(found: &Extraction) -> Vec<String> {
    calls(found)
        .into_iter()
        .zip(&found.matched)
        .map(|(call, matched)| match matched {
            Some(m) => {
                let route = &found.routes[m.route];
                format!("{call} -> {} {}", route.method, route.path_template)
            }
            None => format!("{call} -> unresolved"),
        })
        .collect()
}

const SERVER: &str = r#"
async fn item() {}
async fn create() {}
fn router() -> Router {
    Router::new()
        .route("/api/items/{id}", get(item))
        .route("/api/items", post(create))
}
fn main() {}
"#;

/// A client crate whose `lib.rs` holds `client`.
fn client(client: &str) -> Snapshot {
    bound(&[
        ("server/src/main.rs", SERVER),
        ("client/src/lib.rs", client),
    ])
}

/// Acceptance 1: a literal path from a crate with a proved `reqwest` binding is a client
/// site for the route it reaches.
#[test]
fn a_bound_reqwest_get_is_a_client_site_of_its_route() {
    let found = run(&client(
        "use reqwest::Client;\npub async fn load(client: &Client) { client.get(\"/api/items/42\").send().await; }\n",
    ));
    assert_eq!(
        outcomes(&found),
        ["GET /api/items/42 -> GET /api/items/{id}"]
    );
    assert_eq!(found.calls[0].document.path, "client/src/lib.rs");
}

/// Acceptance 2: `format!` with a literal template maps each substitution to `{}`; a
/// computed URL is unresolved.
#[test]
fn a_format_template_maps_to_the_route_and_a_computed_url_is_unresolved() {
    let found = run(&client(
        r#"use reqwest::Client;
pub async fn load(client: &Client, id: u32, url: String) {
    client.get(format!("/api/items/{}", id)).send().await;
    client.get(url).send().await;
}
"#,
    ));
    assert_eq!(
        outcomes(&found),
        [
            "GET /api/items/{} -> GET /api/items/{id}",
            "GET ? -> unresolved"
        ]
    );
}

/// The `[[centralize]]` rows a file with one rule gives `shot`, unknown rows included.
fn rule_rows(shot: &Snapshot) -> Vec<serde_json::Value> {
    let config = crate::rules::parse(
        "version = 1\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"file\"\n",
    )
    .unwrap();
    let refs =
        crate::rules::project_for_rules(&[&config], shot, &[], None, None, &[], 5, &mut || Ok(()))
            .unwrap();
    let data = crate::rules::evaluate(&config, shot, &refs, &[], &mut || Ok(())).unwrap();
    ["instances", "testOnly"]
        .iter()
        .flat_map(|field| data[field].as_array().cloned().unwrap_or_default())
        .filter(|row| row["rule"] == "one-owner")
        .collect()
}

/// Acceptance 4, as the owner ruled it (2026-12-03, rules only): without a proved identity a
/// call is no rule site, not even an unknown one, and #788 readers such as
/// `trellis_endpoints` still list it. The proof is the calling document's own crate binding
/// the package by its manifest (#1265), through a proved module chain, with nothing in the
/// document declaring the name.
#[test]
fn an_unbound_client_crate_gives_no_rule_site_but_still_lists() {
    let call = "use reqwest::Client;\npub async fn load(client: &Client) { client.get(\"/api/items/42\").send().await; }\n";
    let workspace = "[workspace]\nmembers = [\"client\"]\n";
    let package = "[package]\nname = \"client\"\nversion = \"0.1.0\"\n";
    let cases: Vec<(&str, Snapshot)> = vec![
        ("no manifest", bare(&[("client/src/lib.rs", call)])),
        (
            "no reqwest dependency",
            with_manifests(
                &[("client/src/lib.rs", call)],
                &[
                    ("Cargo.toml", workspace),
                    (
                        "client/Cargo.toml",
                        &format!("{package}[dependencies]\nureq = \"2\"\n"),
                    ),
                ],
            ),
        ),
        (
            "another package under the name",
            with_manifests(
                &[("client/src/lib.rs", call)],
                &[
                    ("Cargo.toml", workspace),
                    (
                        "client/Cargo.toml",
                        &format!(
                            "{package}[dependencies]\nreqwest = {{ package = \"fork\", version = \"1\" }}\n"
                        ),
                    ),
                ],
            ),
        ),
        (
            "not a workspace member",
            with_manifests(
                &[("client/src/lib.rs", call)],
                &[(
                    "client/Cargo.toml",
                    &format!("{package}[dependencies]\nreqwest = \"0.12\"\n"),
                )],
            ),
        ),
        (
            "no module chain",
            bound(&[
                ("client/src/lib.rs", "pub fn plain() {}\n"),
                ("client/src/orphan.rs", call),
            ]),
        ),
        (
            "a local module of the name",
            bound(&[(
                "client/src/lib.rs",
                "mod reqwest { pub fn get(_: &str) {} }\npub fn load() { reqwest::get(\"/api/items/42\"); }\n",
            )]),
        ),
    ];
    for (case, shot) in cases {
        let found = run(&shot);
        assert_eq!(calls(&found), ["GET /api/items/42"], "{case}");
        assert!(!found.calls[0].proved, "{case}");
        assert_eq!(rule_rows(&shot), Vec::<serde_json::Value>::new(), "{case}");
    }
    // The control: the same call in a bound crate is proved, through a module chain too, and
    // is a rule site: here an unknown one, since no route matches it.
    let shot = bound(&[
        ("client/src/lib.rs", "mod api;\n"),
        ("client/src/api.rs", call),
    ]);
    let found = run(&shot);
    assert_eq!(calls(&found), ["GET /api/items/42"]);
    assert!(found.calls[0].proved);
    let rows = rule_rows(&shot);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["target"]["path"], "client/src/api.rs");
    assert!(rows[0]["destination"].is_null());
}

/// #1274: `ureq` free functions and agents (ureq 2 and 3). A string method is read only when
/// it is exactly an uppercase method.
#[test]
fn ureq_calls_are_client_sites() {
    let found = run(&client(
        r#"use ureq::{Agent, AgentBuilder};
struct Api { agent: Agent }
impl Api {
    fn field(&self) { self.agent.post("/api/items").call(); }
}
pub fn calls(agent: &Agent, id: u32) {
    ureq::get("/api/items/1").call();
    ureq::post("/api/items").send_string("x");
    ureq::put("/put").call();
    ureq::delete("/delete").call();
    ureq::patch("/patch").call();
    ureq::head("/head").call();
    ureq::options("/options").call();
    ureq::trace("/trace").call();
    ureq::connect("/connect").call();
    ureq::request("PUT", "/request").call();
    ureq::request("put", "/lowercase").call();
    ureq::agent().get(&format!("/api/items/{id}")).call();
    Agent::new().delete("/new").call();
    Agent::new_with_defaults().get("/defaults").call();
    Agent::new_with_config(config()).get("/config").call();
    AgentBuilder::new().timeout(t()).build().head("/builder").call();
    agent.request("DELETE", "/typed").call();
    agent.get("/typed").clone();
    Agent::config_builder().build().new_agent().get("/unread").call();
    let untyped = ureq::agent();
    untyped.get("/untyped").call();
}
"#,
    ));
    assert_eq!(
        calls(&found),
        [
            "POST /api/items",
            "GET /api/items/1",
            "POST /api/items",
            "PUT /put",
            "DELETE /delete",
            "PATCH /patch",
            "HEAD /head",
            "OPTIONS /options",
            "? /trace",
            "? /connect",
            "PUT /request",
            "? /lowercase",
            "GET /api/items/{}",
            "DELETE /new",
            "GET /defaults",
            "GET /config",
            "HEAD /builder",
            "DELETE /typed",
            "GET /typed",
        ]
    );
    assert_eq!(
        &outcomes(&found)[..2],
        [
            "POST /api/items -> POST /api/items",
            "GET /api/items/1 -> GET /api/items/{id}"
        ]
    );
}

/// #1274: `hyper::Request` builder chains, read at the chain's outermost call. A bare
/// `builder()` is `GET`; a split builder, `http::Request` and anything not rooted at a proved
/// `hyper::Request` are not read.
#[test]
fn hyper_request_builders_are_client_sites() {
    let found = run(&client(
        r#"use hyper::{Method, Request};
pub fn calls(id: u32, body: Body) -> Result<(), Error> {
    let a = Request::builder().method(Method::POST).uri("/api/items").body(body)?;
    let b = Request::builder().uri(format!("http://localhost:8080/api/items/{}", id)).body(())?;
    let c = Request::get("/get").header("x", "y").body(()).unwrap();
    let d = hyper::Request::delete("/delete").body(());
    let e = Request::builder().method("PATCH").uri("/string").body(());
    let f = Request::builder().method(Method::from_bytes(b"GET").unwrap()).uri("/bytes").body(());
    let g = Request::trace("/trace").body(());
    let h = Request::connect("/connect").body(());
    let i = Request::get("/first").uri("/last").body(());
    let split = Request::builder();
    let j = split.uri("/split").body(());
    let k = http::Request::builder().uri("/http").body(());
    let l = Request::builder().method(Method::PUT).body(());
    Ok(())
}
"#,
    ));
    assert_eq!(
        calls(&found),
        [
            "POST /api/items",
            "GET /api/items/{}",
            "GET /get",
            "DELETE /delete",
            "PATCH /string",
            "? /bytes",
            "? /trace",
            "? /connect",
            "GET /last",
        ]
    );
    assert_eq!(
        &outcomes(&found)[..2],
        [
            "POST /api/items -> POST /api/items",
            "GET /api/items/{} -> GET /api/items/{id}"
        ]
    );
    // The site is the whole chain.
    let first = &found.calls[0];
    assert_eq!(first.lines.start, 3);
    assert!(first.range.end - first.range.start > "Request::builder()".len());
}

/// #1274: an absolute URL maps by its path; the host and query never count.
#[test]
fn an_absolute_url_maps_by_its_path() {
    let found = run(&client(
        r#"pub fn calls() {
    ureq::get("https://api.example.test/api/items/7?full=1").call();
    reqwest::blocking::get("http://localhost:8080/api/items");
}
"#,
    ));
    assert_eq!(
        outcomes(&found),
        [
            "GET /api/items/7 -> GET /api/items/{id}",
            "GET /api/items -> unresolved"
        ]
    );
}

/// #1274: a method argument is a literal `Method::X` (`TRACE` included, which #788 keeps
/// unreadable and rules read as `other_method`, #1273). `CONNECT`, `Method::from_bytes`,
/// `.parse()` and any other expression are unresolved.
#[test]
fn a_method_is_read_only_from_a_literal_method_path() {
    let found = run(&client(
        r#"use reqwest::{Client, Method};
pub fn calls(client: Client, verb: Method) {
    client.request(Method::POST, "/api/items");
    client.request(reqwest::Method::TRACE, "/trace");
    client.request(Method::CONNECT, "/connect");
    client.request(Method::from_bytes(b"GET").unwrap(), "/bytes");
    client.request("GET".parse().unwrap(), "/parse");
    client.request(verb, "/variable");
}
"#,
    ));
    assert_eq!(
        outcomes(&found),
        [
            "POST /api/items -> POST /api/items",
            "? /trace -> unresolved",
            "? /connect -> unresolved",
            "? /bytes -> unresolved",
            "? /parse -> unresolved",
            "? /variable -> unresolved",
        ]
    );
    let other: Vec<_> = found.calls.iter().map(|call| call.other_method).collect();
    assert_eq!(other[1], Some("TRACE"));
    assert!(
        other
            .iter()
            .enumerate()
            .all(|(at, method)| at == 1 || method.is_none())
    );
}

/// #1273/#1274: a test call of a bound crate, in a test file or a test module, goes to
/// `test_calls` when test calls are kept, and never to the production calls.
#[test]
fn a_test_call_goes_to_the_test_calls() {
    let call = "fn t(agent: ureq::Agent) { agent.get(\"/api/items/1\").call(); }\n";
    let shot = bound(&[
        ("server/src/main.rs", SERVER),
        (
            "client/src/lib.rs",
            &format!(
                "pub fn load() {{ ureq::get(\"/api/items\").call(); }}\n#[cfg(test)]\nmod lib_tests;\n#[cfg(test)]\nmod tests {{ {call} }}\n"
            ),
        ),
        ("client/src/lib_tests.rs", call),
    ]);
    let crates = super::rust_crates_for_tests(&shot);
    let extract = |keep| {
        extract_keeping(
            &shot,
            &[],
            &Default::default(),
            &crates,
            &mut Work::new(usize::MAX),
            None,
            None,
            keep,
            &mut || Ok(()),
        )
        .unwrap()
        .0
    };
    let (plain, kept) = (extract(false), extract(true));
    assert_eq!(calls(&plain), ["GET /api/items"]);
    assert_eq!(calls(&kept), ["GET /api/items"]);
    assert!(plain.test_calls.is_empty());
    let tests: Vec<_> = kept
        .test_calls
        .iter()
        .map(|call| (call.document.path.as_str(), call.role))
        .collect();
    assert_eq!(
        tests,
        [
            ("client/src/lib.rs", CallRole::Test),
            ("client/src/lib_tests.rs", CallRole::Test)
        ]
    );
    assert!(kept.test_matched.iter().all(Option::is_some));
}

/// The manifests of a workspace whose one member, `client`, has these `[package]` lines after
/// its name and these dependencies.
fn client_manifests(package: &str, dependencies: &str) -> [(&'static str, String); 2] {
    [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"client\"]\n".to_owned(),
        ),
        (
            "client/Cargo.toml",
            format!(
                "[package]\nname = \"client\"\nversion = \"0.1.0\"\n{package}[dependencies]\n{dependencies}"
            ),
        ),
    ]
}

/// The manifests as `with_manifests` takes them.
fn borrowed<'a>(manifests: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    manifests
        .iter()
        .map(|(path, text)| (*path, text.as_str()))
        .collect()
}

/// #1274 (PR #1509 review, supervisor ruling 2026-12-04): Trellis does not resolve Rust names
/// for the identity proof; it withholds the proof whenever a crate's manifest binds the
/// package but the call's path may still name something else. Each case is a recognized call
/// that `trellis_endpoints` still lists, is not proved, and gives no rule row, not even an
/// unknown one: wildcard imports at the top level and in a function (of a crate module and of
/// another crate), any glob whatever its path spells (a local `std` re-exporting another
/// crate, and the standard library itself), a raw-identifier module, grouped `self` imports,
/// a module of the name anywhere in the crate, and edition 2015 crates, where a `use` path
/// starts at the crate root.
#[test]
fn an_undecided_client_binding_gives_no_rule_site_but_still_lists() {
    let fake = "pub mod ureq { pub fn get(_: &str) {} }\n";
    let edition_2015 = client_manifests("", "ureq = \"2\"\n");
    let explicit_2015 = client_manifests("edition = \"2015\"\n", "ureq = \"2\"\n");
    let cases: Vec<(&str, Snapshot)> = vec![
        (
            "a top-level glob of a crate module (cross-file)",
            bound(&[
                (
                    "client/src/lib.rs",
                    "mod fake;\nuse fake::*;\npub fn load() { ureq::get(\"/api/items/42\"); }\n",
                ),
                ("client/src/fake.rs", fake),
            ]),
        ),
        (
            "a function-local glob of a crate module (cross-file)",
            bound(&[
                (
                    "client/src/lib.rs",
                    "mod fake;\npub fn load() {\n    use crate::fake::*;\n    ureq::get(\"/api/items/42\");\n}\n",
                ),
                ("client/src/fake.rs", fake),
            ]),
        ),
        (
            "a top-level glob of another crate",
            bound(&[(
                "client/src/lib.rs",
                "use sdk::*;\npub fn load() { ureq::get(\"/api/items/42\"); }\n",
            )]),
        ),
        (
            "a function-local glob of another crate",
            bound(&[(
                "client/src/lib.rs",
                "pub fn load() {\n    use sdk::prelude::*;\n    ureq::get(\"/api/items/42\");\n}\n",
            )]),
        ),
        (
            "a glob of a local `std` that re-exports another crate",
            bound(&[(
                "client/src/lib.rs",
                "mod inner {\n    mod std { pub use reexports::*; }\n    use std::*;\n    pub fn load() { ureq::get(\"/api/items/42\"); }\n}\n",
            )]),
        ),
        (
            "a glob into the standard library",
            bound(&[(
                "client/src/lib.rs",
                "use std::collections::*;\npub fn load() { ureq::get(\"/api/items/42\"); }\n",
            )]),
        ),
        (
            "a raw-identifier module of the name",
            bound(&[(
                "client/src/lib.rs",
                "mod r#ureq { pub fn get(_: &str) {} }\npub fn load() { ureq::get(\"/api/items/42\"); }\n",
            )]),
        ),
        (
            "a grouped self import of a crate module",
            bound(&[
                (
                    "client/src/lib.rs",
                    "mod fake;\nuse crate::fake::ureq::{self};\npub fn load() { ureq::get(\"/api/items/42\"); }\n",
                ),
                ("client/src/fake.rs", fake),
            ]),
        ),
        (
            "a grouped self import of another crate's module",
            bound(&[(
                "client/src/lib.rs",
                "use sdk::ureq::{self};\npub fn load() { ureq::get(\"/api/items/42\"); }\n",
            )]),
        ),
        (
            "a module of the name in another file of the crate",
            bound(&[
                ("client/src/lib.rs", "mod api;\nmod helpers;\n"),
                (
                    "client/src/api.rs",
                    "pub fn load() { ureq::get(\"/api/items/42\"); }\n",
                ),
                ("client/src/helpers.rs", fake),
            ]),
        ),
        (
            "edition 2015, a child's import of the root's module",
            with_manifests(
                &[
                    (
                        "client/src/lib.rs",
                        "mod ureq { pub struct Agent; impl Agent { pub fn get(&self, _: &str) {} } }\nmod child;\n",
                    ),
                    (
                        "client/src/child.rs",
                        "use ureq::Agent;\npub fn load(agent: Agent) { agent.get(\"/api/items/42\"); }\n",
                    ),
                ],
                &borrowed(&explicit_2015),
            ),
        ),
        (
            "edition 2015, nothing else of the name",
            with_manifests(
                &[(
                    "client/src/lib.rs",
                    "pub fn load() { ureq::get(\"/api/items/42\"); }\n",
                )],
                &borrowed(&edition_2015),
            ),
        ),
    ];
    for (case, shot) in cases {
        let found = run(&shot);
        assert_eq!(calls(&found), ["GET /api/items/42"], "{case}");
        assert!(!found.calls[0].proved, "{case}");
        assert_eq!(rule_rows(&shot), Vec::<serde_json::Value>::new(), "{case}");
    }
    // The control: the same call with nothing undecided is proved and a rule site, beside an
    // `extern crate` of the package itself and a test module's `use super::*`, whose test
    // call is proved too.
    let shot = bound(&[(
        "client/src/lib.rs",
        "extern crate ureq;\npub fn load() { ureq::get(\"/api/items/42\"); }\n#[cfg(test)]\nmod tests {\n    use super::*;\n    fn t() { ureq::get(\"/api/items/7\"); }\n}\n",
    )]);
    let found = extract_keeping(
        &shot,
        &[],
        &Default::default(),
        &super::rust_crates_for_tests(&shot),
        &mut Work::new(usize::MAX),
        None,
        None,
        true,
        &mut || Ok(()),
    )
    .unwrap()
    .0;
    assert_eq!(calls(&found), ["GET /api/items/42"]);
    assert!(found.calls[0].proved);
    assert_eq!(found.test_calls.len(), 1);
    assert!(found.test_calls[0].proved);
    let rows = rule_rows(&shot);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .all(|row| row["target"]["path"] == "client/src/lib.rs"),
        "{rows:?}"
    );
}

/// #1274 (PR #1509 review): the `interfaces:rust-calls:v2` digest covers what the proof reads,
/// crate-wide. A kept extraction whose only change is a manifest's edition or dependency, the
/// module chain, or another file of the crate that now declares the name, equals a fresh
/// extraction, and the call's proof changes with it.
#[test]
fn a_kept_extraction_rereads_a_changed_proof_input() {
    let call = "pub fn load() { ureq::get(\"/api/items/42\"); }\n";
    let files = [
        ("client/src/lib.rs", "mod api;\nmod helpers;\n"),
        ("client/src/api.rs", call),
        ("client/src/helpers.rs", "pub fn plain() {}\n"),
    ];
    let modern = client_manifests("edition = \"2021\"\n", "ureq = \"2\"\n");
    let versions = |shot: &Snapshot| -> Vec<String> {
        shot.documents
            .iter()
            .map(|doc| doc.file.hash.clone())
            .collect()
    };
    let keeping = |shot: &Snapshot, kept: Option<&super::KeptInterfaces>| {
        let mut work = Work::new(usize::MAX);
        let (found, parts) = extract_keeping(
            shot,
            &[],
            &Default::default(),
            &super::rust_crates_for_tests(shot),
            &mut work,
            kept,
            Some(&versions(shot)),
            false,
            &mut || Ok(()),
        )
        .unwrap();
        (found, parts.unwrap(), work.used)
    };
    type Change = (
        &'static str,
        Vec<(&'static str, &'static str)>,
        [(&'static str, String); 2],
        bool,
    );
    let changes: Vec<Change> = vec![
        ("nothing", vec![], modern.clone(), true),
        (
            "the edition",
            vec![],
            client_manifests("", "ureq = \"2\"\n"),
            false,
        ),
        (
            "the dependency",
            vec![],
            client_manifests("edition = \"2021\"\n", "serde = \"1\"\n"),
            false,
        ),
        (
            "the module chain",
            vec![("client/src/lib.rs", "mod helpers;\n")],
            modern.clone(),
            false,
        ),
        (
            "another file of the crate",
            vec![(
                "client/src/helpers.rs",
                "pub mod ureq { pub fn get(_: &str) {} }\n",
            )],
            modern.clone(),
            false,
        ),
    ];
    for (change, edits, manifests, proved) in changes {
        let root = tempfile::tempdir().unwrap();
        let before = add_manifests(bare_in(root.path(), &files), &borrowed(&modern));
        let (found, kept, _) = keeping(&before, None);
        assert!(found.calls[0].proved, "{change}");
        let after = add_manifests(bare_in(root.path(), &edits), &borrowed(&manifests));
        let (found, again, used) = keeping(&after, Some(&kept));
        let (fresh, _, fresh_used) = keeping(&after, None);
        assert_eq!(
            (format!("{found:?}"), used),
            (format!("{fresh:?}"), fresh_used),
            "{change}"
        );
        assert_eq!(found.calls[0].proved, proved, "{change}");
        let inputs = |kept: &super::KeptInterfaces| kept.rust_calls.as_ref().map(|p| p.inputs);
        assert_eq!(inputs(&kept) == inputs(&again), proved, "{change}");
    }
}
