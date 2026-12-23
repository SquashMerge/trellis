//! The resident rust-analyzer driver's expansion sidecar (#1690; design
//! `docs/design/1690-producer-callness-and-reference-paging.md`, A2 and B1 to B3).
//!
//! Protocol 2 of the driver writes one sidecar beside each SCIP artifact: one entry for each of
//! the artifact's documents, in the artifact's order, with the macro triggers in it, the uses
//! of SCIP occurrences that descend into an expansion, and the generated uses and members an
//! expansion has no source for. Trellis pairs the sidecar with the whole artifact a batch
//! names (B1a): a document of a part without a sidecar gets a record-free `bare` entry, which
//! Trellis writes itself.
//!
//! [`validate`] is the one bounded validator. It runs before a resident attempt is accepted
//! (the run then falls back to the CLI once when it fails) and again in staged admission, on
//! the authenticated copied bytes (B2). It checks the exact paired bytes: the closed format,
//! the bounds, document coverage, every annotation against its SCIP occurrence, every range in
//! its document version, the ordering that rules out duplicates, and each trigger's counts.
use protobuf::Message;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// The sidecar format version, which the driver's `ready` announces and a descriptor's extension
/// entry names, and that entry's kind: the descriptor grammar's.
pub use crate::batch_descriptor::{EXPANSIONS_FORMAT as FORMAT, EXPANSIONS_KIND as KIND};
/// The driver's per-document bounds (A3): over one, the document is `capped:<bound>` and holds
/// no records, so a valid entry never has more.
pub const MAX_TRIGGERS: usize = 10_000;
pub const MAX_GENERATED: usize = 50_000;
pub const MAX_MEMBERS: usize = 10_000;
/// The longest symbol or display name an entry may carry.
const MAX_SYMBOL_BYTES: usize = 4096;
/// The values of a document's `status`.
const CAPPED: [&str; 4] = [
    "capped:triggers",
    "capped:tokens",
    "capped:generated",
    "capped:members",
];
/// A `bare` entry's status: Trellis alone writes it (B1a).
pub const STATUS_NONE: &str = "none";
/// A member's kind, as rust-analyzer's `def_to_kind` names it.
const MEMBER_KINDS: [&str; 14] = [
    "StaticMethod",
    "Method",
    "TraitMethod",
    "Function",
    "Struct",
    "Enum",
    "Union",
    "Constant",
    "StaticVariable",
    "Trait",
    "AssociatedType",
    "TypeAlias",
    "Module",
    "Unknown",
];

/// One sidecar: a format version and one entry per artifact document.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Sidecar {
    pub v: u64,
    pub documents: Vec<Entry>,
}

/// The part of a batch an entry came from (B1a). The driver writes none; Trellis names one on
/// every entry of the sidecar a descriptor names.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Part {
    /// The entry the resident driver emitted for the document.
    Resident,
    /// The entry stored with a nested-root cache hit that carries a sidecar.
    Cache,
    /// A record-free entry for a document whose part has no sidecar.
    Bare,
}

/// One document's entry.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    pub path: String,
    /// The SHA-256 of the document text the driver analysed.
    pub sha256: String,
    /// `complete`, `capped:<bound>`, or `none` for a `bare` entry.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Part>,
    pub triggers: Vec<Trigger>,
    pub uses: Vec<Use>,
    pub generated: Vec<Generated>,
    pub members: Vec<Member>,
}

impl Entry {
    /// The record-free entry of a document whose part has no sidecar.
    pub fn bare(path: &str, sha256: &str) -> Self {
        Self {
            path: path.to_owned(),
            sha256: sha256.to_owned(),
            status: STATUS_NONE.to_owned(),
            source: Some(Part::Bare),
            triggers: Vec::new(),
            uses: Vec::new(),
            generated: Vec::new(),
            members: Vec::new(),
        }
    }

    fn rows(&self) -> u64 {
        (self.triggers.len() + self.uses.len() + self.generated.len() + self.members.len()) as u64
    }

    fn record_free(&self) -> bool {
        self.rows() == 0
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum TriggerKind {
    FnLike,
    Attr,
    Derive,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Expansion {
    Complete,
    Unobservable,
    ExpandError,
    DepthLimit,
    Capped,
}

/// Where an expanded token came from (A1).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    Source,
    DefinitionBody,
    Generated,
}

impl Origin {
    /// The driver's order of a generated record's origin.
    fn rank(self) -> u8 {
        match self {
            Origin::Source => 0,
            Origin::DefinitionBody => 1,
            Origin::Generated => 2,
        }
    }
}

/// One source-level macro invocation, attribute macro or derive, and its accounting.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Trigger {
    pub kind: TriggerKind,
    pub range: Vec<i32>,
    #[serde(rename = "macro")]
    pub macro_: Option<String>,
    /// An attribute's or derive's annotated item name range.
    pub annotated: Option<Vec<i32>>,
    pub expansion: Expansion,
    pub descended: u64,
    pub uses: u64,
    pub generated: u64,
    pub members: u64,
    pub unresolved_local: u64,
    pub unrepresented_calls: u64,
}

/// A use of an existing SCIP occurrence that descends into an expansion.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Use {
    /// The occurrence's index in its SCIP document.
    pub occurrence: u64,
    /// The occurrence's range, echoed.
    pub range: Vec<i32>,
    pub call: bool,
    pub origin: Origin,
    pub trigger: u64,
}

/// A use with no source projection, one per `(trigger, symbol, origin)`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Generated {
    pub symbol: String,
    pub call: bool,
    pub origin: Origin,
    pub trigger: u64,
}

/// An item an expansion defines whose name has no source projection.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Member {
    pub symbol: String,
    pub kind: String,
    pub display_name: String,
    pub parent: Option<String>,
    pub trigger: u64,
}

/// Who wrote the sidecar being validated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writer {
    /// The driver: no entry names a part, and none is `bare`.
    Driver,
    /// Trellis, for a descriptor (B1a): every entry names its part.
    Trellis,
}

/// Why a sidecar was not accepted.
#[derive(Debug)]
pub enum Failure {
    /// The sidecar breaks its format or does not describe its artifact.
    Invalid(String),
    /// The sidecar, or the batch's sidecars together, are over a bound.
    Limit(&'static str),
    /// A read the validator needed failed.
    Fault(anyhow::Error),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Invalid(detail) => write!(f, "{detail}"),
            Failure::Limit(limit) => write!(f, "over {limit}"),
            Failure::Fault(error) => write!(f, "{error:#}"),
        }
    }
}

fn invalid(detail: impl Into<String>) -> Failure {
    Failure::Invalid(detail.into())
}

/// What the validator asks about the artifact's documents.
pub trait Documents {
    /// The hash the entry for `path` must carry: the text the driver echoed before acceptance,
    /// the captured text in admission. `None` for a document nothing knows.
    fn hash(&mut self, path: &str) -> anyhow::Result<Option<String>>;
    /// The document's text at that hash, for the range checks.
    fn text(&mut self, path: &str) -> anyhow::Result<Vec<u8>>;
    /// Whether the entry for `path` is checked against its document: a delta base's entries
    /// are, only for the documents the delta inherits (B3).
    fn wanted(&mut self, _path: &str) -> anyhow::Result<bool> {
        Ok(true)
    }
    /// The producer's SCIP position encoding (1 UTF-8, 2 UTF-16, 3 UTF-32), which the
    /// sidecar's ranges use as the artifact's do. rust-analyzer's is UTF-8.
    fn position_encoding(&self) -> u8 {
        1
    }
}

/// What a run, or one batch's admission, may still read of its expansion sidecars together
/// (B2): their bytes (the extension bound), their records (the staged-row bound) and the live
/// memory their decoded form holds (the batch live budget, `unit_expansion_bytes`), the
/// delta base's re-decoded entries included. Every charge is made from the bytes before they
/// are decoded, so decoding never holds more than was charged.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Budget {
    pub bytes: u64,
    pub rows: u64,
    pub memory: u64,
}

/// Charges add up: what a run's kept parts hold together.
impl std::ops::AddAssign for Budget {
    fn add_assign(&mut self, charge: Budget) {
        self.bytes = self.bytes.saturating_add(charge.bytes);
        self.rows = self.rows.saturating_add(charge.rows);
        self.memory = self.memory.saturating_add(charge.memory);
    }
}

/// What the decoded form of one JSON object or array holds besides its strings: the largest
/// record a sidecar decodes into, and a vector's header.
const OBJECT_LIVE_BYTES: u64 = {
    let sizes = [
        std::mem::size_of::<Entry>(),
        std::mem::size_of::<Trigger>(),
        std::mem::size_of::<Use>(),
        std::mem::size_of::<Generated>(),
        std::mem::size_of::<Member>(),
    ];
    let mut max = 0;
    let mut at = 0;
    while at < sizes.len() {
        if sizes[at] > max {
            max = sizes[at];
        }
        at += 1;
    }
    max as u64
};
const ARRAY_LIVE_BYTES: u64 = std::mem::size_of::<Vec<u8>>() as u64;

/// The charge of a sidecar's bytes: its records (every JSON object outside a string, an upper
/// bound on the entries and records it decodes into) and the live bytes its decoded form can
/// hold (each object and array at its largest decoded size, and its strings, which decode to at
/// most their own bytes, twice over for the decoder's buffer).
pub fn charge_of(bytes: &[u8]) -> Budget {
    let (mut objects, mut arrays, mut in_string, mut escaped) = (0u64, 0u64, false, false);
    for &byte in bytes {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => objects += 1,
            b'[' => arrays += 1,
            _ => {}
        }
    }
    Budget {
        bytes: bytes.len() as u64,
        rows: objects,
        memory: objects
            .saturating_mul(OBJECT_LIVE_BYTES)
            .saturating_add(arrays.saturating_mul(ARRAY_LIVE_BYTES))
            .saturating_add((bytes.len() as u64).saturating_mul(2)),
    }
}

impl Budget {
    /// A budget under `limits`.
    pub fn of(limits: &crate::semantic_batch::BatchLimits) -> Self {
        Self {
            bytes: limits.extension_bytes,
            rows: limits.staged_rows,
            memory: limits.unit_expansion_bytes,
        }
    }

    /// Charge `bytes` of a sidecar, before they are decoded, and return the charge; nothing is
    /// charged when any bound would be exceeded.
    pub fn charge(&mut self, bytes: &[u8]) -> Result<Budget, Failure> {
        let charge = charge_of(bytes);
        let bytes = self
            .bytes
            .checked_sub(charge.bytes)
            .ok_or(Failure::Limit("extension bytes"))?;
        let rows = self
            .rows
            .checked_sub(charge.rows)
            .ok_or(Failure::Limit("extension rows"))?;
        let memory = self
            .memory
            .checked_sub(charge.memory)
            .ok_or(Failure::Limit("extension memory"))?;
        *self = Budget {
            bytes,
            rows,
            memory,
        };
        Ok(charge)
    }

    /// Reserve `memory` live bytes, for a decode, copy or encode the run is about to make;
    /// nothing is reserved when it does not fit.
    pub fn reserve(&mut self, memory: u64) -> Result<(), Failure> {
        self.memory = self
            .memory
            .checked_sub(memory)
            .ok_or(Failure::Limit("extension memory"))?;
        Ok(())
    }

    /// Give back everything `charge` holds: bytes, records and live memory, of entries that
    /// are no longer kept.
    pub fn refund(&mut self, charge: Budget) {
        *self += charge;
    }

    /// Return the live memory of a decoded sidecar that is no longer held; its bytes and
    /// records stay charged.
    pub fn release(&mut self, charge: Budget) {
        self.memory = self.memory.saturating_add(charge.memory);
    }
}

/// A driver's sidecar that passed [`validate`] against the artifact it pairs with: the one
/// proof batch writing accepts that a part's entries are `resident` (B1a, B2). Only the
/// validator makes one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedSidecar {
    bytes: Vec<u8>,
}

impl ValidatedSidecar {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// A unit test's stand-in for a sidecar the validator accepted.
    #[cfg(test)]
    pub(crate) fn assume_validated(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
}

/// Validate a driver's sidecar (B2, point 1) and keep its bytes as the proof of a resident
/// part. The decoded form is released; the bytes stay charged.
pub fn validate_driver(
    scip: &[u8],
    sidecar: Vec<u8>,
    documents: &mut dyn Documents,
    budget: &mut Budget,
) -> Result<ValidatedSidecar, Failure> {
    let mut trial = *budget;
    let charge = charge_of(&sidecar);
    validate(scip, &sidecar, Writer::Driver, documents, &mut trial)?;
    trial.release(charge);
    *budget = trial;
    Ok(ValidatedSidecar { bytes: sidecar })
}

/// The longest document path an artifact may name, and the most documents, as batch writing
/// bounds them.
const MAX_PATH_BYTES: usize = 4096;
const MAX_DOCUMENTS: usize = 100_000;

/// One varint at `at` in `bytes`.
fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0_u64;
    for shift in (0..70).step_by(7) {
        let byte = *bytes.get(*at)?;
        *at += 1;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// The length-delimited fields `number` of the message `bytes`, in order; every other field is
/// skipped. `None` for malformed wire.
fn fields(bytes: &[u8], number: u64) -> Option<Vec<&[u8]>> {
    let (mut at, mut found) = (0, Vec::new());
    while at < bytes.len() {
        let tag = varint(bytes, &mut at)?;
        match tag & 7 {
            0 => {
                varint(bytes, &mut at)?;
            }
            1 | 5 => at = at.checked_add(if tag & 7 == 1 { 8 } else { 4 })?,
            2 => {
                let len = usize::try_from(varint(bytes, &mut at)?).ok()?;
                let end = at.checked_add(len).filter(|end| *end <= bytes.len())?;
                if tag >> 3 == number {
                    found.push(&bytes[at..end]);
                }
                at = end;
            }
            _ => return None,
        }
        if at > bytes.len() {
            return None;
        }
    }
    Some(found)
}

/// The artifact's documents in the order it holds them (Index field 2): each `relative_path`
/// (Document field 1) with the document's own wire bytes. A sidecar pairs one entry with each,
/// in this order.
pub fn artifact_documents(scip: &[u8]) -> anyhow::Result<Vec<(String, &[u8])>> {
    let malformed = || anyhow::anyhow!("producer_output_invalid: artifact wire");
    let documents = fields(scip, 2).ok_or_else(malformed)?;
    anyhow::ensure!(
        documents.len() <= MAX_DOCUMENTS,
        "producer_output_invalid: artifact documents"
    );
    documents
        .into_iter()
        .map(|document| {
            let path = fields(document, 1)
                .ok_or_else(malformed)?
                .pop()
                .filter(|path| path.len() <= MAX_PATH_BYTES)
                .and_then(|path| std::str::from_utf8(path).ok())
                .ok_or_else(|| anyhow::anyhow!("producer_output_invalid: document path"))?;
            Ok((path.to_owned(), document))
        })
        .collect()
}

/// Parse a sidecar Trellis wrote and validated, without checking it again.
pub fn parse(bytes: &[u8]) -> anyhow::Result<Sidecar> {
    serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("expansions: closed format"))
}

/// The canonical bytes of a sidecar Trellis writes.
pub fn encode(documents: Vec<Entry>) -> Vec<u8> {
    serde_json::to_vec(&Sidecar {
        v: FORMAT,
        documents,
    })
    .expect("a sidecar serializes")
}

/// Validate `sidecar` against the exact SCIP bytes it pairs with, and return it parsed.
pub fn validate(
    scip: &[u8],
    sidecar: &[u8],
    writer: Writer,
    documents: &mut dyn Documents,
    budget: &mut Budget,
) -> Result<Sidecar, Failure> {
    budget.charge(sidecar)?;
    let parsed: Sidecar = serde_json::from_slice(sidecar).map_err(|_| invalid("closed format"))?;
    if parsed.v != FORMAT {
        return Err(invalid("format version"));
    }
    let artifact = artifact_documents(scip).map_err(|_| invalid("paired artifact"))?;
    if artifact.len() != parsed.documents.len() {
        return Err(invalid("document coverage"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for ((path, wire), entry) in artifact.iter().zip(&parsed.documents) {
        if entry.path != *path {
            return Err(invalid("document coverage"));
        }
        if !seen.insert(path.as_str()) {
            return Err(invalid("duplicate document"));
        }
        check_entry(entry, wire, writer, documents)?;
    }
    Ok(parsed)
}

/// One entry, against its SCIP document's wire bytes.
fn check_entry(
    entry: &Entry,
    wire: &[u8],
    writer: Writer,
    documents: &mut dyn Documents,
) -> Result<(), Failure> {
    let path = entry.path.as_str();
    match (writer, entry.source) {
        (Writer::Driver, None) | (Writer::Trellis, Some(_)) => {}
        _ => return Err(invalid("entry part")),
    }
    let bare = entry.source == Some(Part::Bare);
    let status = entry.status.as_str();
    if (status == STATUS_NONE) != bare
        || !(status == "complete" || status == STATUS_NONE || CAPPED.contains(&status))
    {
        return Err(invalid("document status"));
    }
    if status != "complete" && !entry.record_free() {
        return Err(invalid("records in a capped document"));
    }
    if entry.triggers.len() > MAX_TRIGGERS
        || entry.generated.len() > MAX_GENERATED
        || entry.members.len() > MAX_MEMBERS
    {
        return Err(invalid("document bounds"));
    }
    if !documents.wanted(path).map_err(Failure::Fault)? {
        return Ok(());
    }
    let expected = documents.hash(path).map_err(Failure::Fault)?;
    if expected.as_deref() != Some(entry.sha256.as_str()) {
        return Err(invalid("document hash"));
    }
    if entry.record_free() {
        return Ok(());
    }
    let text = documents.text(path).map_err(Failure::Fault)?;
    let text = std::str::from_utf8(&text).map_err(|_| invalid("document text"))?;
    let offsets = Offsets::of(entry, text, documents.position_encoding())?;
    // Triggers: valid ranges, in the driver's order, which rules out a repeated one.
    let mut triggers = Vec::with_capacity(entry.triggers.len());
    for trigger in &entry.triggers {
        let range = offsets.span(&trigger.range)?;
        match (trigger.kind, &trigger.annotated) {
            (TriggerKind::FnLike, Some(_)) => return Err(invalid("annotated fn-like trigger")),
            (_, Some(annotated)) => {
                offsets.span(annotated)?;
            }
            _ => {}
        }
        if let Some(symbol) = &trigger.macro_ {
            check_symbol(symbol)?;
        }
        let key = (range, trigger.kind);
        if triggers
            .last()
            .is_some_and(|last: &(Span, TriggerKind)| last.cmp(&key) != Ordering::Less)
        {
            return Err(invalid("trigger order"));
        }
        triggers.push(key);
    }
    let trigger_of = |at: u64| -> Result<usize, Failure> {
        usize::try_from(at)
            .ok()
            .filter(|at| *at < triggers.len())
            .ok_or_else(|| invalid("trigger index"))
    };
    let mut counts = vec![(0u64, 0u64, 0u64); triggers.len()];
    // Uses: each annotates one non-definition occurrence of this document, once.
    if !entry.uses.is_empty() {
        let document = scip::types::Document::parse_from_bytes(wire)
            .map_err(|_| invalid("paired document"))?;
        let mut last: Option<u64> = None;
        for annotation in &entry.uses {
            if last.is_some_and(|last| last >= annotation.occurrence) {
                return Err(invalid("use order"));
            }
            last = Some(annotation.occurrence);
            let occurrence = usize::try_from(annotation.occurrence)
                .ok()
                .and_then(|at| document.occurrences.get(at))
                .ok_or_else(|| invalid("use occurrence"))?;
            if occurrence.symbol_roles & 1 != 0 {
                return Err(invalid("use of a definition"));
            }
            if occurrence_range(occurrence) != annotation.range {
                return Err(invalid("use range"));
            }
            if annotation.origin != Origin::Source {
                return Err(invalid("use origin"));
            }
            let at = trigger_of(annotation.trigger)?;
            let range = offsets.span(&annotation.range)?;
            let outer = triggers[at].0;
            if range.0 < outer.0 || range.1 > outer.1 {
                return Err(invalid("use outside its trigger"));
            }
            counts[at].0 += 1;
        }
    }
    let mut last: Option<(u64, &str, u8)> = None;
    for record in &entry.generated {
        check_symbol(&record.symbol)?;
        if record.origin == Origin::Source {
            return Err(invalid("generated origin"));
        }
        let key = (record.trigger, record.symbol.as_str(), record.origin.rank());
        if last.is_some_and(|last| last >= key) {
            return Err(invalid("generated order"));
        }
        last = Some(key);
        counts[trigger_of(record.trigger)?].1 += 1;
    }
    let mut last: Option<(u64, &str)> = None;
    for member in &entry.members {
        check_symbol(&member.symbol)?;
        if !MEMBER_KINDS.contains(&member.kind.as_str()) {
            return Err(invalid("member kind"));
        }
        if member.display_name.is_empty() || member.display_name.len() > MAX_SYMBOL_BYTES {
            return Err(invalid("member name"));
        }
        if let Some(parent) = &member.parent {
            check_symbol(parent)?;
        }
        let key = (member.trigger, member.symbol.as_str());
        if last.is_some_and(|last| last >= key) {
            return Err(invalid("member order"));
        }
        last = Some(key);
        counts[trigger_of(member.trigger)?].2 += 1;
    }
    for (trigger, (uses, generated, members)) in entry.triggers.iter().zip(counts) {
        if trigger.uses != uses || trigger.generated != generated || trigger.members != members {
            return Err(invalid("trigger counts"));
        }
    }
    Ok(())
}

/// The byte spans of one trigger: its own, and its annotated item's name.
pub struct TriggerSpans {
    pub range: crate::native_records::Range,
    pub annotated: Option<crate::native_records::Range>,
}

/// The byte spans of each of `entry`'s triggers in its document's `text`, whose entry
/// [`validate`] has accepted.
pub fn trigger_spans(
    entry: &Entry,
    text: &[u8],
    encoding: u8,
) -> Result<Vec<TriggerSpans>, Failure> {
    let text = std::str::from_utf8(text).map_err(|_| invalid("document text"))?;
    let offsets = Offsets::of(entry, text, encoding)?;
    entry
        .triggers
        .iter()
        .map(|trigger| {
            let span = |range: &[i32]| {
                let (start, end) = offsets.span(range)?;
                Ok(crate::native_records::Range { start, end })
            };
            Ok(TriggerSpans {
                range: span(&trigger.range)?,
                annotated: trigger.annotated.as_deref().map(span).transpose()?,
            })
        })
        .collect()
}

fn check_symbol(symbol: &str) -> Result<(), Failure> {
    if symbol.is_empty() || symbol.len() > MAX_SYMBOL_BYTES {
        return Err(invalid("symbol"));
    }
    Ok(())
}

/// A range's start and end, as byte offsets into its document.
type Span = (usize, usize);

/// A range's two endpoints, as `(line, character)`: three or four non-negative components.
fn endpoints(range: &[i32]) -> Result<[(i32, i32); 2], Failure> {
    if range.iter().any(|value| *value < 0) {
        return Err(invalid("range components"));
    }
    match range[..] {
        [line, start, end] => Ok([(line, start), (line, end)]),
        [start_line, start, end_line, end] => Ok([(start_line, start), (end_line, end)]),
        _ => Err(invalid("range components")),
    }
}

/// Every range endpoint of one entry, converted once to a byte offset by the rule SCIP ranges
/// are admitted by (`scip_raw::source_byte_offsets`, #652): a line's content excludes its line
/// ending, CRLF included, and a position must fall on a scalar boundary inside its line.
struct Offsets(std::collections::BTreeMap<(i32, i32), usize>);

impl Offsets {
    fn of(entry: &Entry, text: &str, encoding: u8) -> Result<Self, Failure> {
        let mut positions = Vec::new();
        let ranges = entry
            .triggers
            .iter()
            .flat_map(|trigger| std::iter::once(&trigger.range).chain(&trigger.annotated))
            .chain(entry.uses.iter().map(|annotation| &annotation.range));
        for range in ranges {
            positions.extend(endpoints(range)?);
        }
        let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        crate::scip_raw::source_byte_offsets(text, encoding, &mut positions, &never)
            .map(Self)
            .map_err(|_| invalid("range outside its document"))
    }

    /// `range` as a nonempty byte span.
    fn span(&self, range: &[i32]) -> Result<Span, Failure> {
        let [start, end] = endpoints(range)?;
        let offset = |at| {
            self.0
                .get(&at)
                .copied()
                .ok_or_else(|| invalid("range outside its document"))
        };
        let span = (offset(start)?, offset(end)?);
        if span.0 >= span.1 {
            return Err(invalid("empty range"));
        }
        Ok(span)
    }
}

/// An occurrence's primary range values, as SCIP encodes them.
fn occurrence_range(occurrence: &scip::types::Occurrence) -> Vec<i32> {
    use scip::types::occurrence::Typed_range;
    if !occurrence.range.is_empty() {
        return occurrence.range.clone();
    }
    match &occurrence.typed_range {
        Some(Typed_range::SingleLineRange(v)) => vec![v.line, v.start_character, v.end_character],
        Some(Typed_range::MultiLineRange(v)) => {
            vec![v.start_line, v.start_character, v.end_line, v.end_character]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
#[path = "expansions_tests.rs"]
mod tests;
