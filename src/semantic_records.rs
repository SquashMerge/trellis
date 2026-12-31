//! The persisted semantic evidence records and their leaf vocabulary.
//!
//! Plain data, the closed vocabularies, the coverage-reason arithmetic, the language order and
//! the rejoined provenance ID only: validation, the native index and the emission validator
//! stay in `semantic_evidence`, which re-exports the record names.

use crate::native_ids;
use crate::native_records as native;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(d)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "java")]
    Java,
    #[serde(rename = "rust")]
    Rust,
    #[serde(rename = "python")]
    Python,
    #[serde(rename = "javascript")]
    Javascript,
    #[serde(rename = "typescript")]
    Typescript,
}
impl Language {
    /// The language's wire name, as a `DocumentKey.language` spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Javascript => "javascript",
            Self::Typescript => "typescript",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PositionEncoding {
    #[serde(rename = "utf8")]
    Utf8,
    #[serde(rename = "utf16")]
    Utf16,
    #[serde(rename = "unicodeScalar")]
    UnicodeScalar,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    #[serde(rename = "definition")]
    Definition,
    #[serde(rename = "read")]
    Read,
    #[serde(rename = "write")]
    Write,
    #[serde(rename = "call")]
    Call,
    #[serde(rename = "type")]
    Type,
    #[serde(rename = "import")]
    Import,
    #[serde(rename = "alias")]
    Alias,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CoverageState {
    #[serde(rename = "notRequested")]
    NotRequested,
    #[serde(rename = "omitted")]
    Omitted,
    #[serde(rename = "unsupported")]
    Unsupported,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "partial")]
    Partial,
    #[serde(rename = "complete")]
    Complete,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Freshness {
    #[serde(rename = "fresh")]
    Fresh,
    #[serde(rename = "possiblyStale")]
    PossiblyStale,
    #[serde(rename = "stale")]
    Stale,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EvidenceKind {
    #[serde(rename = "measuredSyntax")]
    MeasuredSyntax,
    #[serde(rename = "declarationBinding")]
    DeclarationBinding,
    #[serde(rename = "semanticReference")]
    SemanticReference,
    #[serde(rename = "typeRelationship")]
    TypeRelationship,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RecordKind {
    #[serde(rename = "occurrence")]
    Occurrence,
    #[serde(rename = "symbolInformation")]
    SymbolInformation,
    #[serde(rename = "relationship")]
    Relationship,
    /// How one occurrence descends into a macro expansion (#1690 C1).
    #[serde(rename = "useExtension")]
    UseExtension,
    /// A use a macro expansion makes that no source token names (#1690 C3).
    #[serde(rename = "generatedUse")]
    GeneratedUse,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SymbolScope {
    #[serde(rename = "global")]
    Global,
    #[serde(rename = "document")]
    Document,
    #[serde(rename = "target")]
    Target,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum JoinKind {
    #[serde(rename = "declarationName")]
    DeclarationName,
    #[serde(rename = "callee")]
    Callee,
    #[serde(rename = "invocation")]
    Invocation,
    #[serde(rename = "reference")]
    Reference,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum JoinStatus {
    #[serde(rename = "exact")]
    Exact,
    #[serde(rename = "ambiguous")]
    Ambiguous,
    #[serde(rename = "unmatched")]
    Unmatched,
    #[serde(rename = "unsupported")]
    Unsupported,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Resolution {
    #[serde(rename = "resolved")]
    Resolved,
    #[serde(rename = "external")]
    External,
    #[serde(rename = "ambiguous")]
    Ambiguous,
    #[serde(rename = "unresolved")]
    Unresolved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReferenceSite {
    #[serde(rename = "declaration")]
    Declaration,
    #[serde(rename = "use")]
    Use,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Dispatch {
    #[serde(rename = "direct")]
    Direct,
    #[serde(rename = "constructor")]
    Constructor,
    #[serde(rename = "virtual")]
    Virtual,
    #[serde(rename = "interface")]
    Interface,
    #[serde(rename = "dynamic")]
    Dynamic,
    #[serde(rename = "unknown")]
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RelationshipKind {
    #[serde(rename = "extends")]
    Extends,
    #[serde(rename = "implements")]
    Implements,
    #[serde(rename = "overrides")]
    Overrides,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Producer {
    pub id: String,
    pub version: String,
    pub executable_hash: String,
    pub kind: SemanticKind,
    pub languages: Vec<Language>,
    pub position_encoding: PositionEncoding,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SemanticKind {
    #[serde(rename = "semantic")]
    Semantic,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticBasis {
    pub producer_id: String,
    pub producer_version: String,
    pub producer_hash: String,
    pub artifact_hash: String,
    pub language: Language,
    pub source_set_id: String,
    pub revision_id: String,
    pub source_manifest_hash: String,
    pub toolchain_hash: String,
    pub config_hash: String,
    pub dependency_hash: String,
    pub lookup_dependencies: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coverage {
    pub producer_id: String,
    pub language: Language,
    pub source_set_id: String,
    pub document_path: String,
    pub revision_id: String,
    pub requested: bool,
    pub selected: bool,
    pub state: CoverageState,
    pub supported_roles: Vec<Role>,
    pub observed_roles: Vec<Role>,
    #[serde(deserialize_with = "nullable")]
    pub diagnostic: Option<String>,
    /// Why a `partial` tuple is partial, recorded by the import that derived it (#520). It is
    /// absent on every other state and on rows no import derived, and no graph result returns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasons: Option<CoverageReasons>,
}
// Every reason a semantic import made one document's coverage `partial` (#520). The single
// `Coverage.diagnostic` keeps only the reason of highest precedence; this keeps them all.
// The four counts are the document's unsupported occurrences by the kind of native gap that
// hid them. The flags are a per-document cap (occurrences, #394, or another wire cap, #634),
// a dependent fact omitted for an unverified internal target, and a diagnostic the captured
// join reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoverageReasons {
    pub macro_invocation: u64,
    pub attribute_item: u64,
    pub macro_definition: u64,
    pub other: u64,
    pub capped: bool,
    pub omitted: bool,
    pub captured_diagnostics: bool,
}
/// The native gap kinds an unsupported occurrence is counted under, in `CoverageReasons` order.
pub const GAP_KINDS: [&str; 4] = [
    "macroInvocation",
    "attributeItem",
    "macroDefinition",
    "other",
];
impl CoverageReasons {
    /// The index into [`GAP_KINDS`] of the native gap whose diagnostic hid an occurrence. The
    /// native index names the opaque Rust construct it skipped (`opaque Rust <kind> skipped`);
    /// a format string or named format argument is a gap inside a macro invocation. Anything
    /// else, including a wholly unavailable family, is `other`.
    pub fn gap_kind(diagnostic: Option<&str>) -> usize {
        let kind = diagnostic
            .and_then(|text| text.strip_prefix("opaque Rust "))
            .and_then(|text| text.split_once(" skipped"))
            .map(|(kind, _)| kind);
        match kind {
            Some("macro_invocation" | "format string" | "named format argument") => 0,
            Some("attribute_item" | "inner_attribute_item") => 1,
            Some("macro_definition") => 2,
            _ => 3,
        }
    }

    /// The reasons of a `partial` tuple from the operands of its partial decision.
    pub fn new(gaps: [u64; 4], capped: bool, omitted: bool, captured_diagnostics: bool) -> Self {
        Self {
            macro_invocation: gaps[0],
            attribute_item: gaps[1],
            macro_definition: gaps[2],
            other: gaps[3],
            capped,
            omitted,
            captured_diagnostics,
        }
    }

    /// The unsupported occurrence counts in [`GAP_KINDS`] order.
    pub fn gaps(&self) -> [u64; 4] {
        [
            self.macro_invocation,
            self.attribute_item,
            self.macro_definition,
            self.other,
        ]
    }

    /// Unsupported occurrences under any native gap, saturating.
    pub fn native_gaps(&self) -> u64 {
        self.gaps()
            .iter()
            .fold(0u64, |total, count| total.saturating_add(*count))
    }

    pub fn is_empty(&self) -> bool {
        self.native_gaps() == 0 && !self.capped && !self.omitted && !self.captured_diagnostics
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DerivedFrom {
    pub provenance_id: String,
    pub record_kind: RecordKind,
    pub fact_digest: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provenance {
    pub id: String,
    pub producer_id: String,
    pub document: native::DocumentKey,
    pub revision_id: String,
    pub content_hash: String,
    pub evidence_kind: EvidenceKind,
    #[serde(deserialize_with = "nullable")]
    pub basis: Option<SemanticBasis>,
    pub freshness: Freshness,
    #[serde(deserialize_with = "nullable")]
    pub derived_from: Option<DerivedFrom>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SymbolKey {
    pub scheme: SymbolScheme,
    pub symbol: String,
    pub scope: SymbolScope,
    #[serde(deserialize_with = "nullable")]
    pub document: Option<native::DocumentKey>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SymbolScheme {
    #[serde(rename = "scip")]
    Scip,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Symbol {
    pub key: SymbolKey,
    #[serde(deserialize_with = "nullable")]
    pub display_name: Option<String>,
    pub declarations: Vec<Target>,
    pub provenance_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Target {
    Internal {
        #[serde(rename = "syntaxId")]
        syntax_id: String,
        document: native::DocumentKey,
        #[serde(rename = "revisionId")]
        revision_id: String,
    },
    External {
        symbol: SymbolKey,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeasuredAnchor {
    pub document: native::DocumentKey,
    pub revision_id: String,
    pub content_hash: String,
    pub range: native::Range,
    pub kind: JoinKind,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Join {
    pub anchor: MeasuredAnchor,
    pub status: JoinStatus,
    pub candidate_ids: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub diagnostic: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclarationBinding {
    #[serde(deserialize_with = "nullable")]
    pub syntax_id: Option<String>,
    pub symbols: Vec<SymbolKey>,
    pub join: Join,
    pub provenance_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reference {
    pub id: String,
    pub owner_syntax_id: String,
    pub ordinal: usize,
    pub document: native::DocumentKey,
    pub revision_id: String,
    pub range: native::Range,
    pub spelling: String,
    pub lookup_key: String,
    pub site: ReferenceSite,
    pub roles: Vec<Role>,
    pub resolution: Resolution,
    #[serde(deserialize_with = "nullable")]
    pub declared_target: Option<Target>,
    pub candidates: Vec<Target>,
    pub provenance_id: String,
    /// Trellis's own reading of the source (#1966), never a producer's role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syntax: Option<ReferenceSyntax>,
}

/// What the syntax around a use of a name says, whatever the name resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReferenceSyntax {
    /// In an import statement.
    Import,
    /// Where a call may call it: a call's callee, or tokens that have no syntax of their own.
    MaybeCall,
    /// Anywhere else.
    Other,
}

/// A source association established by a producer, not a native occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProducerReference {
    pub document: native::DocumentKey,
    pub revision_id: String,
    pub content_hash: String,
    pub range: native::Range,
    pub target_document: native::DocumentKey,
    pub target_syntax_id: String,
    pub owner_syntax_id: Option<String>,
    pub roles: Vec<Role>,
    pub provenance_id: String,
    pub derived_from: DerivedFrom,
    /// `call` for a producer call (#1690 C1): not a native `Call`, and never merged with one.
    #[serde(
        rename = "use",
        default,
        skip_serializing_if = "ProducerUseKind::is_reference"
    )]
    pub use_kind: ProducerUseKind,
    /// The macro expansion the use descends into, when the producer reported one (#1690 C2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expansion: Option<ProducerExpansion>,
    /// The `useExtension` claim behind `use` and `expansion`; one proof unit with
    /// `derived_from`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_derived_from: Option<DerivedFrom>,
    pub(crate) matched_claims: u64,
}

impl ProducerReference {
    /// Whether the row's proof is one of the admitted forms: an occurrence, with the extension
    /// that annotates it if any, or a generated use, which carries its own expansion (#1690 C3).
    pub fn proof_form(&self) -> bool {
        match self.derived_from.record_kind {
            RecordKind::Occurrence => {
                self.expansion.is_some() == self.extension_derived_from.is_some()
            }
            RecordKind::GeneratedUse => {
                self.expansion.is_some() && self.extension_derived_from.is_none()
            }
            _ => false,
        }
    }

    /// Whether the row's range is a name in the source, not a macro's recorded gap.
    pub fn names_target(&self) -> bool {
        self.derived_from.record_kind == RecordKind::Occurrence
    }
}

/// What a producer reported a use as. A call proof is preferred to a reference proof.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProducerUseKind {
    Call,
    #[default]
    Reference,
}

impl ProducerUseKind {
    pub fn is_reference(&self) -> bool {
        *self == Self::Reference
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProducerExpansion {
    pub origin: ExpansionOrigin,
    pub trigger: ExpansionTrigger,
}

/// Where an expanded token came from, in the order a winning proof prefers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExpansionOrigin {
    Source,
    DefinitionBody,
    Generated,
}

/// The source-level macro invocation, attribute or derive that expanded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpansionTrigger {
    pub kind: ExpansionTriggerKind,
    pub range: native::Range,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExpansionTriggerKind {
    MacroInvocation,
    Attribute,
    Derive,
}

/// The raw fact of a `useExtension` claim (#1690 B2): the occurrence claim it annotates, by
/// fact digest, whether that use is a call, and its expansion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UseExtension {
    pub occurrence: String,
    pub call: bool,
    pub expansion: ProducerExpansion,
}

/// The raw fact of a `generatedUse` claim (#1690 C3): the symbol an expansion uses, whether
/// that use is a call, its expansion, and an annotated item's name range. Without a symbol it
/// is the trigger's unlocated skip: the expansion uses something no row can name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeneratedUse {
    pub symbol: Option<String>,
    pub call: bool,
    pub expansion: ProducerExpansion,
    pub annotated: Option<native::Range>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReferenceRegionProof {
    pub document: native::DocumentKey,
    pub revision_id: String,
    pub content_hash: String,
    pub range: native::Range,
    pub basis: SemanticBasis,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProducerReferenceEvidence {
    pub references: Vec<ProducerReference>,
    pub regions: Vec<ReferenceRegionProof>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallBinding {
    #[serde(deserialize_with = "nullable")]
    pub call_id: Option<String>,
    pub join: Join,
    pub resolution: Resolution,
    #[serde(deserialize_with = "nullable")]
    pub declared_target: Option<Target>,
    pub candidates: Vec<Target>,
    pub dispatch: Dispatch,
    pub possible_dispatch: Vec<Target>,
    pub possible_dispatch_complete: bool,
    #[serde(deserialize_with = "nullable")]
    pub stale_target: Option<bool>,
    pub provenance_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypeRelationship {
    pub kind: RelationshipKind,
    pub source: Target,
    pub target: Target,
    pub provenance_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticPublication {
    pub producers: Vec<Producer>,
    pub coverage: Vec<Coverage>,
    pub provenance: Vec<Provenance>,
    pub symbols: Vec<Symbol>,
    pub declaration_bindings: Vec<DeclarationBinding>,
    pub references: Vec<Reference>,
    pub call_bindings: Vec<CallBinding>,
    pub type_relationships: Vec<TypeRelationship>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticHead {
    pub producer_id: String,
    pub document: native::DocumentKey,
    pub requested: bool,
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticSnapshot {
    pub producers: Vec<Producer>,
    pub coverage: Vec<Coverage>,
    pub provenance: Vec<Provenance>,
    pub symbols: Vec<Symbol>,
    pub declaration_bindings: Vec<DeclarationBinding>,
    pub references: Vec<Reference>,
    pub call_bindings: Vec<CallBinding>,
    pub type_relationships: Vec<TypeRelationship>,
}
/// A read projection of one proof. The stored proof and its basis remain historical;
/// effective freshness belongs to the native-N view, never to a new publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectedEvidence<T> {
    pub evidence: T,
    pub projection: crate::model::SemanticProjection,
    pub historical_freshness: Freshness,
    pub effective_freshness: Freshness,
}
impl<T> ProjectedEvidence<T> {
    pub fn new(
        evidence: T,
        projection: crate::model::SemanticProjection,
        historical_freshness: Freshness,
    ) -> Self {
        let effective_freshness = projection.effective_freshness(historical_freshness);
        Self {
            evidence,
            projection,
            historical_freshness,
            effective_freshness,
        }
    }
}

/// Exact captured bytes for the synthetic boundary, never a raw producer envelope.
#[derive(Debug, Clone)]
pub struct CapturedComponents {
    pub producer_executables: BTreeMap<String, Vec<u8>>,
    /// Captured artifact bytes keyed by `(producer_id, artifact_hash)`, one entry per capture.
    pub artifacts: BTreeMap<(String, String), Vec<u8>>,
    pub sources: BTreeMap<native::DocumentKey, Vec<u8>>,
    pub captured_revision: native::Revision,
    /// Canonical native revision input components, captured with the native header.
    pub native_toolchain: serde_json::Value,
    pub native_config: Vec<serde_json::Value>,
    pub native_dependencies: Vec<serde_json::Value>,
    /// Requested descriptors are independent of captured producer descriptors.
    pub requested_producers: Vec<Producer>,
    pub toolchain: Vec<u8>,
    pub config: Vec<u8>,
    pub dependency: Vec<u8>,
    /// Authenticated native extraction inputs, keyed by component name. The current
    /// native producer declares an empty per-document inventory.
    pub native_extraction_components: BTreeMap<String, Vec<u8>>,
}

pub const LANGUAGE_ORDER: [&str; 5] = ["java", "rust", "python", "javascript", "typescript"];

pub fn language_order(language: &str) -> Option<usize> {
    LANGUAGE_ORDER.iter().position(|name| *name == language)
}

/// Whether a call's `direct` to a declaration of this kind rests on facts outside its syntax ID,
/// so that it holds only for the text it was found with: a method's `impl` and modifiers (#557), and
/// that a variable is a `const` holding a function (#2016). SQL reads it as [`TEXT_BOUND_SQL`].
pub(crate) fn text_bound(kind: &str) -> bool {
    matches!(kind, "method" | "variable")
}

/// [`text_bound`] of a `kind` column.
pub(crate) const TEXT_BOUND_SQL: &str = "kind IN ('method','variable')";

/// The languages whose code can use a declaration written in `language` by name. JavaScript and
/// TypeScript are one language here (#2005).
pub(crate) fn language_group(language: &str) -> &'static [&'static str] {
    match language {
        "javascript" | "typescript" => &["javascript", "typescript"],
        "java" => &["java"],
        "python" => &["python"],
        "rust" => &["rust"],
        _ => &[],
    }
}

/// The JavaScript files that a program may run in place of the TypeScript file at `path` when both
/// are indexed (#2005, #2060): `x.js` and `x.jsx` for `x.ts` and `x.tsx`, `x.mjs` for `x.mts` and
/// `x.cjs` for `x.cts`. Empty for any other path. [`typescript_twins_sql`] is the way back.
pub(crate) fn javascript_twins(path: &str) -> Vec<String> {
    [
        (".mts", &[".mjs"][..]),
        (".cts", &[".cjs"]),
        (".tsx", &[".js", ".jsx"]),
        (".ts", &[".js", ".jsx"]),
    ]
    .into_iter()
    .find_map(|(from, to)| Some((path.strip_suffix(from)?, to)))
    .map(|(stem, to)| to.iter().map(|to| format!("{stem}{to}")).collect())
    .unwrap_or_default()
}

/// The SQL list of the TypeScript paths that have the JavaScript path in `column` among their
/// [`javascript_twins`].
pub(crate) fn typescript_twins_sql(column: &str) -> String {
    let stem = format!("substr({column},1,length({column})-iif({column} GLOB '*.jsx',3,2))");
    format!("({stem}||'ts',{stem}||'tsx')")
}

/// The stable identity of a provenance row (#1310, owner ruling 2026-11-24): a rejoined row's
/// raw proof and evidence kind, else its literal ID. Unlike a rejoined row's provenance ID, which
/// also hashes the reading native revision (Decision 0021 D2), it does not change with the
/// revision, so readers order tied rows by it: a call's representative proof and anchors at the
/// same range. Within one payload it is unique, as the provenance ID is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProofIdentity {
    Literal(String),
    Derived { raw: String, kind: EvidenceKind },
}

impl ProofIdentity {
    /// The identity of `proof`: its raw proof when it derives from one, else its ID.
    pub fn of(proof: &Provenance) -> Self {
        match &proof.derived_from {
            Some(raw) => Self::Derived {
                raw: raw.provenance_id.clone(),
                kind: proof.evidence_kind,
            },
            None => Self::Literal(proof.id.clone()),
        }
    }

    /// The provenance ID a read whose native revision is `native` gives this row.
    pub fn provenance_id(&self, native: &str) -> String {
        match self {
            Self::Literal(id) => id.clone(),
            Self::Derived { raw, kind } => rejoin_provenance_id(raw, native, *kind),
        }
    }
}

/// The provenance ID of a rejoined fact: a digest of the raw proof, the destination revision
/// and the evidence kind, so it needs no lookup table.
pub(crate) fn rejoin_provenance_id(raw_id: &str, revision_id: &str, kind: EvidenceKind) -> String {
    native_ids::digest(
        b"trellis.semantic-rejoin.v1\0",
        &native_ids::canonical(
            &serde_json::json!({"proof":raw_id,"revision":revision_id,"kind":kind}),
        ),
    )
}

/// A failed publication closure check (#1603): the semantic join's typed error, holding only
/// the closed check. The join raises it (`semantic_import/staged.rs`), and the request failure
/// classifier (`store/requests/failure.rs`) records it as `index_failed: <check>`. Its
/// `Display` is that same text, which a catch-up stores as its unavailable coverage
/// diagnostic, so it is kept with the records here, among the hashed join inputs.
#[derive(Debug)]
pub(crate) struct ClosureFailure(pub(crate) &'static str);

impl std::fmt::Display for ClosureFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "index_failed: {}", self.0)
    }
}

impl std::error::Error for ClosureFailure {}
