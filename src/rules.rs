//! Bounded, read-only architecture rules over one admitted source snapshot.
use crate::native_evidence::{Declaration, Range};
#[cfg(test)]
use crate::references::Snapshot;
#[cfg(test)]
use crate::references::work::{self, Work};
use anyhow::{Result, ensure};
use globset::GlobSet;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use toml::Spanned;

mod access;
mod apps;
mod bundle;
mod centralize;
mod declarations;
mod dependency_declarations;
mod diff;
mod evaluate;
mod explanation_groups;
mod glob_language;
pub(crate) mod inheritance;
pub mod output;
mod own_declarations;
mod parse;
mod patch;
mod places;
mod rules_for;
pub(crate) use explanation_groups::{ExplanationGroups, GROUP_LIMIT};

pub(crate) use apps::{
    AppAssignment, AppScope, PATH_APPS, UNKNOWN_APP, app_candidates, file_apps, hidden_layer,
    hidden_layer_paths, path_apps, prompt_apps, unruled_apps,
};
#[cfg(test)]
use apps::{LayerMatcher, effective_apps, validate_apps};
pub(crate) use bundle::{NestedFile, load_bundle, load_lenient, load_owner, with_nested};
pub(crate) use centralize::extract as extract_interfaces;
#[cfg(test)]
use declarations::evaluate_document;
pub(crate) use dependency_declarations::{NESTED_WORKSPACE_ROOTS, UNPROVED_MANIFESTS};
pub(crate) use diff::{
    DIFF_EVIDENCE, DiffFacts, DocumentPath, FactsSide, SemanticStanding, diff_facts,
    proposal_answer,
};
#[cfg(test)]
pub(crate) use diff::{DiffSide, diff};
#[cfg(feature = "test-support")]
pub use evaluate::evaluate_with_workers;
pub(crate) use evaluate::{
    DestinationNeeded, UNJUDGED_CALLS, UNRESOLVED_ENDPOINT_CALLS, evaluate_prepared,
    evaluate_prepared_with_groups, evaluate_with_groups, evaluate_with_layers, limitation_codes,
    prepare, project_for_rules_with_groups,
};
pub use evaluate::{evaluate, explain, project_for_rules};
#[cfg(test)]
use evaluate::{portable_source_set, semantic_evidence};
pub use parse::{descriptor, load, parse};
pub(crate) use parse::{load_specifiers, load_test_features};
pub use patch::{CLI_PATCH_BYTES, MCP_PATCH_BYTES};
pub(crate) use patch::{
    FileChange, PROPOSED_BYTES, Patch, parse_patch, patch_argument, proposed_rules,
};
pub(crate) use rules_for::{EXPLORE_LIMITATIONS, PathFacts, rules_for};
pub use rules_for::{RULES_FOR_PATHS, valid_path as valid_rules_for_path};

pub use crate::capture_records::RULES_PATH;
/// The reserved rule of a Cargo dependency declaration of a denied package (#1269).
pub(crate) const DECLARATIONS: &str = "$declarations";
pub(crate) const CONFIG_BYTES: usize = 2 * 1024 * 1024;
const COLLECTION_LIMIT: usize = 1024;
const PATTERN_LIMIT: usize = 8192;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleError {
    pub code: String,
    pub kind: String,
    pub path: String,
    pub range: Range,
    pub line: usize,
    pub column: usize,
    pub attribution: String,
    pub message: String,
}
impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {}:{}:{}: {}",
            self.code, self.path, self.line, self.column, self.message
        )
    }
}
impl std::error::Error for RuleError {}
pub fn diagnostic(error: &anyhow::Error) -> Option<Value> {
    error.downcast_ref::<RuleError>().map(|e| json!(e))
}
fn error(
    text: &str,
    span: std::ops::Range<usize>,
    kind: &str,
    attribution: &str,
    message: impl Into<String>,
) -> anyhow::Error {
    let mut start = span.start.min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = span.end.max(start).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = &text[..start];
    RuleError {
        code: "invalid_rules".into(),
        kind: kind.into(),
        path: RULES_PATH.into(),
        range: Range { start, end },
        line: prefix.bytes().filter(|b| *b == b'\n').count() + 1,
        column: prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
        attribution: attribution.into(),
        message: message.into(),
    }
    .into()
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Raw {
    version: Option<Spanned<i64>>,
    #[serde(default)]
    layer_policy: Policy,
    #[serde(default)]
    external_policy: ExternalPolicy,
    #[serde(default)]
    layers: BTreeMap<String, Spanned<RawLayer>>,
    #[serde(default)]
    roles: BTreeMap<String, Spanned<RawRole>>,
    #[serde(default)]
    rules: Vec<Spanned<RawRule>>,
    /// Access rules (#1266).
    #[serde(default)]
    access_rules: Vec<Spanned<RawAccessRule>>,
    /// Resource centralization rules (#1273).
    #[serde(default)]
    centralize: Vec<Spanned<RawCentralize>>,
    #[serde(default)]
    exceptions: Vec<Spanned<RawException>>,
    /// Authored apps (#794).
    #[serde(default)]
    apps: BTreeMap<String, Spanned<RawApp>>,
    /// HTTP interface settings (#855).
    #[serde(default)]
    interfaces: RawInterfaces,
    /// Cargo features whose gates mark test code for reference sites (#988).
    test_features: Option<Spanned<Vec<Spanned<String>>>>,
    /// JavaScript and TypeScript import specifier mappings (#1131).
    #[serde(default)]
    specifiers: Vec<Spanned<RawSpecifier>>,
}
/// One `[[specifiers]]` entry (#1131).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpecifier {
    prefix: Option<Spanned<String>>,
    dir: Option<Spanned<String>>,
    suffix: Option<Spanned<String>>,
    exact: Option<Spanned<BTreeMap<String, Spanned<String>>>>,
}
/// The `[interfaces]` table (#855). `wrappers` is its only key.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawInterfaces {
    #[serde(default)]
    wrappers: Vec<Spanned<RawWrapper>>,
}
/// One `[[interfaces.wrappers]]` entry (#855).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWrapper {
    callee: Option<Spanned<String>>,
    method: Option<Spanned<String>>,
    at: Option<Spanned<i64>>,
    prefix: Option<Spanned<String>>,
    root: Option<Spanned<String>>,
    app: Option<Spanned<String>>,
}
/// An authored `[apps.<name>]` table (#794): `roots`, and `may_use` (#1131).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    roots: Option<Spanned<Vec<Spanned<String>>>>,
    may_use: Option<RawAppUses>,
}
/// An authored app's `may_use` table (#1131): app name to its listed layers.
type RawAppUses = Spanned<BTreeMap<String, Spanned<Vec<Spanned<String>>>>>;
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Policy {
    peers: Option<Spanned<String>>,
    shared_outbound: Option<Spanned<String>>,
    /// Whether a production file in no layer deviates (#1267).
    unassigned: Option<Spanned<String>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLayer {
    order: Option<i64>,
    shared: Option<bool>,
    /// Browser presentation hint only (#391); never affects evaluation.
    display: Option<Spanned<String>>,
    /// `production = false` (#1268): no production source outside such a layer may reach
    /// its modules. A non-boolean is a located decode error.
    production: Option<Spanned<bool>>,
    /// The app an ordered layer belongs to (#784).
    app: Option<Spanned<String>>,
    /// The apps a shared layer serves (#784).
    apps: Option<Spanned<Vec<Spanned<String>>>>,
    #[serde(default)]
    paths: Vec<Spanned<String>>,
    #[serde(default)]
    external: Vec<Spanned<RawExternalSelector>>,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ExternalPolicy {
    #[serde(default)]
    deny: Vec<Spanned<RawExternalSelector>>,
}
/// An authored external selector: `{language,package,stdlib}`, and in `[external_policy] deny`
/// only, `declarations` (#1269).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExternalSelector {
    language: String,
    package: String,
    stdlib: bool,
    declarations: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ExternalSelector {
    language: String,
    package: String,
    stdlib: bool,
}
impl ExternalSelector {
    fn from_identity(identity: &Value) -> Option<Self> {
        (identity["kind"] == "externalPackage").then_some(())?;
        Some(Self {
            language: identity["language"].as_str()?.into(),
            package: identity["package"].as_str()?.into(),
            stdlib: identity["standardLibrary"].as_bool()?,
        })
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRole {
    select: Spanned<RawSelector>,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSelector {
    paths: Option<Vec<Spanned<String>>>,
    name: Option<Spanned<String>>,
    language: Option<Vec<Spanned<String>>>,
    extends: Option<Spanned<String>>,
    implements: Option<Spanned<String>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    id: Spanned<String>,
    for_each: Spanned<String>,
    #[serde(default)]
    require: Vec<Spanned<BTreeMap<String, String>>>,
    #[serde(default)]
    forbid: Vec<Spanned<BTreeMap<String, String>>>,
}
/// One `[[access_rules]]` table (#1266).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAccessRule {
    id: Spanned<String>,
    select: Option<Spanned<Vec<Spanned<RawAccessSelector>>>>,
    allow_only_from: Option<Spanned<Vec<Spanned<String>>>>,
    forbid_from: Option<Spanned<Vec<Spanned<String>>>>,
    within: Option<Spanned<String>>,
    /// The member packages that alone may declare the selected Rust packages (#1269).
    declare_only_in: Option<Spanned<Vec<Spanned<String>>>>,
    reason: Option<Spanned<String>>,
}
/// One authored access-rule selector (#1266): exactly one of `package`, `npm_scope`,
/// `layer` and (#1273) `resource`, checked after the decode.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAccessSelector {
    language: Option<String>,
    package: Option<String>,
    npm_scope: Option<String>,
    stdlib: Option<bool>,
    layer: Option<String>,
    /// A module or item path inside a Rust package (#1270).
    path: Option<Spanned<Vec<Spanned<String>>>>,
    /// `"endpoint"` (#1273), with `path_template` and an optional `method`.
    resource: Option<String>,
    path_template: Option<String>,
    method: Option<String>,
}
/// One `[[centralize]]` table (#1273).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCentralize {
    id: Spanned<String>,
    resources: Option<Spanned<Vec<Spanned<String>>>>,
    owner: Option<Spanned<String>>,
    access: Option<Spanned<String>>,
    reason: Option<Spanned<String>>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct ConfigTarget {
    source_set: String,
    language: String,
    path: String,
    sid: String,
}
impl ConfigTarget {
    fn wire(&self) -> Value {
        json!({"sourceSetId":self.source_set,"language":self.language,"path":self.path,"sid":self.sid})
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct ModulePathTarget {
    language: String,
    path: String,
}
impl ModulePathTarget {
    fn valid(&self) -> bool {
        languages(&self.language)
            && !self.path.is_empty()
            && crate::file_tree::valid_path(&self.path)
            && !self.path.contains(['*', '?'])
    }
    fn matches(&self, identity: &Value, source_set: &str) -> bool {
        identity["sourceSetId"] == source_set
            && identity["language"] == self.language
            && identity["path"] == self.path
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
enum ExceptionTarget {
    Native(ConfigTarget),
    ModulePath(ModulePathTarget),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawException {
    rule: Spanned<String>,
    target: Spanned<ExceptionTarget>,
    destination: Option<Spanned<ExceptionTarget>>,
    reason: Spanned<String>,
}
struct LayerPattern {
    text: String,
    matcher: GlobSet,
}
struct Layer {
    order: Option<i64>,
    display: Option<String>,
    /// `production = false` (#1268) makes this `false`.
    production: bool,
    app: Option<(String, std::ops::Range<usize>)>,
    apps: Option<Vec<(String, std::ops::Range<usize>)>>,
    patterns: Vec<LayerPattern>,
    external: BTreeSet<ExternalSelector>,
    span: std::ops::Range<usize>,
}
struct Selector {
    paths: Vec<GlobSet>,
    name: Option<GlobSet>,
    language: Vec<String>,
    extends: Option<String>,
    implements: Option<String>,
}
struct Constraint {
    mode: &'static str,
    kind: String,
    role: String,
}
struct Rule {
    id: String,
    role: String,
    constraints: Vec<Constraint>,
}
enum ExceptionKind {
    Declaration(Value),
    ModulePair {
        source: ModulePathTarget,
        destination: ModulePathTarget,
        span: std::ops::Range<usize>,
    },
}
struct Exception {
    rule: String,
    kind: ExceptionKind,
    reason: String,
}
/// An authored app (#794), located for errors.
struct AuthoredApp {
    name: String,
    span: std::ops::Range<usize>,
    roots: Vec<(String, std::ops::Range<usize>)>,
    /// The layers of other apps this app may use (#1131), by app name in name order.
    may_use: Vec<AppUse>,
}
/// One `may_use` entry of an authored app (#1131): the app used and the layers of it that
/// may be used, located for errors.
struct AppUse {
    app: String,
    span: std::ops::Range<usize>,
    layers: Vec<(String, std::ops::Range<usize>)>,
}
pub struct Config {
    pub text: String,
    pub content_hash: String,
    layers: BTreeMap<String, Layer>,
    roles: BTreeMap<String, Selector>,
    rules: Vec<Rule>,
    /// The authored `[[access_rules]]` in written order (#1266), then `$non_production` when a
    /// layer has `production = false` (#1268).
    access_rules: Vec<access::AccessRule>,
    /// The access rules by what they select.
    access_index: access::AccessIndex,
    /// The authored `[[centralize]]` rules in written order (#1273).
    centralize: Vec<centralize::CentralizeRule>,
    exceptions: Vec<Exception>,
    peers: Option<String>,
    shared_outbound: Option<String>,
    /// `[layer_policy] unassigned = "forbid"` (#1267): each production file in no layer is a
    /// deviating `$unassigned` instance.
    forbid_unassigned: bool,
    external_deny: BTreeSet<ExternalSelector>,
    /// The `deny` entries with `declarations = true` (#1269): a member that declares one
    /// deviates under [`DECLARATIONS`].
    declaration_deny: BTreeSet<ExternalSelector>,
    /// Authored `[apps.<name>]` tables in name order (#794).
    apps: Vec<AuthoredApp>,
    /// Authored `[[interfaces.wrappers]]` entries in written order (#855).
    wrappers: Vec<InterfaceWrapper>,
    /// The authored `test_features`, sorted (#988).
    test_features: Vec<String>,
    /// The authored `[[specifiers]]` entries in written order (#1131).
    specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
    /// How much of the one glob and selector budget (`PATTERN_LIMIT`) this file used; the
    /// rules files of a bundle share it (#1569).
    patterns: usize,
    /// The rules bundle (#1569, slice 4): the root file's nested app files, as one capture
    /// read them. Empty for a nested file, and for a root file read alone.
    nested: bundle::Nested,
    /// Whether the checkout has no root rules file (#1569, owner ruling 2026-12-17): its
    /// nested apps' own files still govern them, and this empty root governs nothing.
    root_absent: bool,
}

/// One layer of a rules bundle (#1569): the file that declares it, the nested file when that
/// is not the root file, its local name there, and the layer.
#[derive(Clone, Copy)]
struct LayerRef<'a> {
    file: &'a Config,
    nested: Option<&'a NestedFile>,
    local: &'a str,
    layer: &'a Layer,
}

impl<'a> LayerRef<'a> {
    /// The root of the nested app whose file declares the layer; `None` for the root file.
    fn scope(&self) -> Option<&'a str> {
        self.nested.map(|file| file.root.as_str())
    }
}

/// Where a configured request wrapper reads its method (#855).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WrapperMethod {
    /// `method` in the options object at this argument.
    Options(usize),
    /// A string at this argument.
    Argument(usize),
}

/// An authored `[[interfaces.wrappers]]` entry (#855): a JavaScript or TypeScript callee whose
/// argument 0 is a request path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InterfaceWrapper {
    /// An identifier, or `object.property`.
    pub(crate) callee: String,
    pub(crate) method: WrapperMethod,
    /// A rooted literal the wrapper adds to every path.
    pub(crate) prefix: Option<String>,
    /// The checkout-relative directory whose files the wrapper applies to; `.` is every file.
    /// It is `.` when `app` is set.
    pub(crate) root: String,
    /// The app whose files the wrapper applies to, and where it is written. It names an app of
    /// the effective inventory, which rule preparation checks.
    pub(crate) app: Option<(String, std::ops::Range<usize>)>,
}

impl Config {
    pub(crate) fn has_rule_name(&self, name: &str) -> bool {
        self.rules.iter().any(|rule| rule.id == name)
            || self.access_rules.iter().any(|rule| rule.id == name)
            || self.centralize.iter().any(|rule| rule.id == name)
    }

    /// Every layer the rules files declare, by reported name: the root file's, then each
    /// nested file's as `<root>:<name>` (#1569).
    pub(crate) fn layer_names(&self) -> impl Iterator<Item = &str> {
        self.layers
            .keys()
            .map(String::as_str)
            .chain(self.nested.layers.keys().map(String::as_str))
    }

    /// Whether `literal` is an authored app's or layer's name, or ends with `::` and a layer's,
    /// as a layer is also named after its app.
    pub(crate) fn may_name_app_or_layer(&self, literal: &str) -> bool {
        self.apps.iter().any(|app| app.name == literal)
            || self.nested.files.iter().any(|file| {
                file.config
                    .apps
                    .iter()
                    .any(|app| file.report(&app.name) == literal)
            })
            || self.layer_names().any(|layer| {
                literal
                    .strip_suffix(layer)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with("::"))
            })
    }

    /// The nested app files this bundle read (#1569, slice 4), in root order.
    pub(crate) fn nested_files(&self) -> &[NestedFile] {
        &self.nested.files
    }

    /// The rules file of the nested app at `root`, when the capture read one (#1569).
    pub(crate) fn nested_file(&self, root: &str) -> Option<&NestedFile> {
        self.nested
            .looked_up
            .get(root)
            .copied()
            .flatten()
            .map(|at| &self.nested.files[at])
    }

    /// The layer whose reported name is `name`: the root file's, or a nested file's (#1569).
    fn layer_of(&self, name: &str) -> Option<LayerRef<'_>> {
        if let Some((local, layer)) = self.layers.get_key_value(name) {
            return Some(LayerRef {
                file: self,
                nested: None,
                local,
                layer,
            });
        }
        let (at, local) = self.nested.layers.get(name)?;
        let nested = &self.nested.files[*at];
        let (local, layer) = nested.config.layers.get_key_value(local.as_str())?;
        Some(LayerRef {
            file: &nested.config,
            nested: Some(nested),
            local,
            layer,
        })
    }

    /// How many layer patterns every rules file of the bundle declares: what assigning one
    /// path can match.
    pub(crate) fn pattern_count(&self) -> usize {
        std::iter::once(self)
            .chain(self.nested.files.iter().map(|file| &file.config))
            .flat_map(|file| file.layers.values())
            .map(|layer| layer.patterns.len())
            .sum()
    }

    /// Every exception of the bundle: the root file's, then each nested file's, its paths
    /// checkout-relative (#1569).
    fn all_exceptions(&self) -> impl Iterator<Item = &Exception> {
        self.exceptions.iter().chain(
            self.nested
                .files
                .iter()
                .flat_map(|file| file.config.exceptions.iter()),
        )
    }

    /// Each authored rule's name, as [`Self::has_rule_name`] matches it.
    pub(crate) fn rule_names(&self) -> impl Iterator<Item = &str> {
        self.rules
            .iter()
            .map(|rule| rule.id.as_str())
            .chain(self.access_rules.iter().map(|rule| rule.id.as_str()))
            .chain(self.centralize.iter().map(|rule| rule.id.as_str()))
    }

    /// Whether evaluation needs every document's semantic evidence: for authored `[[rules]]`,
    /// or for a `within` access rule, whose calls are classified by inheritance (#1266).
    pub(crate) fn has_rules(&self) -> bool {
        !self.rules.is_empty() || self.has_within()
    }

    /// Whether an access rule forbids calls within a layer (#1266): its evaluation needs
    /// every call site classified.
    pub(crate) fn has_within(&self) -> bool {
        self.access_rules.iter().any(|rule| rule.within)
    }

    /// The paths each access rule selects in a Rust package it selects only by path (#1270),
    /// sorted and distinct: a projection for this file's evaluation matches each edge's
    /// sites against them before sampling.
    pub(crate) fn path_selections(&self) -> Vec<crate::references::item_path::PathSelection> {
        let selections: BTreeSet<_> = self
            .access_rules
            .iter()
            .flat_map(|rule| rule.paths.values().cloned())
            .collect();
        selections.into_iter().collect()
    }

    /// Whether the file has a resource rule (#1273): a `[[centralize]]` rule or an access rule
    /// that selects an endpoint. Only then are interfaces extracted for it with their test
    /// calls, and its evaluation reads them.
    pub(crate) fn has_resource_rules(&self) -> bool {
        !self.centralize.is_empty() || self.access_index.selects_endpoints()
    }

    /// Whether `[layer_policy] unassigned = "forbid"` makes each production file in no layer
    /// a `$unassigned` deviation (#1267).
    pub(crate) fn forbids_unassigned(&self) -> bool {
        // #1569: any rules file of the bundle, whose own unassigned files then deviate.
        self.forbid_unassigned
            || self
                .nested
                .files
                .iter()
                .any(|file| file.config.forbid_unassigned)
    }

    /// Authored `[[exceptions]]` entries of every rules file read, as the rules inventory
    /// lists them.
    pub fn exception_count(&self) -> usize {
        self.all_exceptions().count()
    }

    /// The authored request wrappers, in written order (#855).
    pub(crate) fn interface_wrappers(&self) -> &[InterfaceWrapper] {
        &self.wrappers
    }

    /// The Cargo features whose `cfg` gates mark a Rust reference site as test (#988).
    pub(crate) fn test_features(&self) -> &[String] {
        &self.test_features
    }

    /// The import specifier mappings JavaScript and TypeScript references follow (#1131).
    pub(crate) fn specifiers(&self) -> &[crate::architecture_inputs::SpecifierMapping] {
        &self.specifiers
    }

    /// How many `[apps.<name>]` tables the rules files author (#794, #1569).
    pub(crate) fn authored_app_count(&self) -> usize {
        self.apps.len()
            + self
                .nested
                .files
                .iter()
                .map(|file| file.config.apps.len())
                .sum::<usize>()
    }

    /// The authored apps in name order, as inventory entries.
    fn authored_apps(&self) -> Vec<crate::apps::App> {
        self.apps
            .iter()
            .map(|app| {
                crate::apps::App::authored(
                    app.name.clone(),
                    app.roots.iter().map(|(root, _)| root.clone()).collect(),
                )
            })
            .collect()
    }
}

/// Whether a destination is an endpoint's (#1273): exactly `{kind:"endpoint", method,
/// pathTemplate}`, a nonblank method and a rooted path template.
pub fn valid_endpoint(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == 3
            && object.get("kind").and_then(Value::as_str) == Some("endpoint")
            && object
                .get("method")
                .and_then(Value::as_str)
                .is_some_and(|method| !method.is_empty() && method.len() <= 64)
            && object
                .get("pathTemplate")
                .and_then(Value::as_str)
                .is_some_and(|template| template.starts_with('/') && template.len() <= 4096)
    })
}

pub(crate) fn languages(s: &str) -> bool {
    matches!(s, "java" | "rust" | "python" | "javascript" | "typescript")
}

fn identity(d: &Declaration) -> Value {
    json!({"sourceSetId":d.document.source_set_id,"language":d.document.language,"path":d.document.path,"sid":d.syntax_id})
}
fn native_evidence(d: &Declaration) -> Value {
    json!({"document":d.document,"revisionId":d.revision_id,"range":d.range,"kind":"declaration","syntaxId":d.syntax_id,"callId":null,"provenanceId":d.provenance_id})
}
fn glob_matches(patterns: &[GlobSet], path: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| p.is_match(path))
}
/// Browser-only authored inventory; does not change the closed rules payload. Every layer of
/// the bundle, by reported name in name order: the root file's, and each nested file's as
/// `<root>:<name>` (#1569), its apps by the names the check reports.
pub fn view_layers(config: &Config) -> Vec<Value> {
    let mut layers: Vec<(String, Value)> = config
        .layers
        .iter()
        .map(|(name, layer)| (name.clone(), view_layer(name, layer, |app| app.to_owned())))
        .collect();
    for file in &config.nested.files {
        // An app a nested file authors is reported as `<root>:<name>`; any other name it
        // writes is its detected app's.
        let report = |app: &str| {
            if file.config.apps.iter().any(|authored| authored.name == app) {
                file.report(app)
            } else {
                app.to_owned()
            }
        };
        for (local, layer) in &file.config.layers {
            let name = &file.reported[local];
            layers.push((name.clone(), view_layer(name, layer, report)));
        }
    }
    layers.sort_by(|a, b| a.0.cmp(&b.0));
    layers.into_iter().map(|(_, layer)| layer).collect()
}

/// The root file's own layers, as a rules edit may assign files to them (#1569: edits write
/// the root file only).
pub(crate) fn edit_layers(config: &Config) -> Vec<Value> {
    config
        .layers
        .iter()
        .map(|(name, layer)| view_layer(name, layer, |app| app.to_owned()))
        .collect()
}

fn view_layer(name: &str, layer: &Layer, report: impl Fn(&str) -> String) -> Value {
    json!({"name": name, "order": layer.order, "shared": layer.order.is_none(), "display": layer.display,
        "app": layer.app.as_ref().map(|(app, _)| report(app)),
        "apps": layer.apps.as_ref().map(|apps| apps.iter().map(|(app, _)| report(app)).collect::<Vec<_>>())})
}

#[derive(Default)]
struct Bases {
    extends: Option<Vec<String>>,
    implements: Option<Vec<String>>,
}
impl Bases {
    /// The known-empty bases of a declaration that is no type or impl.
    fn none() -> Self {
        Self {
            extends: Some(vec![]),
            implements: Some(vec![]),
        }
    }
}
fn children(node: tree_sitter::Node<'_>) -> Vec<tree_sitter::Node<'_>> {
    let mut c = node.walk();
    node.named_children(&mut c).collect()
}
fn base_texts(node: tree_sitter::Node<'_>, source: &str) -> Vec<String> {
    children(node)
        .into_iter()
        .flat_map(|n| {
            if matches!(n.kind(), "type_list" | "trait_bounds") {
                children(n)
            } else {
                vec![n]
            }
        })
        .filter_map(|n| source.get(n.byte_range()).map(str::to_owned))
        .collect()
}
/// Each `extends` value from its start to the end of the `type_arguments` that follows it.
fn ts_extends_texts(clause: tree_sitter::Node<'_>, source: &str) -> Vec<String> {
    let nodes = children(clause);
    let mut texts = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        if clause.field_name_for_named_child(index as u32) != Some("value") {
            continue;
        }
        let end = nodes
            .get(index + 1)
            .filter(|next| next.kind() == "type_arguments")
            .map_or(node.end_byte(), |next| next.end_byte());
        if let Some(text) = source.get(node.start_byte()..end) {
            texts.push(text.to_owned());
        }
    }
    texts
}
fn has_bases(node: tree_sitter::Node<'_>) -> bool {
    matches!(
        node.kind(),
        "class_declaration"
            | "abstract_class_declaration"
            | "class_definition"
            | "interface_declaration"
            | "type_alias_declaration"
            | "impl_item"
            | "trait_item"
            // A Rust type with no bases (#1266): found, so it is not mistaken for unknown.
            | "struct_item"
            | "enum_item"
            | "union_item"
            | "enum_declaration"
            | "record_declaration"
    )
}
fn parse_bases(
    doc: &crate::references::DocumentInput,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<BTreeMap<String, Bases>> {
    let mut result: BTreeMap<String, Bases> = doc
        .declarations
        .iter()
        .map(|d| (d.syntax_id.clone(), Bases::none()))
        .collect();
    visit_typed(doc, false, check, &mut |d, node, source| {
        let bases = node.map_or_else(Bases::default, |n| node_bases(&doc.key.language, n, source));
        result.insert(d.syntax_id.clone(), bases);
        Ok(())
    })?;
    Ok(result)
}
/// What [`visit_typed`] calls: a declaration, its syntax node when known, and the source.
type TypedVisit<'v> =
    dyn FnMut(&Declaration, Option<tree_sitter::Node<'_>>, &str) -> Result<()> + 'v;
/// Calls `visit` with each type or impl declaration of `doc` and its syntax node, or `None`
/// when its syntax is unknown: inside a parser error, or not found. A document with no type
/// or impl is not parsed.
fn visit_typed(
    doc: &crate::references::DocumentInput,
    aliases: bool,
    check: &mut (impl FnMut() -> Result<()> + Send),
    visit: &mut TypedVisit<'_>,
) -> Result<()> {
    check()?;
    // Only a type or an impl reads its syntax. A document without one, such as one published
    // with only its file module (#1300) or one kept as its file module because it is over the
    // snapshot's document bound (#1321), is not parsed: every row's bases are empty, and the
    // parse bound below does not apply to it.
    let typed = |d: &crate::native_evidence::Declaration| {
        matches!(d.kind.as_str(), "type" | "implementation") || (aliases && d.kind == "alias")
    };
    let header_syntax =
        |node: tree_sitter::Node<'_>| has_bases(node) || (aliases && node.kind() == "type_item");
    if !doc.declarations.iter().any(typed) {
        return Ok(());
    }
    ensure!(
        doc.file.text.len() <= CONFIG_BYTES,
        "bounded_work: selector source exceeds file bound"
    );
    let language = match doc.key.language.as_str() {
        "java" => tree_sitter_java::LANGUAGE.into(),
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => crate::indexer_ts::grammar(&doc.key.path),
        _ => anyhow::bail!("store_unavailable: unknown selector language"),
    };
    let source = &doc.file.text;
    // A Rust source past measurement's parse-work budget reads as one parser error (#1300).
    let tree = crate::syntax_bounds::parse_stored(
        &doc.key.language,
        &language,
        source,
        "bounded_work: selector parser stopped",
        check,
    )?
    .unwrap_or_else(|| crate::syntax_bounds::unread_tree(source));
    // A base clause inside a parser error goes unseen, so its file's bases stay unknown.
    let broken = tree.root_node().has_error();
    let mut types = BTreeMap::new();
    // A type past the walk's bounds is unknown here, and references report its file.
    crate::references::walk(tree.root_node(), check, &mut |node, _check| {
        if header_syntax(node) {
            types.insert((node.start_byte(), node.end_byte()), node);
        }
        Ok(false)
    })?;
    let mut expansions = crate::native_rust_macros::Expansions::new(source);
    for d in &doc.declarations {
        check()?;
        if !typed(d) {
            continue;
        }
        if broken {
            visit(d, None, source)?;
            continue;
        }
        let mut node = types.get(&(d.range.start, d.range.end)).copied();
        if node.is_none() && doc.key.language == "rust" {
            // An `impl` measured inside a macro has syntax only in that macro's expansion
            // (#551). Only measured macros are reached, so none of it can exceed a bound here.
            node = expansions
                .root_for(tree.root_node(), d.range.start, d.range.end)
                .descendant_for_byte_range(d.range.start, d.range.end)
                .filter(|n| {
                    header_syntax(*n)
                        && n.start_byte() == d.range.start
                        && n.end_byte() == d.range.end
                });
        }
        visit(d, node, source)?;
    }
    Ok(())
}
/// The bases a type or impl's syntax spells.
fn node_bases(language: &str, n: tree_sitter::Node<'_>, source: &str) -> Bases {
    let mut bases = Bases::default();
    match language {
        "java" => {
            let mut extends = Vec::new();
            let mut implements = Vec::new();
            if let Some(b) = n.child_by_field_name("superclass") {
                extends.extend(base_texts(b, source));
            }
            if let Some(b) = n.child_by_field_name("interfaces") {
                implements.extend(base_texts(b, source));
            }
            for b in children(n)
                .into_iter()
                .filter(|n| n.kind() == "extends_interfaces")
            {
                extends.extend(base_texts(b, source));
            }
            bases = Bases {
                extends: Some(extends),
                implements: Some(implements),
            };
        }
        "python" => {
            bases.extends = Some(
                n.child_by_field_name("superclasses")
                    .map(|b| base_texts(b, source))
                    .unwrap_or_default(),
            );
        }
        "javascript" => {
            bases.extends = Some(
                children(n)
                    .into_iter()
                    .find(|b| b.kind() == "class_heritage")
                    .map(|b| base_texts(b, source))
                    .unwrap_or_default(),
            );
        }
        "typescript" => {
            let mut extends = Vec::new();
            let mut implements = Vec::new();
            for heritage in children(n)
                .into_iter()
                .filter(|c| c.kind() == "class_heritage")
            {
                for clause in children(heritage) {
                    match clause.kind() {
                        "extends_clause" => extends.extend(ts_extends_texts(clause, source)),
                        "implements_clause" => implements.extend(base_texts(clause, source)),
                        _ => {}
                    }
                }
            }
            for clause in children(n)
                .into_iter()
                .filter(|c| c.kind() == "extends_type_clause")
            {
                extends.extend(base_texts(clause, source));
            }
            bases = Bases {
                extends: Some(extends),
                implements: Some(implements),
            };
        }
        "rust" if n.kind() == "impl_item" => {
            bases.implements = Some(
                n.child_by_field_name("trait")
                    .and_then(|b| source.get(b.byte_range()).map(str::to_owned))
                    .into_iter()
                    .collect(),
            );
        }
        _ => {}
    }
    bases
}
/// Every declaration of the snapshot by `(document index, syntax ID)`: semantic binding
/// targets are selected by role against these (#523).
type Targets<'a> = BTreeMap<(usize, &'a str), &'a Declaration>;

struct DocumentEvaluation<'a> {
    config: &'a Config,
    targets: &'a Targets<'a>,
    /// The calls whose external target may be the checkout's own (#1982).
    uncertain: &'a std::collections::HashSet<&'a str>,
    inheritance: bool,
    source_set: Option<&'a str>,
    #[cfg(test)]
    before_document: Option<&'a (dyn Fn(&crate::references::DocumentInput) + Sync)>,
}

/// What rule evaluation needs from a snapshot: the budget it sets and each document's
/// declaration rows, so that later evaluations need no source (#556).
pub(crate) struct RulesBase {
    limit: usize,
    source_set: Option<String>,
    semantic: bool,
    /// One entry per evaluated document, in snapshot order. Each is shared, so a later result
    /// can keep a document that did not change (#1301).
    documents: Vec<Arc<DocumentRuleRows>>,
    work_used: usize,
    apps: Vec<crate::apps::App>,
    unread_manifests: usize,
    /// What classifies call sites for `within` access rules (#1266), when the file has one.
    call_oracle: Option<inheritance::CallOracle>,
    /// Every document's file module by path (#1273), when the file has a resource rule: the
    /// source of a call site's instance, whatever sources a read selects.
    file_modules: BTreeMap<String, Value>,
    /// The Cargo dependency declarations the declaration policy judges (#1269).
    declarations: dependency_declarations::Prepared,
    /// The paths the file's access rules select in Rust packages (#1270), sorted.
    path_selections: Vec<crate::references::item_path::PathSelection>,
}

/// One document's prepared declaration rows: production and test-only.
#[derive(Debug, Default)]
pub(crate) struct DocumentRuleRows {
    instances: Vec<Value>,
    test_only: Vec<Value>,
    /// The `$unassigned` instance of the document's file module (#1267), when the file
    /// forbids unassigned files and the module is production; it is reported only when no
    /// layer assigns the file.
    unassigned: Option<Value>,
    /// The place (#1908) of each declaration with a row in `instances`, by SID. Found here, since
    /// a core keeps no declarations and no source.
    places: Arc<places::Places>,
}

impl RulesBase {
    pub(crate) fn work_limit(&self) -> usize {
        self.limit
    }

    /// The places of the declarations with an instance (#1908), by document. Shared, not copied.
    pub(crate) fn places(
        &self,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<Arc<places::Places>>> {
        let mut found = Vec::new();
        for rows in &self.documents {
            check()?;
            if !rows.places.is_empty() {
                found.push(rows.places.clone());
            }
        }
        Ok(found)
    }

    /// Set the evaluation's work allowance, for a budget-boundary test.
    #[cfg(test)]
    pub(crate) fn set_limit_for_tests(&mut self, limit: usize) {
        self.limit = limit;
    }

    /// Every field, for comparing two results (#1301).
    pub(crate) fn canonical(&self) -> Value {
        // Exhaustive, so a new field fails to compile until it is compared.
        let Self {
            limit,
            source_set,
            semantic,
            documents,
            work_used,
            apps,
            unread_manifests,
            call_oracle,
            file_modules,
            declarations,
            path_selections,
        } = self;
        json!({
            "limit": limit,
            "sourceSet": source_set,
            "semantic": semantic,
            "documents": documents
                .iter()
                .map(|rows| {
                    let DocumentRuleRows {
                        instances,
                        test_only,
                        unassigned,
                        places,
                    } = rows.as_ref();
                    json!([instances, test_only, unassigned, places])
                })
                .collect::<Vec<_>>(),
            "workUsed": work_used,
            "apps": apps,
            "unreadManifests": unread_manifests,
            "callOracle": call_oracle.as_ref().map(inheritance::CallOracle::canonical),
            "fileModules": file_modules,
            "declarations": declarations.canonical(),
            "pathSelections": path_selections
                .iter()
                .map(|s| json!([s.language, s.package, s.standard_library, s.paths]))
                .collect::<Vec<_>>(),
        })
    }

    /// What classifies call sites for the file's `within` access rules (#1266); `None`
    /// without one.
    pub(crate) fn call_classifier(&self) -> Option<&dyn crate::references::CallClassifier> {
        self.call_oracle
            .as_ref()
            .map(|oracle| oracle as &dyn crate::references::CallClassifier)
    }

    /// What a projection for this file's evaluation judges per site (#1266, #1270).
    pub(crate) fn site_rules(&self) -> crate::references::SiteRules<'_> {
        crate::references::SiteRules {
            calls: self.call_classifier(),
            paths: &self.path_selections,
            group_path: None,
        }
    }

    /// The effective apps for this snapshot (#794): authored apps by name, then the detected
    /// apps they do not shadow, in manifest-path order.
    pub(crate) fn apps(&self) -> &[crate::apps::App] {
        &self.apps
    }
}

#[cfg(test)]
mod specificity_tests;

#[cfg(test)]
mod portable_exception_tests;

#[cfg(test)]
mod document_parallel_tests;

#[cfg(test)]
mod display_tests;

#[cfg(test)]
mod diff_tests;

#[cfg(test)]
mod app_scope_tests;

#[cfg(test)]
mod access_tests;

#[cfg(test)]
mod path_selector_tests;

#[cfg(test)]
mod dependency_declarations_tests;

#[cfg(test)]
mod non_production_tests;

#[cfg(test)]
mod path_reach_tests;

#[cfg(test)]
mod nested_workspace_tests;

#[cfg(test)]
mod nested_app_tests;

#[cfg(test)]
mod nested_rules_tests;

#[cfg(test)]
mod unassigned_tests;

#[cfg(test)]
mod rules_for_tests;

#[cfg(test)]
mod closure_call_tests;

#[cfg(test)]
mod worktree_diff_tests;

#[cfg(test)]
pub(crate) mod inheritance_tests;

/// The `within` call classifier of `snapshot`, as a rules part builds it (#1266).
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn call_oracle_for_tests(
    snapshot: &crate::references::Snapshot,
) -> Box<dyn crate::references::CallClassifier> {
    Box::new(inheritance::build(snapshot, &mut Work::new(usize::MAX), 2, &mut || Ok(())).unwrap())
}
