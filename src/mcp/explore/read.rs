//! Adapters over the admitted native facts and the owner-published architecture context.
use super::project::{self, Frame, Rows, Section, tagged};
use super::structure::{Apps, Structure};
use super::{ASPECTS, BUILT_IN_RULES, KINDS, applicable, defaults};
use crate::architecture_read::{
    ArchitectureConfiguration, ArchitectureContext, ArchitectureEndpointInventory,
};
use crate::daemon::registry::{CheckoutEvidence, CheckoutRuntime};
use crate::graph_query::GraphDirection;
use crate::http::architecture::{CoreNeed, RulesFile};
use crate::mcp::{architecture, readers::ReadCx};
use crate::native_records::DocumentKey;
use crate::store::mcp_read::{
    McpDeclaration, McpDeclarationWithLines, McpReferenceScope, OtherUses,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct Target {
    candidate: Value,
    symbol: Option<String>,
    document: Option<DocumentKey>,
    ordinal: Option<usize>,
}

/// The file of the declaration whose callers are asked for, if it is a JavaScript or TypeScript
/// variable, or any file-level declaration there, after a look at what the file exports (#2059).
/// With its syntax tree, if that look needed it.
fn js_ts_file(
    response: &crate::store::EvidenceResponse,
    pin: crate::model::IndexPin,
    relation: &mut crate::store::mcp_read::McpIncomingWithLines,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<
    Option<(
        crate::architecture_inputs::DocumentInput,
        crate::indexer_ts::LateTree,
    )>,
> {
    let declaration = &relation.selected.selected.declaration;
    let file_level = declaration.ancestors.is_empty();
    if !matches!(&*declaration.document.language, "javascript" | "typescript")
        || !(file_level || declaration.kind == "variable")
    {
        return Ok(None);
    }
    let own = response.architecture_reference_document(pin, &declaration.document)?;
    let mut tree = crate::indexer_ts::LateTree::default();
    if let Some(name) = declaration.name.as_deref().filter(|_| file_level) {
        relation.targets.exported_in_value = crate::indexer_ts::exported_in_value(
            &own.key,
            own.file.text.as_bytes(),
            name,
            &mut tree,
            check,
        )?;
    }
    Ok(Some((own, tree)))
}

fn candidate(kind: &str, path: &str, key: &str, identity: Value) -> Value {
    json!({"kind":kind,"path":path,"lookupKey":key,"identity":identity})
}

fn identity(ordinal: usize, configuration: &Option<Value>) -> Value {
    json!({"ordinal":ordinal,"configuration":configuration})
}

fn app_ref(context: &ArchitectureContext, ordinal: usize) -> Value {
    json!({"identity":identity(ordinal,&context.configuration().descriptor()),
        "app":context.apps()["items"][ordinal]})
}

/// A layer by identity and name. Its app contexts are not copied into every row that
/// names it: a shared layer can serve many apps.
fn layer_ref(context: &ArchitectureContext, ordinal: usize) -> Value {
    let layer = &context.layers()[ordinal];
    json!({"identity":identity(ordinal,&context.configuration().descriptor()),"name":layer.name})
}

fn membership(context: &ArchitectureContext, document: &DocumentKey) -> Value {
    let found = context
        .memberships()
        .iter()
        .find(|member| member.document == *document);
    json!({"document":document,
        "app":found.and_then(|member|member.app).map(|app|app_ref(context,app)),
        "layer":found.and_then(|member|member.layer).map(|layer|layer_ref(context,layer))})
}

fn architecture_labels(payload: &Value, semantic: bool) -> Value {
    let envelope = architecture::envelope_with(&Value::Null, payload.clone(), semantic);
    let mut labels = project::header(
        &envelope,
        &["schemaVersion", "requestId", "evidenceBasis", "data"],
    );
    labels["semanticStatus"] = json!([]);
    labels
}

fn configured_meta(descriptor: Option<Value>) -> Value {
    json!({"rulesFile":descriptor,"check":null,"semanticBases":[]})
}

pub(super) fn in_directory(path: &str, directory: &str) -> bool {
    directory == "."
        || path
            .strip_prefix(directory)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

/// The path below the crate root of a crate-relative Rust module path (#1671): `a::b::f`,
/// or `crate::a::b::f` without its `crate::`, every segment an ASCII Rust identifier.
/// `self::` and `super::` paths are relative to a module the literal does not name, and
/// `mod` is a keyword, never a segment, so they are none. It borrows the literal.
pub(in crate::mcp) fn rust_module_path(literal: &str) -> Option<&str> {
    let identifier = |segment: &str| {
        let mut chars = segment.chars();
        chars
            .next()
            .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
            && chars.all(|next| next == '_' || next.is_ascii_alphanumeric())
            && segment != "_"
    };
    if !literal.contains("::") || !literal.split("::").all(identifier) {
        return None;
    }
    let path = literal.strip_prefix("crate::").unwrap_or(literal);
    if path
        .split("::")
        .any(|segment| matches!(segment, "crate" | "self" | "super" | "Self" | "mod"))
    {
        return None;
    }
    Some(path)
}

/// A found symbol as a target, once per declaration, unless it is the alias declaration of a
/// renaming re-export that names its target instead (#1712).
fn push_symbol(
    targets: &mut Vec<Target>,
    seen: &mut BTreeSet<(std::sync::Arc<DocumentKey>, String)>,
    aliases: &BTreeMap<DocumentKey, BTreeSet<String>>,
    found: crate::store::mcp_read::McpFindSymbolWithLines,
) {
    let declaration = found.symbol.declaration;
    if !seen.insert((declaration.document.clone(), declaration.syntax_id.clone()))
        || aliases
            .get(&*declaration.document)
            .is_some_and(|ids| ids.contains(&*declaration.syntax_id))
    {
        return;
    }
    let key = found
        .source
        .stable_lookup_key
        .as_deref()
        .unwrap_or(&declaration.syntax_id);
    targets.push(Target {
        candidate: candidate(
            "symbol",
            &declaration.document.path,
            key,
            json!({"document":declaration.document,"syntaxId":declaration.syntax_id}),
        ),
        symbol: Some(declaration.syntax_id),
        document: Some((*declaration.document).clone()),
        ordinal: None,
    });
}

/// The derived key, of those by document path, that a found symbol's stable key spells.
fn spelled(
    found: &crate::store::mcp_read::McpFindSymbolWithLines,
    keys: &BTreeMap<String, BTreeSet<String>>,
) -> Option<String> {
    let key = found.source.stable_lookup_key.as_ref()?;
    keys.get(&found.symbol.declaration.document.path)?
        .contains(key)
        .then(|| key.clone())
}

/// The derived keys, by document path, that nothing in `named` names (#1717).
fn unnamed(
    keys: BTreeMap<String, BTreeSet<String>>,
    named: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    keys.into_iter()
        .filter_map(|(path, keys)| {
            let keys: BTreeSet<String> = keys
                .into_iter()
                .filter(|key| !named.contains(key))
                .collect();
            (!keys.is_empty()).then_some((path, keys))
        })
        .collect()
}

/// Whether a Rust declaration is `pub` or `pub(crate)`: what a glob import brings in from a
/// module that is not its ancestor (#1717).
fn exported(declaration: &crate::native_records::Declaration) -> bool {
    declaration.header.modifiers.iter().any(|modifier| {
        let modifier: String = modifier.chars().filter(|c| !c.is_whitespace()).collect();
        modifier == "pub" || modifier == "pub(crate)"
    })
}

/// The methods an endpoint is spelled with, as `METHOD /template`.
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

fn resolve(
    literal: &str,
    kind: Option<&str>,
    response: &CheckoutEvidence,
    documents: &[DocumentKey],
    context: Option<&ArchitectureContext>,
    endpoints: Option<&ArchitectureEndpointInventory>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Vec<Target>> {
    let mut targets = Vec::new();
    let wanted = |name| kind.is_none_or(|kind| kind == name);
    // A `pub use` re-export the module path names whose chain passed the resolver's bound.
    let mut bounded = false;
    // The `use a::B as C` alias declarations a proved re-export stands for.
    let mut aliases = BTreeMap::new();
    if wanted("symbol") {
        // Keep all literal matches, plus the proved module-path, associated-item and
        // re-export matches.
        let mut named = BTreeSet::new();
        let (keys, associated) = match rust_module_path(literal) {
            Some(path) => {
                let context = context.context("store_unavailable: architecture context absent")?;
                let keys = context.rust_module_path_keys(path, &mut *check)?;
                let mut associated =
                    context.rust_associated_items(response, path, literal != path, check)?;
                // #1712: a derived key a module's `pub use` binds names the declarations
                // its import proved, by document and syntax ID like an associated item, in
                // place of the alias declaration of a renaming import.
                let reexported = context.rust_reexported(&keys, &mut *check)?;
                bounded = reexported.bounded;
                aliases = reexported.aliases;
                named = reexported.keys;
                for (document, ids) in reexported.declarations {
                    check()?;
                    associated.entry(document).or_default().extend(ids);
                }
                (keys, associated)
            }
            None => Default::default(),
        };
        let found = response.mcp_resolve_native_with(literal, &keys, &associated, None, check)?;
        let mut seen = BTreeSet::new();
        for found in found.symbols {
            check()?;
            if let Some(key) = spelled(&found, &keys) {
                named.insert(key);
            }
            push_symbol(&mut targets, &mut seen, &aliases, found);
        }
        // #1717: a derived key that names nothing, not even through a named re-export,
        // names what its module's `pub` globs bring in, hop by hop.
        let mut frontier = unnamed(keys, &named);
        let mut hop = 0;
        while !frontier.is_empty() {
            let context = context.context("store_unavailable: architecture context absent")?;
            let step = context.rust_glob_step(&frontier, &mut *check)?;
            bounded |= step.bounded;
            if step.keys.is_empty() {
                break;
            }
            hop += 1;
            if hop > crate::references::FOLLOW {
                bounded = true;
                break;
            }
            let reexported = context.rust_reexported(&step.keys, &mut *check)?;
            bounded |= reexported.bounded;
            let mut named = reexported.keys;
            for (document, ids) in reexported.aliases {
                check()?;
                aliases.entry(document).or_default().extend(ids);
            }
            let found = response.mcp_resolve_native_with(
                "",
                &step.keys,
                &reexported.declarations,
                None,
                check,
            )?;
            for found in found.symbols {
                check()?;
                let declaration = &found.symbol.declaration;
                let target = reexported
                    .declarations
                    .get(&*declaration.document)
                    .is_some_and(|ids| ids.contains(&declaration.syntax_id));
                let key = spelled(&found, &step.keys);
                // Any item of that name shadows the source module's own globs; a glob
                // brings in only the `pub` and `pub(crate)` ones.
                let visible = key.is_some() && exported(declaration);
                named.extend(key);
                if target || visible {
                    push_symbol(&mut targets, &mut seen, &aliases, found);
                }
            }
            frontier = unnamed(step.keys, &named);
        }
    }
    if wanted("file") {
        for document in documents.iter().filter(|document| document.path == literal) {
            targets.push(Target {
                candidate: candidate(
                    "file",
                    &document.path,
                    &document.path,
                    json!({"document":document}),
                ),
                symbol: None,
                document: Some(document.clone()),
                ordinal: None,
            });
        }
    }
    if wanted("directory")
        && !literal.ends_with('/')
        && documents
            .iter()
            .any(|document| in_directory(&document.path, literal))
    {
        targets.push(Target {
            candidate: candidate("directory", literal, literal, json!({"path":literal})),
            symbol: None,
            document: None,
            ordinal: None,
        });
    }
    if wanted("endpoint") {
        for endpoint in &endpoints
            .context("store_unavailable: endpoint inventory absent")?
            .items
        {
            check()?;
            let value = &endpoint.value;
            let Some(method) = value["method"].as_str() else {
                continue;
            };
            let Some(template) = value["pathTemplate"].as_str() else {
                continue;
            };
            if !METHODS.contains(&method) || literal != format!("{method} {template}") {
                continue;
            }
            let path = endpoint
                .handler
                .as_ref()
                .and_then(|handler| handler["document"]["path"].as_str())
                .or_else(|| {
                    endpoint
                        .sites
                        .first()
                        .map(|site| site.document.path.as_str())
                })
                .context("store_unavailable: endpoint location absent")?;
            let descriptor = context
                .context("store_unavailable: architecture context absent")?
                .configuration()
                .descriptor();
            targets.push(Target {
                candidate: candidate(
                    "endpoint",
                    path,
                    literal,
                    identity(endpoint.ordinal, &descriptor),
                ),
                symbol: None,
                document: None,
                ordinal: Some(endpoint.ordinal),
            });
        }
    }
    if wanted("layer") || wanted("app") {
        let context = context.context("store_unavailable: architecture context absent")?;
        let descriptor = context.configuration().descriptor();
        let apps = context.apps()["items"]
            .as_array()
            .context("store_unavailable: apps absent")?;
        if wanted("layer") {
            for layer in context.layers() {
                check()?;
                let selectors = layer.apps.iter().flat_map(|ordinal| {
                    let app = &apps[*ordinal];
                    [app["name"].as_str(), app["manifest"].as_str()]
                        .into_iter()
                        .flatten()
                });
                if crate::rules::names_layer(literal, &layer.name, selectors) {
                    targets.push(Target {
                        candidate: candidate(
                            "layer",
                            ".trellis/rules.toml",
                            &layer.name,
                            identity(layer.ordinal, &descriptor),
                        ),
                        symbol: None,
                        document: None,
                        ordinal: Some(layer.ordinal),
                    });
                }
            }
        }
        if wanted("app") {
            for (ordinal, app) in apps.iter().enumerate() {
                check()?;
                if app["name"] != literal && app["manifest"] != literal {
                    continue;
                }
                let path = app["manifest"].as_str().unwrap_or(".trellis/rules.toml");
                let key = app["manifest"]
                    .as_str()
                    .or_else(|| app["name"].as_str())
                    .context("store_unavailable: app selector absent")?;
                targets.push(Target {
                    candidate: candidate("app", path, key, identity(ordinal, &descriptor)),
                    symbol: None,
                    document: None,
                    ordinal: Some(ordinal),
                });
            }
        }
    }
    targets.sort_by_cached_key(|target| {
        let value = &target.candidate;
        (
            KINDS
                .iter()
                .position(|kind| Some(*kind) == value["kind"].as_str())
                .unwrap_or(KINDS.len()),
            value["path"].as_str().unwrap_or_default().to_owned(),
            value["lookupKey"].as_str().unwrap_or_default().to_owned(),
            serde_json::to_string(&value["identity"]).expect("JSON identity"),
        )
    });
    // A chain past its bound could name what the lookup would otherwise miss; it never
    // overrides a target found by other means (#1712).
    ensure!(
        !bounded || !targets.is_empty(),
        "bounded_work: Explore Rust re-export chain"
    );
    Ok(targets)
}

/// The indexed symbols and files `literal` names, as Explore resolves and orders them, each as
/// Explore's candidate (#1869). `documents` is the index's; a file outside it is no target.
pub(in crate::mcp) fn showable(
    literal: &str,
    kind: Option<&str>,
    runtime: &CheckoutRuntime,
    response: &CheckoutEvidence,
    documents: &[DocumentKey],
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    for wanted in ["symbol", "file"] {
        if kind.is_some_and(|kind| kind != wanted) {
            continue;
        }
        // Only a crate-relative Rust module path resolves through the architecture core.
        let context = if wanted == "symbol" && rust_module_path(literal).is_some() {
            let configuration = response.capture_architecture_configuration(true)?;
            Some(runtime.explore_architecture_context(response, configuration, check)?)
        } else {
            None
        };
        let targets = resolve(
            literal,
            Some(wanted),
            response,
            documents,
            context.as_ref(),
            None,
            check,
        )?;
        found.extend(targets.into_iter().map(|target| target.candidate));
    }
    Ok(found)
}

fn source_set(
    documents: &[DocumentKey],
    args: &serde_json::Map<String, Value>,
) -> Result<BTreeSet<DocumentKey>> {
    let Some(globs) = source_globs(args)? else {
        return Ok(documents.iter().cloned().collect());
    };
    Ok(documents
        .iter()
        .filter(|document| globs.is_match(&document.path))
        .cloned()
        .collect())
}

/// The call's `paths`, or `None` when it selects every source.
fn source_globs(args: &serde_json::Map<String, Value>) -> Result<Option<globset::GlobSet>> {
    let patterns = args.get("paths").and_then(Value::as_array);
    if patterns.is_none_or(Vec::is_empty) {
        return Ok(None);
    }
    let mut builder = globset::GlobSetBuilder::new();
    for pattern in patterns.into_iter().flatten() {
        builder.add(
            globset::GlobBuilder::new(pattern.as_str().context("invalid_request: paths")?)
                .literal_separator(true)
                .build()?,
        );
    }
    Ok(Some(builder.build()?))
}

/// Whether answering `aspect` of a target of this kind reads the published architecture core.
/// Every kind but a symbol, file, directory or the workspace is itself resolved from it.
/// Without a rules file (`ruled` is false) their `rules` is left out, so it waits for nothing
/// (#1940).
pub(super) fn waits_for_core(kind: &str, literal: &str, aspect: &str, ruled: bool) -> bool {
    match kind {
        "file" | "directory" | "workspace" if aspect == "rules" && !ruled => false,
        // A Rust module path resolves through the core's proved module tree (#1671).
        "symbol" => aspect == "endpoints" || rust_module_path(literal).is_some(),
        "file" => matches!(aspect, "declaration" | "references" | "rules" | "endpoints"),
        "directory" => matches!(
            aspect,
            "declaration" | "references" | "rules" | "endpoints" | "structure"
        ),
        "workspace" => matches!(aspect, "rules" | "endpoints" | "structure"),
        _ => true,
    }
}

/// Whether a call reads the core before it resolves `literal`, with or without a rules file.
/// Without a kind, a declaration may still be answered without it (#2134).
fn needs_core(
    kind: Option<&str>,
    literal: &str,
    aspects: Option<&Vec<Value>>,
    ruled: bool,
) -> bool {
    match (kind, aspects) {
        // A directory's `structure` takes the core itself, whatever its rules file says.
        (Some(kind), Some(aspects)) => aspects.iter().filter_map(Value::as_str).any(|aspect| {
            !(kind == "directory" && aspect == "structure")
                && waits_for_core(kind, literal, aspect, ruled)
        }),
        (Some("symbol"), None) => rust_module_path(literal).is_some(),
        _ => true,
    }
}

/// The core a call of Explore or show needs under `rules`, as far as its arguments tell (#2182).
/// A file counts as still indexed. Explore's read and its answer at the deadline both go by it.
pub(in crate::mcp) fn core_need(
    args: &serde_json::Map<String, Value>,
    rules: RulesFile<'_>,
) -> CoreNeed {
    let Some(literal) = args.get("target").and_then(Value::as_str) else {
        return CoreNeed::No;
    };
    let aspects = args.get("aspects").and_then(Value::as_array);
    let ruled = !matches!(rules, RulesFile::Missing);
    let instance = args.get("instance");
    let kind = match args.get("kind").and_then(Value::as_str) {
        Some("endpoint") => Some("endpoint"),
        // Without that kind, an instance is a rule's (#1705).
        _ if instance.is_some() => Some("rule"),
        kind => kind,
    };
    let needed = needs_core(kind, literal, aspects, ruled);
    match kind {
        // A directory's `structure` reads no rules, also when their file does not load (#1783).
        Some("directory")
            if !needed
                && aspects.is_some_and(|aspects| aspects.iter().any(|a| a == "structure")) =>
        {
            CoreNeed::Mapped
        }
        _ if !needed || matches!(rules, RulesFile::Broken) => CoreNeed::No,
        // The overview waits for nothing.
        Some("workspace") if aspects.is_none() => CoreNeed::No,
        // The read fails with `rules_not_found` (#1940).
        Some("rule") if !ruled && (instance.is_some() || BUILT_IN_RULES.contains(&literal)) => {
            CoreNeed::No
        }
        // An instance of another rules file is a conflict.
        Some("endpoint")
            if instance.is_some_and(|route| {
                let hash = match rules {
                    RulesFile::Hash(hash) => Some(hash),
                    _ => None,
                };
                route["configuration"]["contentHash"].as_str() != hash
            }) =>
        {
            CoreNeed::No
        }
        // The name of a declaration can be answered without the core (#2134).
        None if !needs_core(Some("symbol"), literal, aspects, ruled) => CoreNeed::Unknown,
        _ => CoreNeed::Exact,
    }
}

/// Whether `literal`, which names a declaration, may name something else too (#2134), judged
/// without the core: a file or directory, an endpoint, an app or a layer. What cannot be judged,
/// a work bound or rules that do not fit the checkout, may: the build reports it.
fn may_name_more(
    literal: &str,
    response: &CheckoutEvidence,
    configuration: &ArchitectureConfiguration,
    documents: &[DocumentKey],
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<bool> {
    if documents
        .iter()
        .any(|document| document.path == literal || in_directory(&document.path, literal))
        || literal
            .split_once(' ')
            .is_some_and(|(method, _)| METHODS.contains(&method))
    {
        return Ok(true);
    }
    match response.names_app_or_layer(configuration, documents, literal, check) {
        Err(error)
            if crate::rules::diagnostic(&error).is_some()
                || error.to_string().starts_with("bounded_work") =>
        {
            Ok(true)
        }
        named => named,
    }
}

/// Whether the core is missing only because its build still runs or failed for good, so what
/// needs no core can be answered (#1939). Corruption, contention, wrong rules, a released
/// checkout and a build that will be tried again stay failures.
fn only_core_missing(error: &anyhow::Error) -> bool {
    use crate::http::architecture::{ArchitectureBuilding, BuildFailed};
    error.is::<ArchitectureBuilding>() || error.is::<BuildFailed>()
}

/// Whether `literal` is a built-in rule's name or an authored one's.
fn names_rule(literal: &str, configuration: &ArchitectureConfiguration) -> bool {
    BUILT_IN_RULES.contains(&literal) || configuration.has_rule_name(literal)
}

/// #1940: how an answer leaves out `rules` when the checkout has no rules file.
fn no_rules_file() -> Value {
    json!({"aspect":"rules","reason":"rules_not_found"})
}

/// Whether the call gave a `paths` filter.
fn filtered(args: &serde_json::Map<String, Value>) -> bool {
    args.get("paths")
        .and_then(Value::as_array)
        .is_some_and(|paths| !paths.is_empty())
}

/// #1856: each of a section's relations that had no document to search, as its message and its
/// completeness's pointer. An index without `documents` has none for any (#1863). Otherwise
/// `sources`, which the caller's `paths` selected when `filtered`, may leave none: callers are
/// searched in the declaration's language (JavaScript and TypeScript are one, #2005), callees in
/// its own document, outbound references in the target's files (`members`) and inbound ones in
/// every source. A target without files has an empty relation, whatever the filter.
fn unsearched(
    rows: &Rows,
    meta: &Value,
    filtered: bool,
    documents: &[DocumentKey],
    sources: &BTreeSet<DocumentKey>,
    members: &BTreeSet<DocumentKey>,
) -> Vec<project::NoFile> {
    use crate::references::completeness::{NO_FILES, no_relation_file};
    let relations = [
        (
            "out",
            "outbound references",
            "/references/out/completeness",
            members.is_disjoint(sources),
        ),
        (
            "in",
            "inbound references",
            "/references/in/completeness",
            sources.is_empty(),
        ),
        (
            "users",
            "observed users",
            "/references/users/completeness",
            sources.is_empty(),
        ),
    ]
    .into_iter()
    .filter(|(view, ..)| !meta["references"][*view].is_null());
    if documents.is_empty() {
        return relations
            .map(|(_, _, pointer, _)| project::NoFile {
                pointer: Some(pointer),
                code: "indexEmpty",
                message: NO_FILES.into(),
            })
            .collect();
    }
    if !filtered {
        return Vec::new();
    }
    let mut unsearched = Vec::new();
    match rows {
        Rows::Incoming { facts, .. } => {
            let owner = &facts.relation.selected.selected.declaration.document;
            if !sources.iter().any(|source| {
                source.source_set_id == owner.source_set_id
                    && crate::semantic_records::language_group(&owner.language)
                        .contains(&source.language.as_str())
            }) {
                unsearched.push(("callers", "/native/incoming/completeness"));
            }
        }
        Rows::Outgoing { facts, .. }
            if !sources.contains(&facts.owner.selected.declaration.document) =>
        {
            unsearched.push(("callees", "/native/outgoing/completeness"));
        }
        _ => {}
    }
    unsearched.extend(
        relations
            .filter(|(.., unselected)| *unselected && !members.is_empty())
            .map(|(_, relation, pointer, _)| (relation, pointer)),
    );
    unsearched
        .into_iter()
        .map(|(relation, pointer)| project::NoFile {
            pointer: Some(pointer),
            code: "noFileSelected",
            message: no_relation_file(relation),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn attempt(
    cx: ReadCx<'_>,
    args: &serde_json::Map<String, Value>,
    runtime: &CheckoutRuntime,
    response: &CheckoutEvidence,
    sampled: bool,
    pin: crate::model::IndexPin,
    check: &mut (impl FnMut() -> Result<()> + Send),
    #[cfg(feature = "test-support")] hook: Option<&super::TestHook>,
) -> Result<Value> {
    if args.get("kind").and_then(Value::as_str) == Some("workspace") {
        return workspace_attempt(
            cx,
            args,
            runtime,
            response,
            sampled,
            pin,
            check,
            #[cfg(feature = "test-support")]
            hook,
        );
    }
    let kind = args.get("kind").and_then(Value::as_str);
    // #1783: with kind `endpoint` an instance is one route's identity; else it is a rule's
    // (#1705), whose kind may be left out.
    let (route, instance) = match args.get("instance") {
        Some(identity) if kind == Some("endpoint") => (Some(identity), None),
        instance => (None, instance),
    };
    let kind = if instance.is_some() {
        Some("rule")
    } else {
        kind
    };
    let compact = args.get("detail").and_then(Value::as_str) != Some("full");
    let explicit = args.get("aspects").and_then(Value::as_array);
    let requested =
        |aspect| explicit.is_none_or(|aspects| aspects.iter().any(|value| value == aspect));
    let literal = args["target"]
        .as_str()
        .context("invalid_request: literal target")?;
    let documents = response.mcp_native_documents(None, check)?;
    if kind == Some("file") && !documents.iter().any(|document| document.path == literal) {
        return prospective_attempt(cx, args, response, sampled, pin, literal, check);
    }
    let strict = needs_core(kind, literal, explicit, true)
        || explicit.is_some_and(|aspects| aspects.iter().any(|aspect| aspect == "rules"));
    let configuration = response.capture_architecture_configuration(strict)?;
    let ruled = configuration.config().is_some();
    cx.ruled.store(ruled, std::sync::atomic::Ordering::Relaxed);
    // #1940: without a rules file a rule target fails, whatever its aspects, and that is known
    // before the core is.
    let explicit_rule =
        kind == Some("rule") && (instance.is_some() || names_rule(literal, &configuration));
    ensure!(ruled || !explicit_rule, "rules_not_found");
    let rules = configuration.config().map_or(RulesFile::Missing, |config| {
        RulesFile::Hash(&config.content_hash)
    });
    let need = core_need(args, rules);
    let core_needed = matches!(need, CoreNeed::Exact | CoreNeed::Unknown);
    let declaration = need == CoreNeed::Unknown;
    let descriptor = configuration.descriptor();
    if let Some(route) = route {
        let hash = |configuration: &Value| configuration["contentHash"].clone();
        ensure!(
            hash(&route["configuration"]) == descriptor.as_ref().map_or(Value::Null, hash),
            "revision conflict: endpoint instance of another rules file"
        );
    }
    let wants_endpoints = kind.is_none()
        || kind == Some("endpoint")
        || (explicit.is_some() && requested("endpoints") && kind != Some("rule"));
    let configuration = std::sync::Arc::new(configuration);
    let (context, endpoint_inventory, kind) = if core_needed {
        // A core can be published with a part that failed, so all this read needs of it is
        // read before a missing one is judged (#2134).
        let published = runtime
            .explore_architecture_core(response, &configuration, false, check)
            .and_then(|core| {
                let context =
                    ArchitectureContext::from_published(configuration.clone(), core, check)?;
                let endpoints = wants_endpoints
                    .then(|| context.endpoints(check))
                    .transpose()?;
                Ok((context, endpoints))
            });
        match published {
            Ok((context, endpoints)) => (Some(context), endpoints, kind),
            // #1939, #2134: what names a declaration and nothing else is a symbol without the
            // core.
            Err(error)
                if declaration
                    && only_core_missing(&error)
                    && !resolve(
                        literal,
                        Some("symbol"),
                        response,
                        &documents,
                        None,
                        None,
                        check,
                    )?
                    .is_empty()
                    && !may_name_more(literal, response, &configuration, &documents, check)? =>
            {
                (None, None, Some("symbol"))
            }
            Err(error) => return Err(error),
        }
    } else {
        (None, None, kind)
    };
    let configuration = &*configuration;
    #[cfg(feature = "test-support")]
    if let Some(hook) = hook {
        hook(super::Stage::Captured);
    }
    let mut targets = resolve(
        literal,
        kind,
        response,
        &documents,
        context.as_ref(),
        endpoint_inventory.as_ref(),
        check,
    )?;
    if let Some(route) = route {
        let ordinal = crate::mcp::wire::uint(&route["ordinal"]);
        targets.retain(|target| target.ordinal.map(|ordinal| ordinal as u64) == ordinal);
        ensure!(!targets.is_empty(), "not_found: endpoint instance");
    }
    // #1705: a rule is a target only when no other kind resolves, or by `kind:"rule"`.
    if targets.is_empty()
        && kind.is_none_or(|kind| kind == "rule")
        && (instance.is_some() || names_rule(literal, configuration))
    {
        // A rule named without a kind: only now is it known that nothing else has the name.
        ensure!(ruled, "rules_not_found");
        let mut identity = json!({"rule":literal,"configuration":descriptor});
        if let Some(instance) = instance {
            identity["instance"] = instance.clone();
        }
        targets.push(Target {
            candidate: candidate("rule", ".trellis/rules.toml", literal, identity),
            symbol: None,
            document: None,
            ordinal: None,
        });
    }
    if targets.is_empty() {
        return super::lookup_failure::answer(
            cx.id,
            literal,
            kind,
            response,
            &documents,
            configuration,
            check,
        );
    }
    let tiers = response.mcp_language_tiers()?;
    let frame = Frame {
        id: cx.id,
        root: cx.root,
        sampled,
        edits_not_indexed: response.edits_not_indexed(),
        pin,
        modern: cx.modern,
        tiers: &tiers,
        compact,
        text_results: cx.text_results,
    };
    let offset = args
        .get("offset")
        .and_then(crate::mcp::wire::uint)
        .unwrap_or(0) as usize;
    let limit = args
        .get("limit")
        .and_then(crate::mcp::wire::uint)
        .map(|value| value as usize);
    if targets.len() > 1 {
        return frame.candidates(
            &targets
                .into_iter()
                .map(|target| target.candidate)
                .collect::<Vec<_>>(),
            offset,
            limit.unwrap_or(20),
        );
    }
    let target = targets.pop().expect("one resolved target");
    let sources = source_set(&documents, args)?;
    let filtered = filtered(args);
    let source_paths: BTreeSet<_> = sources
        .iter()
        .map(|document| document.path.clone())
        .collect();
    #[cfg(feature = "test-support")]
    if let Some(hook) = hook {
        hook(super::Stage::Resolved);
    }
    let kind = target.candidate["kind"].as_str().expect("closed kind");
    let endpoint = if kind == "endpoint" {
        Some(
            &endpoint_inventory
                .as_ref()
                .context("store_unavailable: endpoint inventory absent")?
                .items[target
                .ordinal
                .context("store_unavailable: endpoint ordinal absent")?],
        )
    } else {
        None
    };
    let handler = endpoint.and_then(|endpoint| endpoint.handler.as_ref());
    let handler_document = handler
        .map(|handler| serde_json::from_value::<DocumentKey>(handler["document"].clone()))
        .transpose()?;
    let symbol = target
        .symbol
        .as_deref()
        .or_else(|| handler.and_then(|handler| handler["syntaxId"].as_str()));
    let declaration = symbol
        .map(|symbol| response.mcp_declaration_with_lines(symbol, None, false))
        .transpose()?
        .flatten();
    let callable = declaration.as_ref().is_some_and(|declaration| {
        matches!(
            declaration.selected.declaration.kind.as_str(),
            "function" | "method"
        )
    });
    let mut requested: Vec<&str> = explicit
        .map(|aspects| aspects.iter().filter_map(Value::as_str).collect())
        .unwrap_or_else(|| defaults(kind, callable).to_vec());
    // #2172: a symbol's references are in its callers section.
    let in_callers = kind == "symbol" && requested.contains(&"references");
    if in_callers {
        requested.push("callers");
    }
    let has_handler = handler.is_some() && symbol.is_some() && declaration.is_some();
    let members: BTreeSet<DocumentKey> = match kind {
        "symbol" | "file" => target.document.iter().cloned().collect(),
        "directory" => documents
            .iter()
            .filter(|document| in_directory(&document.path, literal))
            .cloned()
            .collect(),
        "endpoint" => handler_document.iter().cloned().collect(),
        "layer" | "app" => context
            .as_ref()
            .context("store_unavailable: membership context absent")?
            .memberships()
            .iter()
            .filter(|member| {
                if kind == "layer" {
                    member.layer == target.ordinal
                } else {
                    member.app == target.ordinal
                }
            })
            .map(|member| member.document.clone())
            .collect(),
        _ => BTreeSet::new(),
    };
    let included: BTreeSet<_> = members.intersection(&sources).cloned().collect();
    let included_paths: BTreeSet<_> = included
        .iter()
        .map(|document| document.path.clone())
        .collect();
    let member_paths: BTreeSet<_> = members
        .iter()
        .map(|document| document.path.clone())
        .collect();
    let mut sections = Vec::new();
    let mut omitted = Vec::new();
    for aspect in ASPECTS {
        check()?;
        if !requested.contains(&aspect) {
            omitted.push(json!({"aspect":aspect,"reason":"not_requested"}));
            continue;
        }
        if aspect == "references" && in_callers {
            omitted.push(json!({"aspect":aspect,"reason":"in_callers",
                "note":"The calls and uses that Trellis lists are in `callers`. More can be on the next page or missing, even with status `complete`."}));
            continue;
        }
        if !applicable(kind, aspect, has_handler) {
            omitted.push(json!({"aspect":aspect,"reason":"not_applicable"}));
            continue;
        }
        if aspect == "rules" && !ruled {
            omitted.push(no_rules_file());
            continue;
        }
        // #1705: an explained instance's `limit` is its evidence sample, as explain's; it bounds
        // a page of declaration groups too (#1903).
        let whole = |instance: &Value| instance.get("groupBy").is_none();
        let effective_limit = match limit {
            Some(limit) if !instance.is_some_and(whole) => limit,
            _ if matches!(aspect, "callers" | "callees") => 6,
            _ => 20,
        };
        let mut meta = project::meta();
        let rows = match aspect {
            "metrics" => metrics_section(
                args,
                runtime,
                response,
                context.as_ref(),
                &included,
                compact,
                offset,
                effective_limit,
                &mut meta,
                check,
            )?,
            "declaration" => {
                let mut rows = Vec::new();
                let mut declarations = Vec::new();
                let mut indices = Vec::new();
                let mut scope = None;
                if kind == "symbol" || kind == "endpoint" {
                    if !included.is_empty() {
                        if let Some(endpoint) = endpoint {
                            rows.push(tagged("handler", endpoint.value["handler"].clone()));
                            indices.push(None);
                        }
                        if let Some(declaration) = &declaration {
                            rows.push(tagged(
                                "declaration",
                                json!({"document":declaration.selected.declaration.document}),
                            ));
                            indices.push(Some(0));
                            declarations.push(declaration.clone());
                        }
                    }
                    if let Some(endpoint) = endpoint {
                        meta["endpoints"] = json!({"query":endpoint_inventory.as_ref().expect("endpoint inventory").header,
                            "target":project::header(&endpoint.row(true),&["callSites"])});
                        if declaration.is_some() {
                            meta["native"] = json!({});
                        }
                        meta["labels"] = architecture_labels(
                            &endpoint_inventory
                                .as_ref()
                                .expect("endpoint inventory")
                                .header,
                            false,
                        );
                    }
                } else {
                    let context = context
                        .as_ref()
                        .context("store_unavailable: declaration membership context absent")?;
                    // #2183: a page shows at most `effective_limit` rows, and a blocked row's
                    // continuation probes one more, so only these are read.
                    let window = offset..offset.saturating_add(effective_limit + 1);
                    let (counts, found) = response.mcp_native_declaration_rows(
                        &included,
                        kind != "file",
                        window.clone(),
                        None,
                        check,
                    )?;
                    if !included.is_empty() {
                        scope = Some(found.scope);
                    }
                    for symbol in found.symbols {
                        let selected = McpDeclaration {
                            coverage: vec![symbol.symbol.coverage],
                            provenance: found
                                .provenance
                                .iter()
                                .filter(|proof| {
                                    *proof.id == *symbol.symbol.declaration.provenance_id
                                })
                                .cloned()
                                .collect(),
                            declaration: symbol.symbol.declaration,
                            content_hash: symbol.symbol.content_hash,
                            pin: found.pin,
                        };
                        declarations.push(McpDeclarationWithLines {
                            selected,
                            source: symbol.source,
                            body: None,
                        });
                    }
                    let mut read = 0;
                    for document in &included {
                        rows.push(tagged("membership", membership(context, document)));
                        indices.push(None);
                        for _ in 0..counts.get(document).copied().unwrap_or(0) {
                            let shown = window.contains(&rows.len());
                            indices.push(shown.then_some(read));
                            read += usize::from(shown);
                            rows.push(tagged("declaration", json!({"document":document})));
                        }
                    }
                    meta["rules"] = configured_meta(descriptor.clone());
                }
                Rows::Declarations {
                    rows,
                    declarations,
                    indices,
                    scope,
                }
            }
            "callers" if kind == "endpoint" => {
                let endpoint = endpoint.expect("endpoint target");
                meta["endpoints"] = json!({"query":endpoint_inventory.as_ref().expect("endpoint inventory").header,
                    "target":project::header(&endpoint.row(true),&["callSites"])});
                meta["labels"] = architecture_labels(
                    &endpoint_inventory
                        .as_ref()
                        .expect("endpoint inventory")
                        .header,
                    false,
                );
                Rows::Values(endpoint.scoped_sites(&source_paths).into_iter().map(|site|
                    tagged("endpoint_site",json!({"endpoint":identity(endpoint.ordinal,&descriptor),"site":site.value}))).collect())
            }
            "callers" => {
                let symbol = symbol.context("not_found")?;
                let mut facts = response
                    .mcp_native_incoming(symbol, None, None, Some(&sources), check)?
                    .context("not_found")?;
                let own = js_ts_file(response, pin, &mut facts.relation, check)?;
                let semantic = response.mcp_native_incoming_semantics(&mut facts, check)?;
                let native = facts.relation.calls.len();
                let tally = crate::mcp::projection::tally_callers(&facts.relation, &semantic);
                let proven = tally.bound as usize;
                let candidates = crate::mcp::readers::gap_candidates(&facts.relation.unmeasured);
                let references = response.mcp_producer_references(
                    pin,
                    None,
                    GraphDirection::Callers,
                    &[&facts.relation.selected.selected.declaration],
                    &McpReferenceScope {
                        documents: Some(&sources),
                        candidates: &candidates,
                        window: reference_window(offset, effective_limit, proven),
                        between: native - proven,
                        other_name: facts.relation.targets.other_name(),
                        ..Default::default()
                    },
                    check,
                )?;
                let stream = project::Stream::new(proven, native, &references);
                // #1671: a compact caller row names its caller by the key Explore accepts.
                // A page never extends past the requested window, so only its callers need one.
                let keys = if compact {
                    let window = stream.native(&(offset..offset.saturating_add(effective_limit)));
                    let callers: Vec<_> = facts.relation.calls[window]
                        .iter()
                        .map(|call| &call.caller)
                        .collect();
                    let mut keys = response.mcp_stable_lookup_keys(callers.iter().copied(), pin)?;
                    // #1852: a closure takes the key of its nearest named function.
                    keys.extend(response.mcp_closure_lookup_keys(callers, pin)?);
                    keys
                } else {
                    BTreeMap::new()
                };
                let declaration = &facts.relation.selected.selected.declaration;
                // #2116: only these are used by a call. Without a name to search for (`lookup_key`),
                // no file was searched for the calls either.
                let callable = declaration.is_called();
                // #2059: with the variable's file, what only its text says of it.
                let constant = own.filter(|_| declaration.kind == "variable");
                // #2116: every declaration but a closure, also one that no call has to name.
                let mut mostly_uses = None;
                let uses = if !crate::closures::is_closure(declaration) {
                    let window = reference_window(offset, effective_limit, stream.len());
                    let mut uses =
                        response.mcp_uses(pin, declaration, &sources, &facts, window, check)?;
                    let mut calls = callable;
                    if let Some((own, mut tree)) = constant {
                        calls = crate::closures::function_constants(
                            own.declarations.iter().collect(),
                            own.file.text.as_bytes(),
                        )
                        .iter()
                        .any(|constant| constant.syntax_id == declaration.syntax_id);
                        uses.constant = crate::semantic_import::runs_one_constant(
                            declaration,
                            &own.declarations,
                            own.file.text.as_bytes(),
                            &mut tree,
                            check,
                        )?;
                    }
                    if !calls {
                        let missing = uses.unchecked_files > 0 || uses.older > 0 || uses.too_many;
                        mostly_uses = Some(if missing {
                            OtherUses::NotChecked
                        } else {
                            OtherUses::Checked
                        });
                    }
                    Some(Box::new(uses))
                } else {
                    None
                };
                facts.relation.targets.mostly_uses = mostly_uses;
                Rows::Incoming {
                    tally,
                    facts: Box::new(facts),
                    semantic,
                    keys,
                    references,
                    uses,
                }
            }
            "callees" => {
                let mut facts = response
                    .mcp_native_outgoing(
                        symbol.context("not_found")?,
                        None,
                        Some(&sources),
                        &|| runtime.mcp_clock_now(),
                        cx.deadline,
                        check,
                    )?
                    .context("not_found")?;
                let range: Option<crate::native_records::Range> = handler
                    .map(|handler| serde_json::from_value(handler["range"].clone()))
                    .transpose()?;
                if let Some(range) = &range {
                    facts.calls.retain(|call| {
                        call.selected.call.range.start >= range.start
                            && call.selected.call.range.end <= range.end
                    });
                }
                let semantic = response.mcp_native_call_semantics(
                    None,
                    &facts.owner.selected.declaration.document,
                    facts.calls.iter().map(|call| &call.selected.call),
                    facts.calls.iter().flat_map(|call| {
                        std::iter::once(call.selected.call.document.as_ref()).chain(
                            call.selected
                                .candidates
                                .iter()
                                .map(|hint| hint.declaration.document.as_ref()),
                        )
                    }),
                    check,
                )?;
                if let Some(endpoint) = endpoint {
                    meta["endpoints"] = json!({"query":endpoint_inventory.as_ref().expect("endpoint inventory").header,
                        "target":project::header(&endpoint.row(true),&["callSites"])});
                    meta["labels"] = architecture_labels(
                        &endpoint_inventory
                            .as_ref()
                            .expect("endpoint inventory")
                            .header,
                        false,
                    );
                }
                let owner = &facts.owner.selected.declaration;
                let subjects = [owner];
                let subjects = if sources.contains(&owner.document) {
                    &subjects[..]
                } else {
                    &[]
                };
                let references = response.mcp_producer_references(
                    pin,
                    None,
                    GraphDirection::Callees,
                    subjects,
                    &McpReferenceScope {
                        range: range.as_ref(),
                        window: reference_window(offset, effective_limit, facts.calls.len()),
                        ..Default::default()
                    },
                    check,
                )?;
                Rows::Outgoing {
                    tally: crate::mcp::projection::tally_callees(facts.calls.len(), &semantic),
                    facts: Box::new(facts),
                    semantic,
                    references,
                }
            }
            "references" => {
                let context = context
                    .as_ref()
                    .context("store_unavailable: references context absent")?;
                let mut documents = crate::references::DisplayDocuments::new(true);
                let (mut out, mut incoming) =
                    crate::references::mark_recovered_display_sites(|| {
                        context.display_references(
                            response,
                            &source_paths,
                            &member_paths,
                            limit.unwrap_or(5),
                            &mut documents,
                            check,
                        )
                    })?;
                architecture::public_data(&mut out);
                architecture::public_data(&mut incoming);
                let removed = [
                    "modules",
                    "externalPackages",
                    "production",
                    "tests",
                    "unresolved",
                    "groups",
                    "page",
                ];
                meta["references"] = json!({"out":project::header(&out,&removed),
                    "in":project::header(&incoming,&removed),"users":null});
                let semantic = architecture::uses_semantic_evidence(&out)
                    || architecture::uses_semantic_evidence(&incoming);
                // #1688: each direction is partial and warns only from its own
                // completeness; the section combines them under the section rules.
                meta["labels"] = project::label_union(
                    &architecture_labels(&out, semantic),
                    &architecture_labels(&incoming, semantic),
                )?;
                Rows::References(project::References::new(
                    reference_rows(&out, "out", &members)?,
                    reference_rows(&incoming, "in", &members)?,
                    offset,
                    if compact {
                        Some(&mut meta["references"]["in"])
                    } else {
                        None
                    },
                    documents,
                ))
            }
            "rules" => {
                let mut rows = Vec::new();
                if !included.is_empty() {
                    let paths: Vec<_> = included
                        .iter()
                        .map(|document| document.path.clone())
                        .collect();
                    if let Some(context) = &context {
                        let governance = context.governance(response, &paths, check)?;
                        for index in 0..governance.len() {
                            check()?;
                            rows.push(tagged(
                                "governance",
                                explore_governance(
                                    governance
                                        .row(index)
                                        .context("store_unavailable: governance row absent")?,
                                ),
                            ));
                        }
                    } else {
                        rows.push(tagged(
                            "governance",
                            explore_governance(response.rules_for_configuration(
                                configuration,
                                &paths,
                                check,
                            )?),
                        ));
                    }
                }
                meta["rules"] = configured_meta(descriptor.clone());
                if kind == "symbol" {
                    Rows::Values(rows)
                } else if let Some(instance) = instance {
                    // #1705: the explained instance, evaluated as `trellis rules explain`
                    // evaluates it, from this attempt's captured file and published core.
                    let context = context
                        .as_ref()
                        .context("store_unavailable: checker context absent")?;
                    let mut arguments =
                        json!({"schemaVersion":1,"rule":literal,"target":instance["target"]});
                    let grouped = instance.get("groupBy").is_some();
                    let from = json!(offset);
                    for (field, value) in [
                        ("destination", instance.get("destination")),
                        ("limit", args.get("limit")),
                        ("groupBy", instance.get("groupBy")),
                        ("offset", grouped.then_some(&from)),
                    ] {
                        if let Some(value) = value {
                            arguments[field] = value.clone();
                        }
                    }
                    let mut payload = if grouped {
                        context
                            .explain_groups(response, &arguments, check)
                            .map_err(|error| {
                                if error.is::<crate::rules::DestinationNeeded>() {
                                    anyhow::anyhow!(
                                        "invalid_request: {}",
                                        architecture::NO_DESTINATION
                                    )
                                } else {
                                    error
                                }
                            })?
                    } else {
                        context.explain(&arguments, check)?
                    };
                    architecture::sample_evidence(
                        &mut payload,
                        limit.unwrap_or(super::EXPLAIN_EVIDENCE),
                    );
                    architecture::public_data(&mut payload);
                    // Without `groupBy`, the instance's rows are the page.
                    let groups = if grouped {
                        let total = payload["page"]["total"]
                            .as_u64()
                            .context("store_unavailable: rule group total absent")?;
                        Some(project::RuleGroups {
                            offset,
                            total: total as usize,
                        })
                    } else {
                        None
                    };
                    let at = rows.len();
                    check_section(
                        &mut meta,
                        payload,
                        (rows, at, Vec::new(), Vec::new()),
                        &descriptor,
                        args,
                        true,
                        groups,
                    )
                } else {
                    let context = context
                        .as_ref()
                        .context("store_unavailable: checker context absent")?;
                    let mut dependencies = Vec::new();
                    let at = rows.len();
                    if matches!(kind, "layer" | "app") {
                        let (layer, app) = if kind == "layer" {
                            (target.ordinal, None)
                        } else {
                            (None, target.ordinal)
                        };
                        dependencies =
                            context.dependencies(layer, app, super::DEPENDENCY_ROWS, check)?;
                        let mut users = crate::references::mark_recovered_display_sites(|| {
                            context.display_users(
                                response,
                                &source_paths,
                                &member_paths,
                                limit.unwrap_or(5),
                                check,
                            )
                        })?;
                        architecture::public_data(&mut users);
                        meta["references"] = json!({"out":null,"in":null,"users":project::header(&users,
                            &["modules","externalPackages","production","tests","unresolved","groups","page"])});
                        let member = if kind == "layer" {
                            json!({"kind":"layer","layer":layer_ref(context,target.ordinal.expect("layer ordinal"))})
                        } else {
                            json!({"kind":"app","app":app_ref(context,target.ordinal.expect("app ordinal"))})
                        };
                        for (field, role) in [("production", "production"), ("tests", "test")] {
                            for edge in users[field].as_array().into_iter().flatten() {
                                rows.push(tagged(
                                    "observed_user",
                                    json!({"target":member,"role":role,"value":edge}),
                                ));
                            }
                        }
                    }
                    let payload = if let Some(endpoint) = endpoint {
                        meta["endpoints"] = json!({"query":endpoint_inventory.as_ref().expect("endpoint inventory").header,
                            "target":project::header(&endpoint.row(true),&["callSites"])});
                        context.rules_matching(
                            &source_paths,
                            &mut |row| {
                                row["destination"]["kind"] == "endpoint"
                                    && row["destination"]["method"] == endpoint.value["method"]
                                    && row["destination"]["pathTemplate"]
                                        == endpoint.value["pathTemplate"]
                            },
                            check,
                        )?
                    } else if kind == "rule" {
                        // #1705: the rule's own check rows over the selected sources.
                        context.rules_matching(
                            &source_paths,
                            &mut |row| row["rule"] == literal,
                            check,
                        )?
                    } else if let Some(app) = target.ordinal.filter(|_| kind == "app") {
                        // #1783: the app's own bucket over the selected sources.
                        context.rules_in_app(&source_paths, app, check)?
                    } else {
                        context.rules(&included_paths, check)?
                    };
                    // The checker's public projection, as standalone rules check answers it.
                    let mut payload = payload;
                    architecture::public_data(&mut payload);
                    let layers = (0..context.layers().len())
                        .map(|ordinal| layer_ref(context, ordinal))
                        .collect();
                    check_section(
                        &mut meta,
                        payload,
                        (rows, at, dependencies, layers),
                        &descriptor,
                        args,
                        false,
                        None,
                    )
                }
            }
            "endpoints" => {
                let inventory = endpoint_inventory
                    .as_ref()
                    .context("store_unavailable: endpoint inventory absent")?;
                meta["endpoints"] = json!({"query":inventory.header,"target":null});
                meta["labels"] = architecture_labels(&inventory.header, false);
                let mut rows = Vec::new();
                for endpoint in &inventory.items {
                    let matches = if kind == "endpoint" {
                        Some(endpoint.ordinal) == target.ordinal
                    } else if kind == "symbol" {
                        endpoint.handler.as_ref().is_some_and(|handler| {
                            handler["syntaxId"].as_str() == symbol
                                && target
                                    .document
                                    .as_ref()
                                    .is_some_and(|document| json!(document) == handler["document"])
                        }) || endpoint.sites.iter().any(|site| {
                            site.caller
                                .as_ref()
                                .is_some_and(|caller| caller["syntaxId"].as_str() == symbol)
                                && target.document.as_ref() == Some(&site.document)
                        })
                    } else {
                        endpoint.handler.as_ref().is_some_and(|handler| {
                            member_paths
                                .contains(handler["document"]["path"].as_str().unwrap_or_default())
                        }) || endpoint
                            .sites
                            .iter()
                            .any(|site| member_paths.contains(&site.document.path))
                    };
                    if matches && endpoint.witnessed_by(&source_paths) {
                        rows.push(tagged("endpoint", endpoint.row(kind == "endpoint")));
                    }
                }
                Rows::Values(rows)
            }
            "source" => {
                let document = target
                    .document
                    .as_ref()
                    .or(handler_document.as_ref())
                    .context("store_unavailable: source document absent")?;
                meta["source"] = json!({"document":document,"contentHash":null,"startLine":null,"endLine":null,"totalLines":0});
                let source = if sources.contains(document) {
                    let range = if kind == "file" {
                        None
                    } else if kind == "endpoint" {
                        Some(serde_json::from_value(
                            handler.expect("source handler")["range"].clone(),
                        )?)
                    } else {
                        declaration
                            .as_ref()
                            .map(|declaration| declaration.selected.declaration.range.clone())
                    };
                    let source = response
                        .mcp_native_source_lines(document, range.as_ref(), None, check)?
                        .context("not_found")?;
                    let total = source.total_lines();
                    let first = (total > 0)
                        .then(|| source.line(0))
                        .transpose()?
                        .map(|line| line.start_line);
                    meta["source"] = json!({"document":document,"contentHash":source.content_hash,
                        "startLine":first,"endLine":first.map(|line| line + total as u64 - 1),"totalLines":total});
                    if total > 0 {
                        meta["labels"]["warnings"] = json!([{"code":"syntaxOnly","message":"This answer is syntax-derived","provenanceId":null}]);
                    }
                    Some(source)
                } else {
                    None
                };
                Rows::Source(source)
            }
            "structure" => {
                // #1783: a directory target reads no rules; an app or layer target has the
                // assignment its app view and its members come from.
                let (relation, apps) = if kind == "directory" {
                    let relation = runtime.explore_directory_references(
                        response,
                        configuration,
                        &included_paths,
                        check,
                    )?;
                    (relation, None)
                } else {
                    let context = context
                        .as_ref()
                        .context("store_unavailable: structure context absent")?;
                    (
                        context.structure_references(response, &included_paths, check)?,
                        Some(structure_apps(context)),
                    )
                };
                let grouping = architecture::Grouping {
                    package: false,
                    depth: depth(args),
                    prefix: (kind == "directory" && literal != ".").then(|| literal.to_owned()),
                };
                structure_section(relation, apps, Some(grouping), &mut meta)
            }
            _ => unreachable!("closed aspect"),
        };
        let mut no_file = unsearched(&rows, &meta, filtered, &documents, &sources, &members);
        // #1863: a section that reads the target's files, and says nothing else of why it is
        // empty.
        let reads_target = match aspect {
            "source" => true,
            "declaration" => kind != "endpoint",
            "rules" => kind == "symbol",
            _ => false,
        };
        if filtered && reads_target && included.is_empty() && !members.is_empty() {
            no_file.push(project::NoFile {
                pointer: None,
                code: "noFileSelected",
                message: crate::references::completeness::no_target_file(aspect),
            });
        }
        let offset = match &rows {
            Rows::References(list) => list.start(),
            _ => offset,
        };
        sections.push(Section {
            aspect,
            rows,
            meta,
            compact,
            offset,
            limit: effective_limit,
            architecture: matches!(
                aspect,
                "references" | "rules" | "endpoints" | "metrics" | "structure"
            ),
            pinned: args.contains_key("expectedBasis"),
            no_file,
        });
    }
    check()?;
    #[cfg(feature = "test-support")]
    if let Some(hook) = hook {
        hook(super::Stage::Materialized);
    }
    frame.sections(&target.candidate, &sections, &omitted, check)
}

/// #1783: a file the index does not hold, such as one about to be written, answers what the
/// rules say of its path, as `trellis rules for` does: from the live rules file, the path and
/// the head's manifests. It needs no core, so it never answers `building`.
fn prospective_attempt(
    cx: ReadCx<'_>,
    args: &serde_json::Map<String, Value>,
    response: &CheckoutEvidence,
    sampled: bool,
    pin: crate::model::IndexPin,
    path: &str,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Value> {
    if !crate::rules::valid_rules_for_path(path) {
        let mut failure = crate::mcp::tools::failure(cx.id, "invalid_request");
        failure["error"]["message"] = json!(
            "`target` with kind \"file\" must be a checkout-relative file path, not a glob: no \
             `*` or `?`, no backslash or NUL, no empty, `.` or `..` segment, at most 4096 bytes"
        );
        return Ok(failure);
    }
    let compact = args.get("detail").and_then(Value::as_str) != Some("full");
    let count = |field| {
        args.get(field)
            .and_then(crate::mcp::wire::uint)
            .map(|value| value as usize)
    };
    let requested = |aspect| {
        args.get("aspects")
            .and_then(Value::as_array)
            .map_or(aspect == "rules", |aspects| {
                aspects.iter().any(|value| value == aspect)
            })
    };
    let mut sections = Vec::new();
    let mut omitted = Vec::new();
    for aspect in ASPECTS {
        check()?;
        if !requested(aspect) {
            omitted.push(json!({"aspect":aspect,"reason":"not_requested"}));
            continue;
        }
        if aspect != "rules" {
            omitted.push(json!({"aspect":aspect,"reason":"not_applicable"}));
            continue;
        }
        let configuration = response.capture_architecture_configuration(true)?;
        // As for an indexed file, also when `paths` leaves this one out.
        if configuration.config().is_none() {
            omitted.push(no_rules_file());
            continue;
        }
        let mut meta = project::meta();
        meta["rules"] = configured_meta(configuration.descriptor());
        let mut rows = Vec::new();
        if source_globs(args)?.is_none_or(|globs| globs.is_match(path)) {
            rows.push(tagged(
                "governance",
                explore_governance(response.rules_for_configuration(
                    &configuration,
                    &[path.to_owned()],
                    check,
                )?),
            ));
        }
        sections.push(Section {
            aspect,
            rows: Rows::Values(rows),
            meta,
            compact,
            offset: count("offset").unwrap_or(0),
            limit: count("limit").unwrap_or(20),
            architecture: true,
            pinned: args.contains_key("expectedBasis"),
            no_file: Vec::new(),
        });
    }
    let frame = Frame {
        id: cx.id,
        root: cx.root,
        sampled,
        edits_not_indexed: response.edits_not_indexed(),
        pin,
        modern: cx.modern,
        tiers: &Default::default(),
        compact,
        text_results: cx.text_results,
    };
    let resolved = candidate("file", path, path, json!({"path":path,"indexed":false}));
    frame.sections(&resolved, &sections, &omitted, check)
}

/// Workspace inventory is passive, while the attempted checker and endpoint reads
/// require the matching published core. All three share one capture and finish fence.
#[allow(clippy::too_many_arguments)]
fn workspace_attempt(
    cx: ReadCx<'_>,
    args: &serde_json::Map<String, Value>,
    runtime: &CheckoutRuntime,
    response: &CheckoutEvidence,
    sampled: bool,
    pin: crate::model::IndexPin,
    check: &mut (impl FnMut() -> Result<()> + Send),
    #[cfg(feature = "test-support")] hook: Option<&super::TestHook>,
) -> Result<Value> {
    if args["target"] != "." {
        let mut failure = crate::mcp::tools::failure(cx.id, "not_found");
        failure["error"]["acceptedKinds"] = json!(KINDS);
        failure["error"]["attemptedKind"] = json!("workspace");
        failure["error"]["candidates"] = json!([{"kind":"workspace","target":"."}]);
        return Ok(failure);
    }
    let requested: Vec<&str> = args
        .get("aspects")
        .and_then(Value::as_array)
        .map(|aspects| aspects.iter().filter_map(Value::as_str).collect())
        .unwrap_or_else(|| defaults("workspace", false).to_vec());
    let configuration = response.capture_architecture_configuration(true);
    let descriptor = configuration
        .as_ref()
        .ok()
        .and_then(ArchitectureConfiguration::descriptor);
    #[cfg(feature = "test-support")]
    if let Some(hook) = hook {
        hook(super::Stage::Captured);
    }
    let apps = if requested.contains(&"declaration") {
        Some(match &configuration {
            Ok(configuration) => runtime.explore_workspace_apps(response, configuration, check)?,
            Err(error)
                if crate::store::cli_read_retryable_contention(error)
                    || error.to_string().starts_with("deadline_exceeded") =>
            {
                return Err(configuration.err().expect("failed capture"));
            }
            Err(error) => json!({"state":if crate::rules::diagnostic(error).is_some() {
                "invalidRules"
            } else {
                "unavailable"
            },"items":[],"noApp":null}),
        })
    } else {
        None
    };
    let ruled = configuration
        .as_ref()
        .map_or(true, |configuration| configuration.config().is_some());
    cx.ruled.store(ruled, std::sync::atomic::Ordering::Relaxed);
    let context = if requested
        .iter()
        .any(|aspect| waits_for_core("workspace", ".", aspect, ruled))
    {
        Some(runtime.explore_architecture_context(response, configuration?, check)?)
    } else {
        None
    };
    let compact = args.get("detail").and_then(Value::as_str) != Some("full");
    let frame = Frame {
        id: cx.id,
        root: cx.root,
        sampled,
        edits_not_indexed: response.edits_not_indexed(),
        pin,
        modern: cx.modern,
        tiers: &Default::default(),
        compact,
        text_results: cx.text_results,
    };
    let label = cx
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|label| !label.is_empty())
        .unwrap_or("workspace");
    let resolved = candidate("workspace", ".", ".", json!({"workspace":{"label":label}}));
    let offset = args
        .get("offset")
        .and_then(crate::mcp::wire::uint)
        .unwrap_or(0) as usize;
    let limit = args
        .get("limit")
        .and_then(crate::mcp::wire::uint)
        .unwrap_or(20) as usize;
    #[cfg(feature = "test-support")]
    if let Some(hook) = hook {
        hook(super::Stage::Resolved);
    }
    let mut sections = Vec::new();
    let mut omitted = Vec::new();
    for aspect in ASPECTS {
        check()?;
        if !requested.contains(&aspect) {
            omitted.push(json!({"aspect":aspect,"reason":"not_requested"}));
            continue;
        }
        if !applicable("workspace", aspect, false) {
            omitted.push(json!({"aspect":aspect,"reason":"not_applicable"}));
            continue;
        }
        if aspect == "rules" && !ruled {
            omitted.push(no_rules_file());
            continue;
        }
        let mut meta = project::meta();
        let mut no_file = Vec::new();
        let rows = match aspect {
            "metrics" => {
                let documents = response.mcp_native_documents(None, check)?;
                let sources = source_set(&documents, args)?;
                metrics_section(
                    args,
                    runtime,
                    response,
                    context.as_ref(),
                    &sources,
                    compact,
                    offset,
                    limit,
                    &mut meta,
                    check,
                )?
            }
            "declaration" => {
                let search_head = runtime.search_head_coverage(response, pin, check)?;
                let described = crate::mcp::projection::describe(
                    cx.id,
                    label,
                    "ready",
                    None,
                    Some((
                        response.mcp_language_counts()?,
                        response.mcp_language_tiers()?,
                    )),
                    None,
                    runtime.mcp_watcher_degraded()?,
                );
                let mut data = described["data"].clone();
                data["searchIndex"] =
                    serde_json::to_value(runtime.search_availability().with_head(search_head))?;
                meta["labels"] = project::header(
                    &described,
                    &["schemaVersion", "requestId", "evidenceBasis", "data"],
                );
                meta["labels"]["semanticStatus"] = json!([]);
                let apps = apps.as_ref().expect("requested inventory");
                let (fixed, items, workspace) =
                    crate::mcp::projection::workspace_inventory(&data, apps, &descriptor);
                meta["workspace"] = workspace;
                Rows::Workspace { fixed, apps: items }
            }
            "rules" => {
                let context = context.as_ref().expect("checker context");
                let descriptor = context.configuration().descriptor();
                let mut arguments = json!({"schemaVersion":1});
                if let Some(paths) = args.get("paths") {
                    arguments["paths"] = paths.clone();
                }
                let mut payload = context.workspace_rules(response, &arguments, check)?;
                architecture::public_data(&mut payload);
                meta["rules"] = configured_meta(descriptor.clone());
                let mut hint_arguments = args.clone();
                hint_arguments.insert(
                    "expectedBasis".into(),
                    json!({
                        "indexGeneration":pin.index_generation.to_string(),
                        "indexRevision":pin.index_revision
                    }),
                );
                check_section(
                    &mut meta,
                    payload,
                    (Vec::new(), 0, Vec::new(), Vec::new()),
                    &descriptor,
                    &hint_arguments,
                    false,
                    None,
                )
            }
            "endpoints" => {
                let context = context.as_ref().expect("endpoint context");
                let inventory = context.endpoints(check)?;
                let documents = response.mcp_native_documents(None, check)?;
                let sources = source_set(&documents, args)?
                    .into_iter()
                    .map(|document| document.path)
                    .collect();
                meta["endpoints"] = json!({"query":inventory.header,"target":null});
                meta["labels"] = architecture_labels(&inventory.header, false);
                let mut rows = Vec::new();
                for endpoint in inventory.items {
                    check()?;
                    if endpoint.witnessed_by(&sources) {
                        rows.push(tagged("endpoint", endpoint.row(false)));
                    }
                }
                Rows::Values(rows)
            }
            "structure" => {
                let context = context.as_ref().expect("structure context");
                let documents = response.mcp_native_documents(None, check)?;
                let sources = source_set(&documents, args)?;
                let files = sources
                    .iter()
                    .map(|document| document.path.clone())
                    .collect();
                let relation = context.structure_references(response, &files, check)?;
                let rows =
                    structure_section(relation, Some(structure_apps(context)), None, &mut meta);
                let all = documents.iter().cloned().collect();
                no_file = unsearched(&rows, &meta, filtered(args), &documents, &sources, &all);
                rows
            }
            _ => unreachable!("workspace applicability"),
        };
        sections.push(Section {
            aspect,
            rows,
            meta,
            compact,
            offset,
            limit,
            architecture: true,
            no_file,
            pinned: args.contains_key("expectedBasis"),
        });
    }
    #[cfg(feature = "test-support")]
    if let Some(hook) = hook {
        hook(super::Stage::Materialized);
    }
    frame.sections(&resolved, &sections, &omitted, check)
}

#[allow(clippy::too_many_arguments)]
fn metrics_section(
    args: &serde_json::Map<String, Value>,
    runtime: &CheckoutRuntime,
    response: &CheckoutEvidence,
    context: Option<&ArchitectureContext>,
    documents: &BTreeSet<DocumentKey>,
    compact: bool,
    offset: usize,
    limit: usize,
    meta: &mut Value,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Rows> {
    let metric = args
        .get("metric")
        .and_then(Value::as_str)
        .unwrap_or("cognitive")
        .parse::<crate::metrics_ranked::RankedMetric>()?;
    let ranked = runtime.explore_ranked_metrics(response, context, metric, documents, check)?;
    let total = ranked.rows.len();
    ensure!(offset <= total, "range_too_large: metrics offset");
    meta["metrics"] = json!({"metricsVersion":crate::metrics::VERSION,"metric":metric,
        "eligibleCount":ranked.eligible_count,"partialFileCount":ranked.partial_files.len()});
    if !compact {
        meta["metrics"]["partialFiles"] = json!(ranked.partial_files);
    }
    meta["labels"] = project::structural_labels(false);
    // A blocked row's isolated continuation probes one additional row. Hydrate only
    // this bounded window, in a batch by document, never one declaration per query.
    let window = &ranked.rows[offset..total.min(offset + limit + 1)];
    let mut sources = BTreeMap::new();
    if compact && !window.is_empty() {
        let documents = window
            .iter()
            .map(|row| DocumentKey {
                source_set_id: row.source_set_id.clone(),
                language: row.language.clone(),
                path: row.path.clone(),
            })
            .collect();
        let found = response.mcp_native_declarations_in(&documents, false, None, check)?;
        for found in found.symbols {
            check()?;
            let declaration = found.symbol.declaration;
            sources.insert(
                (
                    (*declaration.document).clone(),
                    declaration.syntax_id.clone(),
                ),
                found.source,
            );
        }
    }
    let mut rows = Vec::with_capacity(window.len());
    for row in window {
        check()?;
        let mut value = if compact {
            let document = DocumentKey {
                source_set_id: row.source_set_id.clone(),
                language: row.language.clone(),
                path: row.path.clone(),
            };
            let source = sources
                .get(&(document, row.sid.clone()))
                .context("store_unavailable: measured declaration absent")?;
            json!({"name":row.name,"kind":row.kind,"role":row.role,
                "lookupKey":source.stable_lookup_key.as_deref().unwrap_or(&row.sid),
                "path":row.path,"lines":source.lines.map(|lines|json!({"start":lines.start,"end":lines.end}))})
        } else {
            serde_json::to_value(row)?
        };
        for (name, score) in ["cognitive", "cyclomatic", "loc", "parameters"]
            .into_iter()
            .zip(row.scores)
        {
            if compact || name != metric.as_str() {
                value[name] = json!(score);
            }
        }
        rows.push(tagged("metric", value));
    }
    Ok(Rows::Metrics {
        rows,
        offset,
        total,
    })
}

/// The `depth` of a structure section's directory view.
fn depth(args: &serde_json::Map<String, Value>) -> Option<usize> {
    args.get("depth")
        .and_then(crate::mcp::wire::uint)
        .map(|depth| depth as usize)
}

fn structure_apps(context: &ArchitectureContext) -> Apps {
    Apps::new(
        context.apps()["items"]
            .as_array()
            .map_or(&[][..], Vec::as_slice),
        context
            .memberships()
            .iter()
            .map(|member| (member.document.path.as_str(), member.app)),
    )
}

/// #1783: one outbound relation, summed by app and by directory. Its header describes the
/// relation, so it is the same on every page and for every view, which `views` names.
fn structure_section(
    mut relation: Value,
    apps: Option<Apps>,
    directory: Option<architecture::Grouping>,
    meta: &mut Value,
) -> Rows {
    architecture::public_data(&mut relation);
    let structure = Structure::new(&relation, apps, directory);
    meta["structure"] = structure.meta();
    meta["labels"] =
        architecture_labels(&relation, architecture::uses_semantic_evidence(&relation));
    let header = project::header(
        &relation,
        &[
            "modules",
            "externalPackages",
            "production",
            "tests",
            "unresolved",
            "groups",
            "page",
            "groupBy",
        ],
    );
    meta["references"] = json!({"out":header,"in":null,"users":null});
    Rows::Structure(structure)
}

/// #1690: a callers or callees section's page reads only its own producer reference rows:
/// the part of `offset .. offset + limit` past the `native` rows before them. Every row is
/// still counted for the section's `total`.
fn reference_window(
    offset: usize,
    limit: usize,
    native: usize,
) -> crate::store::mcp_read::ReferenceWindow {
    let start = offset.saturating_sub(native);
    crate::store::mcp_read::ReferenceWindow {
        offset: start,
        limit: offset
            .saturating_add(limit)
            .saturating_sub(native)
            .saturating_sub(start),
    }
}

/// A governance row as Explore answers it (#1705): its limitations defer to Explore targets,
/// not to tools an Explore session does not list.
fn explore_governance(mut row: Value) -> Value {
    if row.get("limitations").is_some() {
        row["limitations"] = json!(crate::rules::EXPLORE_LIMITATIONS);
    }
    row
}

/// A rules section from the checker's public payload: its header in `meta.rules`, then its
/// rows after `rows` (governance, and a layer's or app's observed users).
fn check_section(
    meta: &mut Value,
    mut payload: Value,
    (rows, at, dependencies, layers): (
        Vec<Value>,
        usize,
        Vec<crate::architecture_read::ArchitectureDependency>,
        Vec<Value>,
    ),
    descriptor: &Option<Value>,
    args: &serde_json::Map<String, Value>,
    explained: bool,
    groups: Option<project::RuleGroups>,
) -> Rows {
    meta["rules"]["check"] = project::header(
        &payload,
        &[
            "instances",
            "testOnly",
            "unassigned",
            "externalPackages",
            "semanticBases",
            "rulesFile",
            "page",
            "groupBy",
        ],
    );
    if let Some(rules_file) = payload.get("rulesFile") {
        meta["rules"]["rulesFile"] = rules_file.clone();
    }
    let checker = architecture::take_check_rows(&mut payload);
    Rows::Check {
        rows: project::CheckRows {
            rows,
            checker,
            at,
            dependencies,
            layers,
            configuration: descriptor.clone(),
        },
        payload,
        arguments: args.clone(),
        explained,
        groups,
    }
}

fn reference_rows(
    payload: &Value,
    view: &str,
    members: &BTreeSet<DocumentKey>,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for (field, value) in architecture::reference_rows(payload) {
        let tag = match field {
            "modules" => "reference_module",
            "externalPackages" => "reference_external_package",
            "production" => "reference_production",
            "tests" => "reference_test",
            _ => "reference_unresolved",
        };
        if matches!(field, "modules" | "externalPackages") {
            rows.push(tagged(tag, json!({"view":view,"value":value})));
            continue;
        }
        if field == "unresolved" && view == "in" {
            continue;
        }
        let path = if view == "out" {
            value["source"]["path"].as_str()
        } else {
            value["target"]["path"].as_str()
        };
        let document = members
            .iter()
            .find(|document| Some(document.path.as_str()) == path)
            .context("store_unavailable: reference member identity absent")?;
        rows.push(tagged(
            tag,
            json!({"view":view,"file":document,"value":value}),
        ));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use crate::http::architecture::{
        CoreNeed::{self, Exact, Mapped, No, Unknown},
        RulesFile,
    };
    use serde_json::json;

    /// #2182: what the arguments alone tell about the core, with a rules file, without one and
    /// with one that does not load.
    #[test]
    fn the_core_a_question_needs_by_its_arguments() {
        let route = json!({"configuration":{"contentHash":"now"}});
        let other = json!({"configuration":{"contentHash":"before"}});
        let unruled = json!({"configuration":null});
        for (arguments, needs) in [
            (
                json!({"target":"src","kind":"directory"}),
                [Exact, Exact, No],
            ),
            (
                json!({"target":"src","kind":"directory","aspects":["rules"]}),
                [Exact, No, No],
            ),
            (
                json!({"target":"src","kind":"directory","aspects":["structure"]}),
                [Mapped; 3],
            ),
            (
                json!({"target":"src","kind":"directory","aspects":["structure","rules"]}),
                [Exact, Mapped, No],
            ),
            (
                json!({"target":"a.rs","kind":"file","aspects":["references"]}),
                [Exact, Exact, No],
            ),
            (
                json!({"target":"a.rs","kind":"file","aspects":["source"]}),
                [No; 3],
            ),
            (json!({"target":".","kind":"workspace"}), [No; 3]),
            (
                json!({"target":".","kind":"workspace","aspects":["rules"]}),
                [Exact, No, No],
            ),
            (
                json!({"target":".","kind":"workspace","aspects":["structure"]}),
                [Exact, Exact, No],
            ),
            (json!({"target":"web","kind":"app"}), [Exact, Exact, No]),
            (
                json!({"target":"deps/allowed","kind":"rule"}),
                [Exact, Exact, No],
            ),
            (
                json!({"target":super::BUILT_IN_RULES[0],"kind":"rule"}),
                [Exact, No, No],
            ),
            (json!({"target":"any","instance":{}}), [Exact, No, No]),
            (
                json!({"target":"GET /a","kind":"endpoint"}),
                [Exact, Exact, No],
            ),
            (
                json!({"target":"GET /a","kind":"endpoint","instance":route}),
                [Exact, No, No],
            ),
            (
                json!({"target":"GET /a","kind":"endpoint","instance":other}),
                [No; 3],
            ),
            (
                json!({"target":"GET /a","kind":"endpoint","instance":unruled}),
                [No, Exact, No],
            ),
            (json!({"target":"run"}), [Unknown, Unknown, No]),
            (json!({"target":"run","kind":"symbol"}), [No; 3]),
            (
                json!({"target":"run","aspects":["endpoints"]}),
                [Exact, Exact, No],
            ),
            (json!({"target":"outside::run"}), [Exact, Exact, No]),
        ] {
            let found: [CoreNeed; 3] = [
                RulesFile::Hash("now"),
                RulesFile::Missing,
                RulesFile::Broken,
            ]
            .map(|rules| super::core_need(arguments.as_object().unwrap(), rules));
            assert_eq!(found, needs, "{arguments}");
        }
    }
}
