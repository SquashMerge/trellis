//! HTTP interface evidence (#788, #855, #858, #856, #857): the server routes a checkout
//! registers and the client calls it makes. Extraction reads parsed source, the stored
//! declaration roles and the captured `package.json` manifests, knows nothing about apps, and
//! runs at read time; nothing here is stored.
mod calls;
mod java;
mod java_calls;
mod java_routes;
#[cfg(test)]
mod java_tests;
mod js;
mod js_routes;
#[cfg(test)]
mod js_tests;
mod python;
mod python_calls;
mod python_routes;
#[cfg(test)]
mod python_tests;
mod routes;
mod rust_calls;
#[cfg(test)]
mod rust_client_tests;
#[cfg(test)]
mod sequence_hop_tests;

use crate::native_evidence::{Declaration, DeclarationRole, DocumentKey, Range};
use crate::references::{DocumentInput, Snapshot, callers::Caller, work::Work};
use crate::rules::AppScope;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

/// How firmly a client call is tied to a server route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Confidence {
    Exact,
    Template,
    WrapperInferred,
    Unresolved,
}

/// What the handler anchor points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum HandlerKind {
    /// A named function declaration.
    Declaration,
    /// An inline closure, anchored to the named callable around it.
    Closure,
    /// A match arm of a dispatch table's answering `match`, anchored to the callable around it.
    DispatchArm,
}

/// 1-based, inclusive line span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Lines {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Handler {
    pub(crate) kind: HandlerKind,
    /// The declaration, or the innermost named callable around the span.
    pub(crate) syntax_id: Option<String>,
    pub(crate) stable_lookup_key: Option<String>,
    pub(crate) document: DocumentKey,
    pub(crate) range: Range,
    pub(crate) lines: Lines,
    /// The dispatch table variant that answers the route.
    pub(crate) variant: Option<String>,
}

/// One path segment. A substitution is `{name}`, a rest capture is `{*name}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Seg {
    Literal(String),
    Param,
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) method: String,
    pub(crate) path_template: String,
    pub(crate) segments: Vec<Seg>,
    /// Expanded from a dispatch table, not registered literally.
    pub(crate) from_table: bool,
    pub(crate) handler: Handler,
}

/// The one client method #788 does not match on (#1273): resource rules read it as a read.
pub(crate) const TRACE: &str = "TRACE";

/// A client call's written method: an HTTP method #788 matches on, or `TRACE` (#1273), which
/// extraction keeps apart from `method`.
pub(super) fn client_verb(text: &str) -> Option<&'static str> {
    js::verb(text).or_else(|| text.eq_ignore_ascii_case(TRACE).then_some(TRACE))
}

/// A server route method that answers every method: express `all`, fastify `all`, Koa `all`
/// and a Next.js pages-router API route.
pub(crate) const ANY: &str = "ANY";

/// How a client call's path was assembled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientPrefix {
    /// As written.
    Written,
    /// As written, else through the built-in checkout prefix rule (#788).
    CheckoutFallback,
    /// With a wrapper's or client's configured prefix or base URL (#855).
    Joined,
}

/// Whether a client call is test code (#1273). #788 consumers read production calls only;
/// rules read the others when the rules file has a resource rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallRole {
    Production,
    /// In a test file or a test declaration (Decision 0011).
    Test,
    /// A Rust site under `#[cfg(feature = "test-support")]` and nothing else that makes it
    /// test: test for #788, and for rules only when `test_features` names `test-support`.
    TestSupport,
}

/// One call a client makes to a server route: a request wrapper, `fetch`, axios, a Rust
/// `reqwest`, `ureq` or `hyper` call (#858, #1274), which is always [`ClientPrefix::Written`], a Python `requests`
/// or `httpx` call (#856), which is [`ClientPrefix::Joined`] only through an httpx base URL,
/// or a Java client call (#857), which is [`ClientPrefix::Joined`] only under a base URL it
/// reads.
#[derive(Clone, Debug)]
pub(crate) struct ClientCall {
    /// `None` when the method cannot be read.
    pub(crate) method: Option<String>,
    /// `None` when the path cannot be read. A client substitution is written `{}`.
    pub(crate) path_template: Option<String>,
    pub(crate) segments: Option<Vec<Seg>>,
    pub(crate) prefix: ClientPrefix,
    pub(crate) document: DocumentKey,
    pub(crate) range: Range,
    pub(crate) lines: Lines,
    pub(crate) call_id: Option<String>,
    pub(crate) caller: Option<Caller>,
    /// Why `caller` is `None`, as rule evidence reports it (#1273).
    pub(crate) caller_reason: Option<&'static str>,
    /// A written method #788 does not match on, `TRACE` (#1273): `method` is then `None`, as
    /// before, and resource rules read this one, a read.
    pub(crate) other_method: Option<&'static str>,
    /// Whether rules may read the call as an endpoint site (#1274): a Rust call whose crate is a
    /// proved external package of the calling crate, and every call of the other clients.
    /// #788 readers show every call either way (owner ruling 2026-12-03).
    pub(crate) proved: bool,
    pub(crate) role: CallRole,
}

/// The route a client call reached, and how firmly. Never `Unresolved`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    /// Index into [`Extraction::routes`].
    pub(crate) route: usize,
    pub(crate) confidence: Confidence,
}

/// Every route and client call of a revision, and the route each call reached.
#[derive(Clone, Debug, Default)]
pub(crate) struct Extraction {
    pub(crate) routes: Vec<Route>,
    pub(crate) calls: Vec<ClientCall>,
    /// One entry per call, in call order. `None` is an unresolved call.
    pub(crate) matched: Vec<Option<Match>>,
    /// The client callees read: the built-in wrappers, `fetch`, axios and configured wrappers.
    pub(crate) callees: Vec<String>,
    /// The test client calls (#1273), extracted only for a rules file with a resource rule.
    /// No #788 consumer reads them.
    pub(crate) test_calls: Vec<ClientCall>,
    /// One entry per test call, as `matched` is per call.
    pub(crate) test_matched: Vec<Option<Match>>,
}

/// The routes and client calls of a snapshot, with each call matched to at most one route.
/// `wrappers` are the rules file's `[[interfaces.wrappers]]` (#855), and `apps` the app of each
/// file, for the wrappers scoped to an app.
/// Rust documents' crate bindings come from resolving the snapshot's references (#1274).
#[cfg(test)]
pub(crate) fn extract(
    snapshot: &Snapshot,
    wrappers: &[crate::rules::InterfaceWrapper],
    apps: &BTreeMap<String, String>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Extraction> {
    let crates = rust_crates_for_tests(snapshot);
    Ok(extract_keeping(
        snapshot, wrappers, apps, &crates, work, None, None, false, check,
    )?
    .0)
}

/// Makes each crate of `shot` (a `src/lib.rs` or `src/main.rs`, at the top or under a
/// directory) a Cargo workspace member of edition 2021 whose manifest binds every client crate
/// (#1274).
#[cfg(test)]
pub(crate) fn bind_client_crates(shot: &mut Snapshot) {
    use sha2::Digest;
    let crates: std::collections::BTreeSet<String> = shot
        .documents
        .iter()
        .filter_map(|doc| {
            let path = &doc.key.path;
            path.strip_suffix("src/lib.rs")
                .or_else(|| path.strip_suffix("src/main.rs"))
                .map(|dir| dir.trim_end_matches('/').to_owned())
        })
        .collect();
    let Some(source_set) = shot
        .documents
        .first()
        .map(|doc| doc.key.source_set_id.clone())
    else {
        return;
    };
    if crates.is_empty() {
        return;
    }
    let package = |name: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nreqwest = \"0.12\"\nureq = \"2\"\nhyper = \"1\"\n"
        )
    };
    let members: Vec<String> = crates
        .iter()
        .filter(|dir| !dir.is_empty())
        .map(|dir| format!("{dir:?}"))
        .collect();
    let mut root = format!("[workspace]\nmembers = [{}]\n", members.join(", "));
    if crates.contains("") {
        root.push_str(&package("root"));
    }
    let mut manifests = vec![("Cargo.toml".to_owned(), root)];
    for dir in crates.iter().filter(|dir| !dir.is_empty()) {
        manifests.push((format!("{dir}/Cargo.toml"), package(dir)));
    }
    for (path, text) in manifests {
        shot.manifests
            .push(crate::references::external::ManifestInput {
                source_set_id: source_set.clone(),
                native_revision_id: "native".into(),
                dependency_hash: "dependencies".into(),
                path,
                content_hash: Some(hex::encode(sha2::Sha256::digest(text.as_bytes()))),
                bytes: Some(text.into_bytes()),
            });
    }
}

/// The crate bindings of `snapshot`'s Rust documents, from resolving its references; none
/// when it has no Rust document that spells a client crate.
#[cfg(test)]
pub(crate) fn rust_crates_for_tests(
    snapshot: &Snapshot,
) -> std::sync::Arc<crate::references::RustCrates> {
    if !snapshot
        .documents
        .iter()
        .any(|doc| rust_calls::reads(snapshot, doc, true))
    {
        return Default::default();
    }
    let base = crate::references::resolve_all(snapshot, &mut || Ok(())).unwrap();
    base.rust_crates().clone()
}

/// One extractor's output and Work, for a digest of everything it reads (#1315).
#[derive(Clone)]
struct KeptPart<T> {
    inputs: [u8; 32],
    output: T,
    work: usize,
}

/// The extractors' outputs of an earlier build (#1315), each reused while the inputs it
/// reads are unchanged: the Rust route and client extractors read only the documents their
/// own predicates select (the client extractor every Rust document that spells a client
/// crate's name, and those documents' crate roots, editions and bindings), and the
/// JavaScript/TypeScript, Python and Java extractors their language's documents. Matching
/// always runs again.
#[derive(Clone, Default)]
pub(crate) struct KeptInterfaces {
    rust_routes: Option<KeptPart<Vec<Route>>>,
    script: Option<KeptPart<(Vec<Route>, Vec<ClientCall>)>>,
    rust_calls: Option<KeptPart<Vec<ClientCall>>>,
    python: Option<KeptPart<(Vec<Route>, Vec<ClientCall>)>>,
    java: Option<KeptPart<(Vec<Route>, Vec<ClientCall>)>>,
}

/// A kept extractor's Work did not fit this build's budget: not a failure of the revision.
/// The build is redone in full, so a failure it keeps is a full extraction's.
#[derive(Debug)]
pub(crate) struct KeptWorkDoesNotFit;
impl std::fmt::Display for KeptWorkDoesNotFit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("incremental interface work does not fit")
    }
}
impl std::error::Error for KeptWorkDoesNotFit {}

/// The digest of the documents an extractor reads: each one's key, stored version and
/// evidence and parse-work flags, in snapshot order, under the manifests and root config.
fn inputs(
    snapshot: &Snapshot,
    versions: &[String],
    domain: &str,
    reads: impl Fn(&DocumentInput) -> bool,
    extra: &str,
) -> [u8; 32] {
    use crate::architecture_core::dependencies::{manifest_digest, root_config_digest};
    use crate::architecture_identity::Fingerprint;
    let mut hash = Fingerprint::new(domain);
    hash.bytes(&manifest_digest(&snapshot.manifests));
    hash.bytes(&root_config_digest(snapshot));
    hash.text(extra);
    for (doc, version) in snapshot.documents.iter().zip(versions) {
        if !reads(doc) {
            continue;
        }
        hash.text(&doc.key.source_set_id);
        hash.text(&doc.key.language);
        hash.text(&doc.key.path);
        hash.text(version);
        hash.integer(i64::from(snapshot.evidence_gaps.contains_key(&doc.key)));
        hash.integer(i64::from(snapshot.unparsed.contains(&doc.key)));
    }
    hash.finish()
}

/// One extractor: its kept output when its inputs are unchanged, charging its kept Work, else
/// a fresh extraction whose output and Work are kept.
fn part<T: Clone>(
    kept: Option<&Option<KeptPart<T>>>,
    inputs: Option<[u8; 32]>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
    extract: impl FnOnce(&mut Work, &mut dyn FnMut() -> Result<()>) -> Result<T>,
) -> Result<(T, Option<KeptPart<T>>)> {
    if let (Some(Some(part)), Some(inputs)) = (kept, inputs)
        && part.inputs == inputs
    {
        check()?;
        anyhow::ensure!(work.charge(part.work), KeptWorkDoesNotFit);
        return Ok((part.output.clone(), Some(part.clone())));
    }
    let before = work.used;
    let output = extract(work, check)?;
    let kept = inputs.map(|inputs| KeptPart {
        inputs,
        output: output.clone(),
        work: work.used - before,
    });
    Ok((output, kept))
}

/// [`extract`], reusing the parts of `kept` whose inputs are unchanged and keeping this
/// extraction's parts, when `versions` gives each snapshot document's stored version (#1315).
/// With `keep_tests` (#1273), the test client calls are extracted too, into
/// [`Extraction::test_calls`]; the production calls and routes are the same either way.
#[allow(clippy::too_many_arguments)]
pub(crate) fn extract_keeping(
    snapshot: &Snapshot,
    wrappers: &[crate::rules::InterfaceWrapper],
    apps: &BTreeMap<String, String>,
    crates: &crate::references::RustCrates,
    work: &mut Work,
    kept: Option<&KeptInterfaces>,
    versions: Option<&[String]>,
    keep_tests: bool,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Extraction, Option<KeptInterfaces>)> {
    // #1273: whether test calls are kept is an input of every client extractor's part.
    let tests = if keep_tests { "tests" } else { "" };
    let digest = |domain: &str, reads: &dyn Fn(&DocumentInput) -> bool, extra: &str| {
        versions.map(|versions| {
            inputs(
                snapshot,
                versions,
                domain,
                reads,
                &format!("{extra}{tests}"),
            )
        })
    };
    let (mut routes, rust_routes) = part(
        kept.map(|kept| &kept.rust_routes),
        digest(
            "interfaces:rust-routes:v1",
            &|doc| routes::reads(snapshot, doc),
            "",
        ),
        work,
        check,
        |work, mut check| routes::extract(snapshot, work, &mut check),
    )?;
    let next_roots = next_roots(snapshot, work, check)?;
    let configured = scoped(wrappers);
    let ((script_routes, script_calls), script) = part(
        kept.map(|kept| &kept.script),
        digest(
            "interfaces:script:v1",
            &js::javascript,
            &format!("{wrappers:?}{apps:?}{next_roots:?}"),
        ),
        work,
        check,
        |work, check| {
            let world = js::World::new(snapshot);
            let mut budget = js::Budget { work, check };
            let mut found = js_routes::extract(&world, &next_roots, &mut budget)?;
            found.sort_by(|a, b| (&a.path, a.start).cmp(&(&b.path, b.start)));
            let mut seen = BTreeSet::new();
            let found: Vec<_> = found
                .into_iter()
                .filter(|f| {
                    seen.insert((
                        f.route.method.clone(),
                        f.route.path_template.clone(),
                        f.path.clone(),
                    ))
                })
                .map(|f| f.route)
                .collect();
            let calls = calls::extract(&world, &configured, apps, keep_tests, &mut budget)?;
            Ok((found, calls))
        },
    )?;
    routes.extend(script_routes);
    let mut calls = script_calls;
    let (rust_client_calls, rust_calls) = part(
        kept.map(|kept| &kept.rust_calls),
        digest(
            "interfaces:rust-calls:v2",
            &rust_calls::candidate,
            &rust_calls::proof_inputs(snapshot, crates),
        ),
        work,
        check,
        |work, mut check| rust_calls::extract(snapshot, crates, keep_tests, work, &mut check),
    )?;
    calls.extend(rust_client_calls);
    let ((python_routes, python_calls), python) = part(
        kept.map(|kept| &kept.python),
        digest(
            "interfaces:python:v1",
            &|doc| doc.key.language == "python",
            "",
        ),
        work,
        check,
        |work, mut check| {
            let sources = python::Sources::new(snapshot, keep_tests, work, &mut check)?;
            let python = python::Python::new(snapshot, &sources, work, &mut check)?;
            Ok((
                python_routes::extract(&python, work, &mut check)?,
                python_calls::extract(&python, work, &mut check)?,
            ))
        },
    )?;
    routes.extend(python_routes);
    calls.extend(python_calls);
    let ((java_routes, java_calls), java) = part(
        kept.map(|kept| &kept.java),
        digest("interfaces:java:v1", &|doc| doc.key.language == "java", ""),
        work,
        check,
        |work, mut check| java::extract(snapshot, keep_tests, work, &mut check),
    )?;
    routes.extend(java_routes);
    calls.extend(java_calls);
    // #1273: a written `TRACE` stays an unreadable method for #788, as it always was; resource
    // rules read it from `other_method`, as the read it is.
    for call in &mut calls {
        if call.method.as_deref() == Some(TRACE) {
            call.method = None;
            call.other_method = Some(TRACE);
        }
    }
    // #1273: test calls are kept apart, so every #788 reader sees exactly the production calls.
    let (calls, test_calls): (Vec<ClientCall>, Vec<ClientCall>) = calls
        .into_iter()
        .partition(|call| call.role == CallRole::Production);
    let matched = calls::resolve(&routes, &calls, work, check)?;
    let test_matched = calls::resolve(&routes, &test_calls, work, check)?;
    let mut callees: Vec<String> = calls::built_in().into_iter().map(|w| w.callee).collect();
    callees.extend(["fetch".to_owned(), "axios".to_owned()]);
    for wrapper in wrappers {
        if !callees.contains(&wrapper.callee) {
            callees.push(wrapper.callee.clone());
        }
    }
    let kept = versions.map(|_| KeptInterfaces {
        rust_routes,
        script,
        rust_calls,
        python,
        java,
    });
    Ok((
        Extraction {
            routes,
            calls,
            matched,
            callees,
            test_calls,
            test_matched,
        },
        kept,
    ))
}

/// The configured wrappers grouped by scope, in precedence order: app scopes first, then
/// roots from the deepest to `.` (every file). The first scope that covers a file and names
/// a callee decides it, so an app-scoped wrapper wins over a root-scoped or unscoped one.
fn scoped(wrappers: &[crate::rules::InterfaceWrapper]) -> Vec<calls::Scoped> {
    let mut scopes: Vec<calls::Scoped> = Vec::new();
    for wrapper in wrappers {
        let scope = match &wrapper.app {
            Some((app, _)) => calls::Scope::App(app.clone()),
            None if wrapper.root == "." => calls::Scope::Root(String::new()),
            None => calls::Scope::Root(wrapper.root.clone()),
        };
        let method = match wrapper.method {
            crate::rules::WrapperMethod::Options(at) => calls::MethodAt::Options(at),
            crate::rules::WrapperMethod::Argument(at) => calls::MethodAt::Argument(at),
        };
        let configured = calls::Wrapper {
            callee: wrapper.callee.clone(),
            method,
            prefix: wrapper.prefix.clone(),
            built_in: false,
        };
        match scopes.iter_mut().find(|existing| existing.scope == scope) {
            Some(existing) => existing.wrappers.push(configured),
            None => scopes.push(calls::Scoped {
                scope,
                wrappers: vec![configured],
            }),
        }
    }
    scopes.sort_by_key(|scoped| match &scoped.scope {
        calls::Scope::App(_) => (0, std::cmp::Reverse(0)),
        calls::Scope::Root(root) => (1, std::cmp::Reverse(root.len())),
    });
    scopes
}

/// The directories of Next.js apps: each captured `package.json` that depends on `next`. A
/// manifest that is not a JSON object contributes nothing.
fn next_roots(
    snapshot: &Snapshot,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<String>> {
    let mut roots = Vec::new();
    for manifest in &snapshot.manifests {
        check()?;
        let Some(directory) = manifest
            .path
            .strip_suffix("package.json")
            .filter(|rest| rest.is_empty() || rest.ends_with('/'))
            .map(|rest| rest.trim_end_matches('/').to_owned())
        else {
            continue;
        };
        let Some(bytes) = &manifest.bytes else {
            continue;
        };
        charge(work, bytes.len())?;
        let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(bytes) else {
            continue;
        };
        if ["dependencies", "devDependencies", "peerDependencies"]
            .iter()
            .any(|key| fields.get(*key).and_then(|deps| deps.get("next")).is_some())
        {
            roots.push(directory);
        }
    }
    Ok(roots)
}

/// The three lists of an interface that detail pages serve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum List {
    Matched,
    ServerOnly,
    ClientOnly,
}

impl List {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "matched" => Some(Self::Matched),
            "serverOnly" => Some(Self::ServerOnly),
            "clientOnly" => Some(Self::ClientOnly),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::ServerOnly => "serverOnly",
            Self::ClientOnly => "clientOnly",
        }
    }
}

/// One item of one list: the interface, the list, and the position in that list.
#[derive(Clone, Copy)]
pub(crate) struct Row {
    pair: usize,
    list: List,
    at: usize,
}

/// One ordered pair of apps with at least one matched call.
struct Pair {
    client: String,
    server: String,
    /// Each matched route with the call sites that reached it, in route order.
    matched: Vec<(usize, Vec<usize>)>,
    server_only: Vec<usize>,
    client_only: Vec<usize>,
}

/// The extraction seen as interfaces between apps (#788). Each end belongs to the app and the
/// layer that own its file. Built per read; nothing here is stored.
pub(crate) struct Projection<'a> {
    extraction: &'a Extraction,
    route_layers: Vec<Option<String>>,
    call_layers: Vec<Option<String>>,
    pairs: Vec<Pair>,
}

/// Projects the extraction onto the detected apps. `layers` maps each file to its layer.
pub(crate) fn project<'a>(
    extraction: &'a Extraction,
    scope: &AppScope<'_>,
    layers: &BTreeMap<&str, Option<&str>>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Projection<'a>> {
    let layer_of = |path: &str| layers.get(path).copied().flatten().map(str::to_owned);
    let app_of = |path: &str, layer: &Option<String>| scope.file(path, layer.as_deref());
    let mut route_layers = Vec::with_capacity(extraction.routes.len());
    let mut route_apps = Vec::with_capacity(extraction.routes.len());
    for route in &extraction.routes {
        check()?;
        let layer = layer_of(&route.handler.document.path);
        route_apps.push(app_of(&route.handler.document.path, &layer));
        route_layers.push(layer);
    }
    let mut call_layers = Vec::with_capacity(extraction.calls.len());
    let mut call_apps = Vec::with_capacity(extraction.calls.len());
    for call in &extraction.calls {
        check()?;
        let layer = layer_of(&call.document.path);
        call_apps.push(app_of(&call.document.path, &layer));
        call_layers.push(layer);
    }
    let mut reached = BTreeSet::new();
    let mut grouped: BTreeMap<(usize, usize), BTreeMap<usize, Vec<usize>>> = BTreeMap::new();
    for (call, found) in extraction.matched.iter().enumerate() {
        check()?;
        let Some(found) = found else { continue };
        reached.insert(found.route);
        if let (Some(client), Some(server)) = (call_apps[call], route_apps[found.route])
            && client != server
        {
            grouped
                .entry((client, server))
                .or_default()
                .entry(found.route)
                .or_default()
                .push(call);
        }
    }
    let mut pairs = Vec::with_capacity(grouped.len());
    for ((client, server), matched) in grouped {
        check()?;
        let unmatched = |apps: &[Option<usize>], app: usize, keep: &dyn Fn(usize) -> bool| {
            (0..apps.len())
                .filter(|&at| apps[at] == Some(app) && keep(at))
                .collect::<Vec<_>>()
        };
        let name = |app: usize| scope.name(app).unwrap_or_default().to_owned();
        pairs.push(Pair {
            client: name(client),
            server: name(server),
            matched: matched.into_iter().collect(),
            server_only: unmatched(&route_apps, server, &|route| !reached.contains(&route)),
            client_only: unmatched(&call_apps, client, &|call| {
                extraction.matched[call].is_none()
            }),
        });
    }
    Ok(Projection {
        extraction,
        route_layers,
        call_layers,
        pairs,
    })
}

/// The position of a confidence in counts, best first.
fn confidence_slot(confidence: Confidence) -> usize {
    match confidence {
        Confidence::Exact => 0,
        Confidence::Template => 1,
        Confidence::WrapperInferred => 2,
        Confidence::Unresolved => 3,
    }
}

impl Projection<'_> {
    fn confidence(&self, call: usize) -> Confidence {
        self.extraction.matched[call].map_or(Confidence::Unresolved, |found| found.confidence)
    }

    fn handler(&self, route: usize) -> Value {
        let handler = &self.extraction.routes[route].handler;
        json!({
            "kind": handler.kind,
            "syntaxId": handler.syntax_id,
            "stableLookupKey": handler.stable_lookup_key,
            "path": handler.document.path,
            "lines": handler.lines,
            "variant": handler.variant,
            "layer": self.route_layers[route],
        })
    }

    fn call_site(&self, call: usize) -> Value {
        let site = &self.extraction.calls[call];
        json!({
            "document": site.document,
            "range": site.range,
            "lines": site.lines,
            "callId": site.call_id,
            "caller": site.caller,
            "confidence": self.confidence(call),
            "layer": self.call_layers[call],
        })
    }

    /// The summary entries, one per interface, in client then server order.
    pub(crate) fn summary(&self) -> Vec<Value> {
        self.pairs
            .iter()
            .map(|pair| self.pair_summary(pair))
            .collect()
    }

    fn pair_summary(&self, pair: &Pair) -> Value {
        type End<'l> = (bool, Option<&'l str>);
        fn end(layer: &Option<String>) -> End<'_> {
            (layer.is_none(), layer.as_deref())
        }
        let mut ends: BTreeMap<(End<'_>, End<'_>), (BTreeSet<usize>, usize)> = BTreeMap::new();
        let mut confidence = [0usize; 4];
        let mut call_sites = 0;
        for (route, calls) in &pair.matched {
            for &call in calls {
                let key = (
                    end(&self.call_layers[call]),
                    end(&self.route_layers[*route]),
                );
                let entry = ends.entry(key).or_default();
                entry.0.insert(*route);
                entry.1 += 1;
                call_sites += 1;
                confidence[confidence_slot(self.confidence(call))] += 1;
            }
        }
        confidence[confidence_slot(Confidence::Unresolved)] += pair.client_only.len();
        let ends: Vec<Value> = ends
            .into_iter()
            .map(|((client, server), (routes, sites))| {
                json!({"clientLayer": client.1, "serverLayer": server.1,
                    "routes": routes.len(), "callSites": sites})
            })
            .collect();
        json!({
            "client": pair.client,
            "server": pair.server,
            "kind": "http",
            "ends": ends,
            "wrappers": {
                "callees": self.extraction.callees,
                "prefix": {"client": "/api/", "server": "/api/checkouts/{root}/"},
            },
            "counts": {
                "matchedRoutes": pair.matched.len(),
                "callSites": call_sites,
                "serverOnly": pair.server_only.len(),
                "clientOnly": pair.client_only.len(),
                "confidence": {
                    "exact": confidence[0],
                    "template": confidence[1],
                    "wrapperInferred": confidence[2],
                    "unresolved": confidence[3],
                },
            },
        })
    }

    /// The items of the lists a page asks for, in interface order and then list order. An
    /// absent filter selects everything.
    pub(crate) fn rows<'s>(
        &'s self,
        client: Option<&'s str>,
        server: Option<&'s str>,
        list: Option<List>,
    ) -> impl Iterator<Item = Row> + 's {
        self.pairs
            .iter()
            .enumerate()
            .filter(move |(_, pair)| {
                client.is_none_or(|client| pair.client == client)
                    && server.is_none_or(|server| pair.server == server)
            })
            .flat_map(move |(index, pair)| {
                [
                    (List::Matched, pair.matched.len()),
                    (List::ServerOnly, pair.server_only.len()),
                    (List::ClientOnly, pair.client_only.len()),
                ]
                .into_iter()
                .filter(move |(wanted, _)| list.is_none_or(|list| list == *wanted))
                .flat_map(move |(list, len)| {
                    (0..len).map(move |at| Row {
                        pair: index,
                        list,
                        at,
                    })
                })
            })
    }

    pub(crate) fn item(&self, row: Row) -> Value {
        let pair = &self.pairs[row.pair];
        let entry = match row.list {
            List::Matched => {
                let (route, calls) = &pair.matched[row.at];
                let best = calls
                    .iter()
                    .map(|&call| self.confidence(call))
                    .min_by_key(|&confidence| confidence_slot(confidence))
                    .unwrap_or(Confidence::Unresolved);
                let found = &self.extraction.routes[*route];
                json!({
                    "method": found.method,
                    "pathTemplate": found.path_template,
                    "confidence": best,
                    "handler": self.handler(*route),
                    "callSites": calls.iter().map(|&call| self.call_site(call)).collect::<Vec<_>>(),
                })
            }
            List::ServerOnly => {
                let route = pair.server_only[row.at];
                let found = &self.extraction.routes[route];
                json!({
                    "method": found.method,
                    "pathTemplate": found.path_template,
                    "handler": self.handler(route),
                })
            }
            List::ClientOnly => {
                let call = pair.client_only[row.at];
                let site = &self.extraction.calls[call];
                json!({
                    "method": site.method,
                    "pathTemplate": site.path_template,
                    "confidence": Confidence::Unresolved,
                    "callSite": self.call_site(call),
                })
            }
        };
        json!({"client": pair.client, "server": pair.server, "list": row.list.name(),
            "entry": entry})
    }
}

/// What one `trellis_endpoints` read selects (#851). Every filter is optional.
pub(crate) struct EndpointQuery<'q> {
    /// The apps an `app` argument names: a row is kept when either of its ends is in one.
    pub(crate) apps: Option<&'q BTreeSet<usize>>,
    pub(crate) method: Option<&'q str>,
    /// The single-endpoint form: one exact path template, whose rows keep every call site
    /// up to [`ENDPOINT_SITES`].
    pub(crate) path_template: Option<&'q str>,
}

/// Call sites one list row carries; the rest are counted in `callSiteCount`.
pub(crate) const LIST_SITES: usize = 5;
/// Call sites one row of the single-endpoint form carries.
pub(crate) const ENDPOINT_SITES: usize = 50;

/// The `trellis_endpoints` rows (#851) over the whole extraction, every route and every call:
/// each route with the calls matched to it (`matched`), or with none (`serverOnly`), in route
/// order, then each call matched to no route (`clientOnly`), in call order. Each end carries
/// the app `assignment` gives its file. Rows are structural name and path matches, never
/// proof that a route is or is not called.
pub(crate) fn endpoints(
    extraction: &Extraction,
    assignment: &crate::rules::AppAssignment<'_>,
    query: &EndpointQuery<'_>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    let app = |path: &str| assignment.file(path);
    let name = |app: Option<usize>| app.map(|index| assignment.apps()[index].name.clone());
    let kept = |apps: &[Option<usize>]| {
        query.apps.is_none_or(|wanted| {
            apps.iter()
                .any(|app| app.is_some_and(|app| wanted.contains(&app)))
        })
    };
    let sites = if query.path_template.is_some() {
        ENDPOINT_SITES
    } else {
        LIST_SITES
    };
    let mut callers: Vec<Vec<usize>> = vec![Vec::new(); extraction.routes.len()];
    for (call, found) in extraction.matched.iter().enumerate() {
        check()?;
        if let Some(found) = found {
            callers[found.route].push(call);
        }
    }
    let site = |call: usize, app: Option<usize>| {
        let site = &extraction.calls[call];
        let caller = site.caller.as_ref().map(|caller| {
            let caller = json!(caller);
            json!({"name": caller["name"], "stableLookupKey": caller["stableLookupKey"]})
        });
        json!({
            "path": site.document.path,
            "lines": site.lines,
            "confidence": extraction.matched[call]
                .map_or(Confidence::Unresolved, |found| found.confidence),
            "caller": caller,
            "app": name(app),
        })
    };
    let wanted = |method: Option<&str>, template: Option<&str>| {
        query.method.is_none_or(|wanted| method == Some(wanted))
            && query
                .path_template
                .is_none_or(|wanted| template == Some(wanted))
    };
    let mut rows = Vec::new();
    for (index, route) in extraction.routes.iter().enumerate() {
        check()?;
        if !wanted(Some(&route.method), Some(&route.path_template)) {
            continue;
        }
        let server = app(&route.handler.document.path);
        let calls: Vec<(usize, Option<usize>)> = callers[index]
            .iter()
            .map(|&call| (call, app(&extraction.calls[call].document.path)))
            .collect();
        let ends: Vec<Option<usize>> = std::iter::once(server)
            .chain(calls.iter().map(|(_, app)| *app))
            .collect();
        if !kept(&ends) {
            continue;
        }
        let handler = &route.handler;
        rows.push(json!({
            "list": if calls.is_empty() { "serverOnly" } else { "matched" },
            "method": route.method,
            "pathTemplate": route.path_template,
            "app": name(server),
            "handler": {
                "kind": handler.kind,
                "syntaxId": handler.syntax_id,
                "stableLookupKey": handler.stable_lookup_key,
                "path": handler.document.path,
                "lines": handler.lines,
                "variant": handler.variant,
            },
            "callSites": calls
                .iter()
                .take(sites)
                .map(|&(call, app)| site(call, app))
                .collect::<Vec<_>>(),
            "callSiteCount": calls.len(),
        }));
    }
    for (call, found) in extraction.matched.iter().enumerate() {
        check()?;
        if found.is_some() {
            continue;
        }
        let client = &extraction.calls[call];
        if !wanted(client.method.as_deref(), client.path_template.as_deref()) {
            continue;
        }
        let client_app = app(&client.document.path);
        if !kept(&[client_app]) {
            continue;
        }
        rows.push(json!({
            "list": "clientOnly",
            "method": client.method,
            "pathTemplate": client.path_template,
            "app": name(client_app),
            "handler": null,
            "callSites": [site(call, client_app)],
            "callSiteCount": 1,
        }));
    }
    Ok(rows)
}

/// What one client call of a Sequence reaches through HTTP interface evidence (#853).
#[derive(Clone, Copy)]
pub(crate) enum SequenceHop<'e> {
    /// Matched to a route whose handler is in another app than the call: a boundary hop.
    Cross {
        route: &'e Route,
        confidence: Confidence,
        client_app: usize,
        server_app: usize,
    },
    /// Matched to no route. It stays a boundary: no handler is guessed.
    Unresolved {
        call: &'e ClientCall,
        client_app: Option<usize>,
    },
}

/// The hop of each client call whose call ID is in `call_ids`, by call ID (#853). `app_of`
/// gives a file's app. A call matched to a route of its own app, or whose call or handler is
/// in no app, gets none: only a match between two apps crosses. A call ID read twice keeps
/// its first call. Structural evidence, never proof that the request is sent.
pub(crate) fn sequence_hops<'e>(
    extraction: &'e Extraction,
    app_of: impl Fn(&str) -> Option<usize>,
    call_ids: &BTreeSet<&str>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeMap<String, SequenceHop<'e>>> {
    let mut hops = BTreeMap::new();
    for (at, call) in extraction.calls.iter().enumerate() {
        check()?;
        let Some(id) = call.call_id.as_deref().filter(|id| call_ids.contains(id)) else {
            continue;
        };
        if hops.contains_key(id) {
            continue;
        }
        let client_app = app_of(&call.document.path);
        let hop = match extraction.matched.get(at).copied().flatten() {
            None => SequenceHop::Unresolved { call, client_app },
            Some(found) => {
                let route = extraction
                    .routes
                    .get(found.route)
                    .context("store_unavailable: interface match without its route")?;
                match (client_app, app_of(&route.handler.document.path)) {
                    (Some(client_app), Some(server_app)) if client_app != server_app => {
                        SequenceHop::Cross {
                            route,
                            confidence: found.confidence,
                            client_app,
                            server_app,
                        }
                    }
                    _ => continue,
                }
            }
        };
        hops.insert(id.to_owned(), hop);
    }
    Ok(hops)
}

/// Splits a `/`-rooted template into segments. Only the one leading `/` is removed, so a
/// repeated slash keeps its empty segment. A trailing empty segment is dropped.
pub(crate) fn segments(template: &str) -> Vec<Seg> {
    let mut parts: Vec<&str> = template
        .strip_prefix('/')
        .unwrap_or(template)
        .split('/')
        .collect();
    if parts.last().is_some_and(|last| last.is_empty()) {
        parts.pop();
    }
    parts
        .into_iter()
        .map(|part| {
            if part.starts_with("{*") {
                Seg::Rest
            } else if part.contains('{') {
                Seg::Param
            } else {
                Seg::Literal(part.to_owned())
            }
        })
        .collect()
}

pub(crate) const BUDGET: &str = "bounded_work: interface extraction budget";

pub(crate) fn charge(work: &mut Work, amount: usize) -> Result<()> {
    anyhow::ensure!(work.charge(amount), BUDGET);
    Ok(())
}

/// Whether the document's file module is test code (Decision 0011). The file module is the
/// single module declaration with no ancestors.
pub(crate) fn test_file(doc: &DocumentInput) -> bool {
    let mut roots = doc
        .declarations
        .iter()
        .filter(|d| d.kind == "module" && d.ancestors.is_empty());
    match (roots.next(), roots.next()) {
        (Some(root), None) => root.role == DeclarationRole::Test,
        _ => false,
    }
}

/// Whether the innermost declaration containing the span is test code.
pub(crate) fn test_span(doc: &DocumentInput, span: &Range) -> bool {
    let size = |d: &&Declaration| d.range.end - d.range.start;
    let containing = || {
        doc.declarations
            .iter()
            .filter(|d| d.range.start <= span.start && span.end <= d.range.end)
    };
    let Some(smallest) = containing().map(|d| size(&d)).min() else {
        return false;
    };
    containing()
        .filter(|d| size(d) == smallest)
        .any(|d| d.role == DeclarationRole::Test)
}

/// The innermost named callable containing the span.
pub(crate) fn named_callable<'d>(doc: &'d DocumentInput, span: &Range) -> Option<&'d Declaration> {
    doc.declarations
        .iter()
        .filter(|d| {
            crate::metrics::callable(&d.kind)
                && d.name.is_some()
                && d.range.start <= span.start
                && span.end <= d.range.end
        })
        .min_by_key(|d| d.range.end - d.range.start)
}

const TEST_SUPPORT_ATTRIBUTE: &str = "#[cfg(feature=\"test-support\")]";

/// Whether the node is a Rust, JavaScript or TypeScript comment.
pub(crate) fn comment(node: Node<'_>) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment" | "comment")
}

fn test_support_attribute(node: Node<'_>, source: &str) -> bool {
    node.kind() == "attribute_item"
        && source.get(node.byte_range()).is_some_and(|text| {
            text.split_whitespace().collect::<String>() == TEST_SUPPORT_ATTRIBUTE
        })
}

/// Whether the node, or an ancestor, carries `#[cfg(feature = "test-support")]` exactly,
/// whitespace aside. Attributes are the node's preceding siblings, or its leading children for
/// a match arm, which owns its own.
pub(crate) fn under_test_support(node: Node<'_>, source: &str) -> bool {
    let mut current = Some(node);
    while let Some(node) = current {
        let mut previous = node.prev_named_sibling();
        while let Some(sibling) = previous {
            if test_support_attribute(sibling, source) {
                return true;
            }
            if !(sibling.kind() == "attribute_item" || comment(sibling)) {
                break;
            }
            previous = sibling.prev_named_sibling();
        }
        if node.kind() == "match_arm" {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if test_support_attribute(child, source) {
                    return true;
                }
                if !(child.kind() == "attribute_item" || comment(child)) {
                    break;
                }
            }
        }
        current = node.parent();
    }
    false
}

/// Byte offsets to 1-based lines.
pub(crate) struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub(crate) fn new(text: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        Self { starts }
    }

    fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|&start| start <= offset)
    }

    pub(crate) fn lines(&self, range: &Range) -> Lines {
        let last = range.end.saturating_sub(1).max(range.start);
        Lines {
            start: self.line(range.start),
            end: self.line(last),
        }
    }
}

/// Parses one document. An abort from `check` is returned as is. Extraction skips every
/// document published with only its file module; a Rust source a read still finds past
/// measurement's parse-work budget reads as one parser error, so nothing is extracted from it
/// (#1300).
pub(crate) fn parse(
    doc: &DocumentInput,
    language: &tree_sitter::Language,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<tree_sitter::Tree> {
    check()?;
    let source = &doc.file.text;
    Ok(crate::syntax_bounds::parse_stored(
        &doc.key.language,
        language,
        source,
        "bounded_work: interface extraction parser stopped",
        check,
    )?
    .unwrap_or_else(|| crate::syntax_bounds::unread_tree(source)))
}
