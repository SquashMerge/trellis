//! #1674: the source a selected native tuple left unmeasured, and whether it could hold a site
//! of one answer. Everything comes from the admitted snapshot: the tuple's coverage state and
//! diagnostic, its stored gap ranges, and the document's captured bytes. Nothing is
//! re-measured, and a document is read only when its tuple is partial or failed.
use super::*;
use std::borrow::Cow;

#[cfg(test)]
mod attribute_tests;
mod attributes;
pub(crate) mod facts;
#[cfg(test)]
mod inert_tests;
mod macros;

/// How many unmeasured places one answer names (`completeness.gaps`).
pub const SAMPLES: usize = 3;

/// The documents of an answer's scope whose unmeasured source could hold one of its sites.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unmeasured {
    pub documents: u64,
    /// The first [`SAMPLES`] of them, in the order they were added, each with the line of
    /// its first such place.
    pub samples: Vec<UnmeasuredPlace>,
    /// #1795: an incoming-calls answer's gap documents as `textual` reads them; `None` for
    /// every other answer.
    pub textual: Option<Textual>,
}

/// #1795: why one gap document keeps an incoming-calls answer from `complete`, in the order a
/// document's several causes are ranked: the first that applies is its cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// Admitted without its text (#576).
    Unread,
    /// An include-capable signal (#1802): text Trellis did not read.
    Include,
    /// The name in code, as the source of an `as` rename.
    Alias,
    /// The name in code.
    Name,
    /// The name only in literals a user macro keeps, but its candidate row did not fit.
    Bounds,
    /// The name only in literals a user macro keeps, or in a helper attribute's string (#1813).
    Literal,
    /// Owner ruling 10: an unverified `OUT_DIR` include, and nothing above.
    UnverifiedInclude,
    /// A followed include of a searched document whose own text spells the name.
    Included,
    /// Anything else: literals a user macro keeps, none spelling the name.
    MacroText,
}

impl Cause {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::Include => "include",
            Self::Alias => "alias",
            Self::Name => "name",
            Self::Bounds => "bounds",
            Self::Literal => "literal",
            Self::UnverifiedInclude => "unverifiedInclude",
            Self::Included => "included",
            Self::MacroText => "macroText",
        }
    }

    /// Whether this cause keeps the answer `partial`.
    pub fn blocks(self) -> bool {
        self <= Self::Bounds
    }
}

/// #1795: every cause code, closed, in rank order.
pub const CAUSES: [&str; 9] = [
    "unread",
    "include",
    "alias",
    "name",
    "bounds",
    "literal",
    "unverifiedInclude",
    "included",
    "macroText",
];

/// #1795: how many candidate rows a summary lists, and their encoded bytes.
pub const CANDIDATES: usize = 8;
pub const CANDIDATE_BYTES: usize = 2048;
/// #1795: how many gap samples a `textual`-capable summary lists, and their encoded bytes.
pub const GAP_SAMPLE_BYTES: usize = 1024;

/// #1795: one in-gap occurrence of an incoming-calls answer's name, unverified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: String,
    pub line: u64,
    /// The bytes of the written name there, `r#` included, unless the place only might spell
    /// it. They are compared (#1690), never shown.
    pub written: Option<std::ops::Range<usize>>,
    pub cause: &'static str,
    pub region: &'static str,
}

impl Candidate {
    pub fn value(&self) -> serde_json::Value {
        serde_json::json!({"path":self.path,"line":self.line,"cause":self.cause,
            "region":self.region,"unverified":true})
    }
}

/// #1795: one sampled gap document, with its cause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextualGap {
    pub path: String,
    pub line: u64,
    pub cause: &'static str,
}

impl TextualGap {
    pub fn value(&self) -> serde_json::Value {
        serde_json::json!({"path":self.path,"line":self.line,"cause":self.cause})
    }
}

/// The encoded bytes of a JSON array holding `rows` of these encoded sizes.
fn list_bytes(rows: impl IntoIterator<Item = usize>) -> usize {
    let mut bytes = 2;
    for (index, row) in rows.into_iter().enumerate() {
        bytes += row + usize::from(index > 0);
    }
    bytes
}

fn encoded(value: &serde_json::Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// #1795: an incoming-calls answer's gap documents by cause, and the candidate rows and gap
/// samples that fit their byte caps, filled in path order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Textual {
    /// Documents per cause code.
    pub causes: BTreeMap<&'static str, u64>,
    /// One row per `name`, `alias` or `literal` document, at most [`CANDIDATES`] within
    /// [`CANDIDATE_BYTES`].
    pub candidates: Vec<Candidate>,
    /// The blocking documents with no candidate row (`unread`, `include`, `bounds`), at most
    /// [`SAMPLES`] within [`GAP_SAMPLE_BYTES`].
    pub blocking: Vec<TextualGap>,
    /// The first documents holding an unverified `OUT_DIR` include, at it, whatever their
    /// cause; the summary samples them after the blocking ones, as they fit.
    pub unverified: Vec<TextualGap>,
    /// Owner ruling 10: the documents holding an unverified `OUT_DIR` include, whatever their
    /// cause.
    pub unverified_includes: u64,
    /// The `include` documents outside the searched documents.
    pub outside: u64,
    /// The documents the answer searches.
    pub searched: u64,
    /// A candidate row, or a blocking sample, did not fit its byte cap: no later document's
    /// row is tried, so each answer reads at most [`CANDIDATES`] + 1 candidate lines and
    /// [`SAMPLES`] + 1 blocking ones.
    pub candidates_full: bool,
    pub blocking_full: bool,
    /// #2154: the answer is the list of a Rust function or method that has a name.
    pub rust_calls: bool,
    /// The same for any Rust declaration.
    pub rust: bool,
    /// The searched documents whose code spells the name, but that count for another cause.
    pub other_mentions: u64,
    /// A searched document has the name in a string a macro keeps, or wasn't read, or the
    /// search of one stopped before its end.
    pub unaccounted: bool,
    /// The first [`PLACES`] documents that count in `unreadSource`, and those that only hold
    /// an unverified `OUT_DIR` include, in path order, and how many there are of both.
    pub places: [Vec<UnreadPlace>; 2],
    pub unread_documents: u64,
}

/// #2154: one file that couldn't be read or followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadPlace {
    pub path: String,
    pub line: u64,
    pub kind: &'static str,
}

/// #2154: how many of them a compact answer names, and their encoded bytes.
pub const PLACES: usize = 8;
pub const PLACE_BYTES: usize = 1024;

impl Textual {
    pub fn count(&self, cause: Cause) -> u64 {
        self.causes.get(cause.code()).copied().unwrap_or(0)
    }

    /// #2154: whether every direct call by the name in the searched documents is in the list
    /// or in its omitted counts: no code, string or call without a name key has it besides.
    pub fn calls_accounted(&self) -> bool {
        self.rust_calls
            && !self.unaccounted
            && self.other_mentions == 0
            && [Cause::Name, Cause::Alias, Cause::Bounds, Cause::Literal]
                .iter()
                .all(|cause| self.count(*cause) == 0)
    }

    /// #2154: the rows of `unreadPlaces`, those of `OUT_DIR` last, and how many documents have
    /// none.
    pub fn unread_places(&self) -> (Vec<serde_json::Value>, u64) {
        let mut rows = Vec::new();
        let mut sizes = Vec::new();
        for place in self.places.iter().flatten().take(PLACES) {
            let row = serde_json::json!({"path":place.path,"line":place.line,"kind":place.kind});
            sizes.push(encoded(&row));
            if list_bytes(sizes.iter().copied()) > PLACE_BYTES {
                break;
            }
            rows.push(row);
        }
        let more = self.unread_documents - rows.len() as u64;
        (rows, more)
    }

    /// Whether no gap document keeps the answer `partial`.
    pub fn clear(&self) -> bool {
        CAUSES
            .iter()
            .zip([true, true, true, true, true, false, false, false, false])
            .all(|(code, blocks)| !blocks || self.causes.get(code).copied().unwrap_or(0) == 0)
    }

    /// The gap samples: the blocking ones, then the unverified includes that still fit.
    pub fn gaps(&self) -> Vec<TextualGap> {
        let mut gaps = self.blocking.clone();
        let mut sizes: Vec<usize> = gaps.iter().map(|gap| encoded(&gap.value())).collect();
        for gap in &self.unverified {
            if gaps.len() >= SAMPLES {
                break;
            }
            let size = encoded(&gap.value());
            if list_bytes(sizes.iter().copied().chain([size])) <= GAP_SAMPLE_BYTES {
                sizes.push(size);
                gaps.push(gap.clone());
            }
        }
        gaps
    }
}

/// One document's first unmeasured place that could hold a site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnmeasuredPlace {
    pub path: String,
    pub line: u64,
}

/// #1688: the documents of a file-level references answer whose uncovered source could hold
/// another of its sites, with why each is uncovered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceGaps {
    pub documents: u64,
    /// The first [`SAMPLES`] of them, in document order, each at its first uncovered place.
    pub samples: Vec<ReferenceGap>,
    /// How many documents each cause leaves uncovered.
    pub causes: BTreeMap<&'static str, u64>,
}

/// One document's first uncovered place, and why it is uncovered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceGap {
    pub path: String,
    pub line: u64,
    pub cause: &'static str,
}

impl ReferenceGaps {
    /// The causes, most documents first, then by code.
    pub fn causes(&self) -> Vec<(&'static str, u64)> {
        let mut causes: Vec<_> = self.causes.iter().map(|(c, n)| (*c, *n)).collect();
        causes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        causes
    }
}

/// #1688: why a document's source is uncovered for references, as a stable code, from its
/// selected native tuple. Recorded opaque gaps the producer did not prove are
/// `opaqueMacros`; the whole document is uncovered for every other cause.
fn reference_gap_cause(
    state: &str,
    diagnostic: Option<&str>,
    available: Option<bool>,
) -> &'static str {
    if let Some(skip) = crate::skipped_source::SKIPS
        .iter()
        .find(|skip| Some(skip.diagnostic()) == diagnostic)
    {
        return match skip {
            crate::skipped_source::Skip::Oversized => "oversized",
            crate::skipped_source::Skip::NotUtf8 => "notUtf8",
            crate::skipped_source::Skip::NonRegular => "nonRegular",
        };
    }
    if state == "failed" {
        return "extractionFailed";
    }
    match diagnostic {
        Some(text) if text.starts_with("parser recovered") => "syntaxError",
        Some(text) if text.starts_with("syntax beyond native walk bounds") => "walkBounds",
        Some(text) if text == crate::measured_parse::DIAGNOSTIC => "parseBudget",
        Some(text) if text == crate::evidence_limits::DIAGNOSTIC => "evidenceBudget",
        Some(OPAQUE_ONLY_DIAGNOSTIC) => "opaqueMacros",
        _ if available != Some(true) => "noReferenceInventory",
        _ => "other",
    }
}

/// What an answer's site would look like in unmeasured source.
#[derive(Clone, Copy, Debug)]
pub enum Probe<'a> {
    /// A call spelled with this decoded name (incoming calls, caller graphs).
    Name(&'a str),
    /// A reference spelled with this decoded name (incoming references, #1684). Unlike a
    /// call, it may be an implicit capture in a format string's placeholder (#1738).
    Reference(&'a str),
    /// A declaration whose name contains this text, ignoring ASCII case (find).
    Contains(&'a str),
    /// Any call inside the byte range (outgoing calls, callee graphs).
    CallWithin(usize, usize),
    /// Anything inside the byte range (one declaration's own record).
    Within(usize, usize),
}

/// A probe that matches anything, for a [`Blocker`] no answer probe reads.
const ANY: Probe<'static> = Probe::Within(0, usize::MAX);

/// The coverage diagnostic of a document whose only unmeasured source is its recorded opaque
/// Rust token-tree gaps, exactly as native extraction (`src/native_evidence/extract.rs`)
/// writes it. It is repeated here, not exported from there, so the hashed extractor inputs
/// stay byte-identical; `recorded_only_diagnostic_is_the_extractors` checks the two agree.
pub(crate) const OPAQUE_ONLY_DIAGNOSTIC: &str = "opaque Rust macro/attribute token trees skipped; calls and definitions inside were not measured";

/// Whether a selected tuple's only unmeasured source is its recorded gap ranges: a `partial`
/// tuple whose diagnostic says its sole gaps are opaque Rust token trees. Parser recovery,
/// walk bounds, a kept file module and a failed tuple can leave unrecorded source unmeasured,
/// so they cover the whole document. An unselected or complete tuple has none in scope.
fn recorded_only(state: &str, diagnostic: Option<&str>) -> bool {
    state == "partial" && diagnostic == Some(OPAQUE_ONLY_DIAGNOSTIC)
}

/// Whether a tuple's diagnostic says capture admitted the source without reading its text
/// (oversized, not UTF-8, or not a regular file, #576).
fn unread(diagnostic: Option<&str>) -> bool {
    diagnostic.is_some_and(|diagnostic| {
        crate::skipped_source::SKIPS
            .iter()
            .any(|skip| skip.diagnostic() == diagnostic)
    })
}

/// A document's unmeasured byte ranges: its merged recorded gaps when they are its only
/// unmeasured source, else the whole document. `gaps` are sorted by start.
fn ranges(recorded: bool, length: usize, gaps: &[(i64, i64)]) -> Result<Vec<(usize, usize)>> {
    if !recorded || gaps.is_empty() {
        return Ok(vec![(0, length)]);
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &(start, end) in gaps {
        let (start, end) = (usize::try_from(start)?, usize::try_from(end)?);
        ensure!(
            start < end && end <= length,
            SelectedIntegrity("store_unavailable: native gap outside its document".into())
        );
        match ranges.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => ranges.push((start, end)),
        }
    }
    Ok(ranges)
}

/// Grouped rows read between two deadline checks.
const CHECK_ROWS: usize = 1024;

/// An ASCII identifier byte. A non-ASCII byte never ends or starts an identifier here: it may
/// be a separator (U+00A0 in JavaScript) and, where it could be part of a name, the other
/// spellings below cover it.
fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The bytes of U+212A KELVIN SIGN, the one identifier character whose NFC form is ASCII
/// (`K`); U+037E and U+1FEF normalize to punctuation.
const KELVIN: &[u8] = "\u{212A}".as_bytes();

/// The first place in `text` that could spell `name` other than byte for byte, under the
/// language's identifier comparison: any non-ASCII byte for a non-ASCII name, or in Python
/// (NFKC folds many characters to ASCII); a `\u` escape in Java, JavaScript and TypeScript,
/// whose identifiers have no other escape (#2080); in Rust (NFC) the Kelvin sign for a name
/// with a `K`. `fold` also lets a lowercase `k` count, for the case-insensitive find probe.
fn other_spelling(text: &[u8], language: &str, name: &str, fold: bool) -> Option<usize> {
    let known = matches!(
        language,
        "python" | "java" | "javascript" | "typescript" | "rust"
    );
    // Each rule that applies is a possible spelling; the earliest place wins.
    let non_ascii = !name.is_ascii() || language == "python" || !known;
    let escape = matches!(language, "java" | "javascript" | "typescript") || !known;
    let kelvin = language == "rust"
        && name
            .bytes()
            .any(|byte| byte == b'K' || (fold && byte == b'k'));
    let byte = text.iter().enumerate().position(|(at, &byte)| {
        (non_ascii && byte >= 0x80)
            || (escape && byte == b'\\' && (!known || text.get(at + 1) == Some(&b'u')))
    });
    min(
        byte,
        kelvin.then(|| occurrences(text, KELVIN).next()).flatten(),
    )
}

/// The first offset in `text` where `probe` could match, conservatively.
fn first_match(text: &[u8], language: &str, rust_opaque: bool, probe: Probe<'_>) -> Option<usize> {
    match probe {
        Probe::Name(name) | Probe::Reference(name) => {
            let needle = name.as_bytes();
            let exact = (!needle.is_empty())
                .then(|| {
                    occurrences(text, needle).find(|&at| {
                        (at == 0 || !identifier_byte(text[at - 1]))
                            && text
                                .get(at + needle.len())
                                .is_none_or(|&byte| !identifier_byte(byte))
                    })
                })
                .flatten();
            min(exact, other_spelling(text, language, name, false))
        }
        Probe::Contains(query) => {
            let needle = query.as_bytes().to_ascii_lowercase();
            let folded = text.to_ascii_lowercase();
            let exact = if needle.is_empty() {
                Some(0)
            } else {
                occurrences(&folded, &needle).next()
            };
            min(exact, other_spelling(text, language, query, true))
        }
        // A Rust call always has a `(` outside literals and comments; an unmeasured region of
        // another kind could hide any.
        Probe::CallWithin(..) if rust_opaque => text.iter().position(|&byte| byte == b'('),
        Probe::CallWithin(..) | Probe::Within(..) => (!text.is_empty()).then_some(0),
    }
}

/// Every offset where `needle` (not empty) starts in `text`: a scan for its first byte, then
/// a comparison only where that byte occurs.
pub(crate) fn occurrences<'t>(
    text: &'t [u8],
    needle: &'t [u8],
) -> impl Iterator<Item = usize> + 't {
    let first = needle[0];
    text.iter()
        .enumerate()
        .filter(move |&(at, &byte)| byte == first && text[at..].starts_with(needle))
        .map(|(at, _)| at)
}

fn min(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// #1738: the macros whose literal arguments stay literals, each with the crates it may be
/// qualified by: the std and core format, assertion and data macros, Decision 0019's measured
/// macros, and the conventional ecosystem data, event and test macros (`json!`, `anyhow!`,
/// `log`, `tracing`, `rusqlite`'s `params!` and `proptest`). Any other macro, a user
/// `macro_rules!` included, may emit any call or turn a literal into code: forward it to
/// `include!`, or concatenate it into an identifier.
const LITERAL_MACROS: &[(&[u8], &[&[u8]])] = &[
    (b"format", STD),
    (b"print", STD),
    (b"println", STD),
    (b"eprint", STD),
    (b"eprintln", STD),
    (b"write", STD),
    (b"writeln", STD),
    (b"format_args", STD),
    (b"panic", STD),
    (b"unreachable", STD),
    (b"todo", STD),
    (b"unimplemented", STD),
    (b"assert", STD),
    (b"assert_eq", STD),
    (b"assert_ne", STD),
    (b"debug_assert", STD),
    (b"debug_assert_eq", STD),
    (b"debug_assert_ne", STD),
    (b"matches", STD),
    (b"vec", STD),
    (b"dbg", STD),
    (b"concat", STD),
    (b"stringify", STD),
    (b"env", STD),
    (b"option_env", STD),
    (b"include_str", STD),
    (b"include_bytes", STD),
    (b"line", STD),
    (b"file", STD),
    (b"column", STD),
    (b"module_path", STD),
    (b"cfg", STD),
    (b"compile_error", STD),
    // #1788 B3: binding-safe, ratified by the supervisor (2026-12-20). Its tokens still get
    // every nested check.
    (b"thread_local", &[b"std"]),
    (b"json", &[b"serde_json"]),
    (b"anyhow", &[b"anyhow"]),
    (b"bail", &[b"anyhow"]),
    (b"ensure", &[b"anyhow"]),
    (b"trace", LOG),
    (b"debug", LOG),
    (b"info", LOG),
    (b"warn", LOG),
    (b"error", LOG),
    (b"event", &[b"tracing"]),
    (b"params", &[b"rusqlite"]),
    (b"named_params", &[b"rusqlite"]),
    (b"proptest", &[b"proptest"]),
    (b"prop_assert", &[b"proptest"]),
    (b"prop_assert_eq", &[b"proptest"]),
    (b"prop_assert_ne", &[b"proptest"]),
    (b"prop_assume", &[b"proptest"]),
    (b"prop_oneof", &[b"proptest"]),
];
const STD: &[&[u8]] = &[b"std", b"core", b"alloc"];
const LOG: &[&[u8]] = &[b"log", b"tracing"];

/// #1788 B: ecosystem macros whose literal arguments stay literals, proved only when
/// qualified by exactly their crate (`tokio::select!`, `::tokio::select!`). Their short names
/// are common in user code, so an unqualified invocation stays a user macro, even after
/// `use tokio::select;`. They are not [`listed`] names.
const QUALIFIED_MACROS: &[(&[u8], &[&[u8]])] = &[
    (b"tokio", &[b"select", b"join", b"try_join", b"pin"]),
    (
        b"futures",
        &[
            b"select",
            b"select_biased",
            b"join",
            b"try_join",
            b"pin_mut",
        ],
    ),
    (
        b"tracing",
        &[
            b"enabled",
            b"span",
            b"trace_span",
            b"debug_span",
            b"info_span",
            b"warn_span",
            b"error_span",
        ],
    ),
    (b"log", &[b"log", b"log_enabled"]),
    (b"anyhow", &[b"format_err"]),
];

/// Whether `crate_name::name!` is a [`QUALIFIED_MACROS`] entry.
fn qualified(crate_name: &[u8], name: &[u8]) -> bool {
    QUALIFIED_MACROS
        .iter()
        .any(|(home, names)| *home == crate_name && names.contains(&name))
}

/// The crates that [`LITERAL_MACROS`] and [`QUALIFIED_MACROS`] come from, the only roots an
/// import may keep one from.
const KNOWN_CRATES: &[&[u8]] = &[
    b"std",
    b"core",
    b"alloc",
    b"serde_json",
    b"log",
    b"tracing",
    b"anyhow",
    b"rusqlite",
    b"proptest",
    b"tokio",
    b"futures",
];

/// Whether `name` is on [`LITERAL_MACROS`] or is the built-in `include!`: the names a
/// document can shadow.
fn listed(name: &[u8]) -> bool {
    name == b"include" || LITERAL_MACROS.iter().any(|(listed, _)| *listed == name)
}

/// The names of [`LITERAL_MACROS`] that have a format string. A region that is one string
/// literal is the format string of one of them (Decision 0019 item 4).
const FORMAT_MACROS: &[&[u8]] = &[
    b"format",
    b"print",
    b"println",
    b"eprint",
    b"eprintln",
    b"write",
    b"writeln",
    b"format_args",
    b"panic",
    b"unreachable",
    b"todo",
    b"unimplemented",
    b"assert",
    b"assert_eq",
    b"assert_ne",
    b"debug_assert",
    b"debug_assert_eq",
    b"debug_assert_ne",
    b"anyhow",
    b"bail",
    b"ensure",
    b"trace",
    b"debug",
    b"info",
    b"warn",
    b"error",
];

/// One token of Rust text as the region scanner reads it. Whitespace is never a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lexeme {
    Comment,
    Char,
    /// A string literal, with its text's range and whether it is raw.
    Str(usize, usize, bool),
    /// A lifetime's or label's `'`; its name is the word that follows.
    Quote,
    /// An identifier, keyword, raw identifier (`r#name`) or number: ASCII identifier bytes and
    /// any non-ASCII byte (an identifier character or rare whitespace), so a word directly
    /// before a quote is always seen whole.
    Word,
    /// One other byte.
    Punct,
}

/// The tokens of Rust text from its start, each as `(start, end, lexeme)`. Wherever the
/// tokenizer cannot be sure of a token boundary (a literal or comment it cannot close, a quote
/// it cannot classify, a word directly before a quote that is not a literal prefix), it stops
/// and sets `uncertain`: the rest of the text is unread.
pub(crate) struct Lexer<'t> {
    text: &'t [u8],
    at: usize,
    uncertain: bool,
    /// Where the tokenizer stopped unsure, when it did (#1802).
    stopped: Option<usize>,
}

impl<'t> Lexer<'t> {
    pub(crate) fn new(text: &'t [u8]) -> Self {
        // A byte order mark that starts a file is no part of its first word.
        let at = if text.starts_with("\u{feff}".as_bytes()) {
            3
        } else {
            0
        };
        Self {
            text,
            at,
            uncertain: false,
            stopped: None,
        }
    }

    /// Whether the tokenizer stopped before the end.
    pub(crate) fn uncertain(&self) -> bool {
        self.uncertain
    }

    fn stop(&mut self) -> Option<(usize, usize, Lexeme)> {
        self.uncertain = true;
        self.stopped = Some(self.at);
        self.at = self.text.len();
        None
    }
}

impl Iterator for Lexer<'_> {
    type Item = (usize, usize, Lexeme);

    fn next(&mut self) -> Option<Self::Item> {
        let text = self.text;
        loop {
            let at = self.at;
            let byte = *text.get(at)?;
            // #1788: Rust's whitespace (Pattern_White_Space) separates tokens.
            let space = rust_space(text, at);
            if space > 0 {
                self.at += space;
                continue;
            }
            let (end, lexeme) = match byte {
                b'/' if text.get(at + 1) == Some(&b'/') => {
                    let end = text[at..]
                        .iter()
                        .position(|&byte| byte == b'\n')
                        .map_or(text.len(), |n| at + n);
                    (end, Lexeme::Comment)
                }
                b'/' if text.get(at + 1) == Some(&b'*') => match block_comment_end(text, at) {
                    Some(end) => (end, Lexeme::Comment),
                    None => return self.stop(),
                },
                b'"' => match string_end(text, at + 1) {
                    Some(end) => (end, Lexeme::Str(at + 1, end - 1, false)),
                    None => return self.stop(),
                },
                b'\'' => match char_end(text, at) {
                    Some(Quote::Char(end)) => (end, Lexeme::Char),
                    Some(Quote::Lifetime) => (at + 1, Lexeme::Quote),
                    None => return self.stop(),
                },
                byte if word_byte(byte) => {
                    let mut word = word_end(text, at);
                    let hashes = text[word..].iter().take_while(|&&b| b == b'#').count();
                    let prefix = &text[at..word];
                    let next = text.get(word + hashes);
                    if matches!(prefix, b"r" | b"br" | b"cr") && next == Some(&b'"') {
                        // A raw string, `r"…"` or `r#"…"#`.
                        let open = word + hashes + 1;
                        let mut closing = vec![b'"'];
                        closing.resize(hashes + 1, b'#');
                        match occurrences(&text[open..], &closing).next() {
                            Some(n) => {
                                (open + n + closing.len(), Lexeme::Str(open, open + n, true))
                            }
                            None => return self.stop(),
                        }
                    } else if matches!(prefix, b"b" | b"c") && hashes == 0 && next == Some(&b'"') {
                        match string_end(text, word + 1) {
                            Some(end) => (end, Lexeme::Str(word + 1, end - 1, false)),
                            None => return self.stop(),
                        }
                    } else {
                        if prefix == b"r" && hashes == 1 && identifier_starts(text, word + 1) {
                            // A raw identifier, `r#name`, is one token.
                            word = word_end(text, word + 1);
                        }
                        // A byte literal `b'x'` is read from its quote. Any other word
                        // directly before a quote is not a token boundary this scan knows.
                        match text.get(word) {
                            Some(b'\'') if &text[at..word] == b"b" => {
                                self.at = word;
                                continue;
                            }
                            Some(b'"' | b'\'') => return self.stop(),
                            _ => (word, Lexeme::Word),
                        }
                    }
                }
                _ => (at + 1, Lexeme::Punct),
            };
            self.at = end;
            return Some((at, end, lexeme));
        }
    }
}

/// #1788 C1: the keywords of every edition (2015's strict and reserved keywords). Followed by
/// `!`, such a word is the prefix operator, never a macro name: Rust allows a keyword as a
/// macro name only raw. `async`, `await`, `dyn`, `try` and `gen` are identifiers in edition
/// 2015, which this reader does not track, so they stay macro names; so do the weak keywords.
const KEYWORDS: &[&[u8]] = &[
    b"as",
    b"break",
    b"const",
    b"continue",
    b"crate",
    b"else",
    b"enum",
    b"extern",
    b"false",
    b"fn",
    b"for",
    b"if",
    b"impl",
    b"in",
    b"let",
    b"loop",
    b"match",
    b"mod",
    b"move",
    b"mut",
    b"pub",
    b"ref",
    b"return",
    b"self",
    b"Self",
    b"static",
    b"struct",
    b"super",
    b"trait",
    b"true",
    b"type",
    b"unsafe",
    b"use",
    b"where",
    b"while",
    b"abstract",
    b"become",
    b"box",
    b"do",
    b"final",
    b"macro",
    b"override",
    b"priv",
    b"typeof",
    b"unsized",
    b"virtual",
    b"yield",
];

/// Whether `word`, as written (a raw identifier is not), is a keyword of every edition.
fn keyword(word: &[u8]) -> bool {
    KEYWORDS.contains(&word)
}

/// An open delimiter of a scanned region: a plain group; the token tree of a macro invocation
/// that is a proved [`LITERAL_MACROS`] or [`QUALIFIED_MACROS`] one, a literal-inert local
/// macro (#1788), any other macro or the built-in `include!`; or the body of a `macro_rules!`
/// definition.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Plain,
    Trusted,
    Inert,
    Untrusted,
    Include,
    Definition,
}

/// The kinds of group open at one point, as a set: a scan never walks its open groups.
#[derive(Clone, Copy, Default)]
struct Open(u8);

impl Open {
    fn with(self, group: Group) -> Self {
        Self(self.0 | 1 << group as u8)
    }

    fn has(self, group: Group) -> bool {
        self.0 & 1 << group as u8 != 0
    }

    /// Whether any open group is not a plain one.
    fn in_macro(self) -> bool {
        self.0 & !Self::default().with(Group::Plain).0 != 0
    }
}

/// A string literal kept as code: its range, and its text's range unless it is raw.
type Kept = (usize, usize, Option<(usize, usize)>);

/// One scanned opaque Rust region: [`rust_masks`] for calls and for references, the first
/// literal and the first string literal kept as code, the first invocation of a macro that is
/// not a proved [`LITERAL_MACROS`] one, and the offset of each built-in `include!`'s name.
struct Scan {
    calls: Vec<u8>,
    references: Vec<u8>,
    code_literal: Option<usize>,
    /// The first string literal kept as code: it could hold any name.
    code_string: Option<usize>,
    /// The range of each string literal kept as code (#1795: a name there is a `literal`),
    /// with its text's range when it is not raw: only that text has escapes to decode.
    kept: Vec<Kept>,
    /// #1813: each identifier that a helper attribute's string spells, at its offset. The
    /// string is blank in both copies: it holds these names and no other.
    named: Vec<(usize, String)>,
    /// The first include-capable signal, which could hold any name: (#1788 C4) a `mod` token in
    /// a macro's tokens or an invocation of a macro whose body has one, (#1802) the word
    /// `include` handed to a macro, a macro named `include` that is not the built-in, `$m!`,
    /// or a token boundary the scan could not read.
    signal: Option<usize>,
    /// The scan couldn't read a token boundary, so neither the code nor the strings after it
    /// were checked (#2154).
    stopped: bool,
    untrusted_macro: Option<usize>,
    /// The offset of each built-in `include!`'s name, and whether it is written inside another
    /// macro's tokens or a `macro_rules!` body (#1802), where it resolves from wherever the
    /// macro is invoked, so its path proves nothing.
    includes: Vec<(usize, bool)>,
    /// The range of each placeholder written into `references`, which starts at its `{`.
    placeholders: Vec<(usize, usize)>,
}

/// #1738: what measuring an opaque Rust region as Rust could find there, as two copies of its
/// bytes with the rest blanked to spaces, so offsets are kept. `start` is the region's offset in
/// its document.
///
/// - **Comments** never hold a site, so both copies blank them.
/// - **Literals** are blanked (with `trust`) only where every macro invocation around them in
///   the region is a proved [`LITERAL_MACROS`] one: invoked unqualified with a name the
///   document does not define, import from elsewhere or rename to ([`Identity`]), or qualified
///   by exactly one of its crates (`serde_json::json!`); a [`QUALIFIED_MACROS`] one qualified by
///   exactly its crate; or a literal-inert local macro (#1788, [`Identity::inert`]). There a
///   literal is a literal: it cannot hold a call, so `calls` blanks it. `references` keeps the
///   inside of each `{…}` placeholder of a string literal, where a format macro reads implicit
///   captures and `name$` widths, which may name a `const` or `static`; a non-raw literal is
///   judged by its decoded value. A region that is one string literal is a format string
///   (Decision 0019 item 4), blanked unless an untrusted format macro name is invoked in the
///   document. Literals outside any macro (attributes, `macro_rules!` bodies, `matches!`
///   patterns) are blanked too. A helper attribute's string is noted on its own (#1813): it
///   holds the names it spells, and no other.
/// - **Inside any other macro**, literals stay code and the scan notes them, and the macro
///   itself: such a macro may emit any call, forward a literal to `include!`, or concatenate
///   it into an identifier. A literal-inert local macro is still noted as a macro, since it may
///   emit a call.
/// - **A `mod` token in any macro's tokens** (#1788 C4) could load a file this reader never
///   captured, so the region could hold any name there; so could an invocation of a macro
///   whose `macro_rules!` body has one ([`Identity::module_macros`]).
/// - **Include-capable tokens** (#1802) could bring in source this reader never captured, so
///   the region could hold any name there: the word `include` inside a user or inert macro's
///   tokens or a `macro_rules!` body (`invoke!(include)` with `$m!(…)`), a macro named
///   `include` that is not the proved built-in (`facade::include!`), and a macro invoked
///   through a metavariable (`$m!`). A built-in `include!` inside another macro's tokens or a
///   `macro_rules!` body is recorded as nested: its path resolves from the invocation.
/// - **Everything else is code**, including the name of a `name = value` format argument: a
///   bare `format!` may be a user macro that calls it.
///
/// The region starts at a token, since every gap is a whole syntax node or token run. Wherever
/// the scan is unsure of a token boundary ([`Lexer`]), it stops and the rest of the region
/// stays code: a false `partial` is safe, a false `complete` is not.
fn rust_masks(text: &[u8], start: usize, identity: &Identity, trust: bool) -> Scan {
    // The group the token tree of the macro invoked by `path` opens.
    let group = |path: &[(usize, usize)]| {
        let names: Vec<&[u8]> = path
            .iter()
            .map(|&(from, to)| stripped(&text[from..to]))
            .collect();
        let Some((name, qualifiers)) = names.split_last() else {
            return Group::Untrusted;
        };
        if qualifiers.is_empty() && identity.inert.contains(&(start + path[0].0)) {
            return Group::Inert;
        }
        if identity.poisoned {
            return Group::Untrusted;
        }
        if let [crate_name] = qualifiers
            && qualified(crate_name, name)
        {
            return Group::Trusted;
        }
        if !listed(name) {
            return Group::Untrusted;
        }
        let proved = match qualifiers {
            [] => !identity.untrusted.contains(*name),
            [crate_name] => home(name).contains(crate_name),
            _ => false,
        };
        match (proved, *name == b"include") {
            (false, _) => Group::Untrusted,
            (true, true) => Group::Include,
            (true, false) => Group::Trusted,
        }
    };
    let mut scan = Scan {
        calls: text.to_vec(),
        references: text.to_vec(),
        code_literal: None,
        code_string: None,
        kept: Vec::new(),
        named: Vec::new(),
        signal: None,
        stopped: false,
        untrusted_macro: None,
        includes: Vec::new(),
        placeholders: Vec::new(),
    };
    // Read in step with the tokens below, which are the same.
    let mut helpers = attributes::helper_strings(text).into_iter().peekable();
    // Each open delimiter; the macro path being read: its words, the colons since the last
    // one, and whether a `!` followed it; and whether the path is a `macro_rules!` name.
    // The kinds of group open at each depth, the outer ones included.
    let mut groups: Vec<Open> = Vec::new();
    let mut path: Vec<(usize, usize)> = Vec::new();
    let mut colons = 0_u8;
    let mut bang = false;
    let mut defining = false;
    // #1802: whether the last token was `$`, and whether the path being read starts with a
    // metavariable (`$m`).
    let mut dollar = false;
    let mut metavariable = false;
    // The end of the previous token: the bytes between two tokens are Rust whitespace.
    let mut separated = 0;
    let mut lexer = Lexer::new(text);
    for (at, end, lexeme) in lexer.by_ref() {
        // Only separators are written as ASCII spaces; a literal or comment keeps its bytes,
        // so an `include!` path is looked up as written.
        blank_rust_spaces(&mut scan.calls[separated..at]);
        blank_rust_spaces(&mut scan.references[separated..at]);
        separated = end;
        // A comment between `$` and its name keeps the `$` pending (`$ /* … */ m!`).
        let after_dollar = if lexeme == Lexeme::Comment {
            dollar
        } else {
            std::mem::take(&mut dollar)
        };
        let open = groups.last().copied().unwrap_or_default();
        let token = match lexeme {
            Lexeme::Quote => {
                path.clear();
                (colons, bang, defining) = (0, false, false);
                continue;
            }
            Lexeme::Word => {
                let word = &text[at..end];
                // C4: a module item a macro could emit.
                if word == b"mod" && open.in_macro() {
                    scan.signal.get_or_insert(at);
                }
                // #1802: `include` handed to a macro that could invoke it with any tokens.
                if stripped(word) == b"include"
                    && [Group::Untrusted, Group::Inert, Group::Definition]
                        .iter()
                        .any(|&group| open.has(group))
                {
                    scan.signal.get_or_insert(at);
                }
                defining = bang
                    && matches!(path.as_slice(), [(from, to)] if stripped(&text[*from..*to]) == b"macro_rules");
                if colons == 2 && !bang {
                    path.push((at, end));
                } else {
                    path = vec![(at, end)];
                    metavariable = after_dollar;
                }
                (colons, bang) = (0, false);
                continue;
            }
            Lexeme::Punct => {
                let byte = text[at];
                // C1: a keyword before `!` is the operator, not a macro name.
                // A metavariable named like a keyword (`$if !`) is never the operator.
                let operator = !metavariable
                    && matches!(path.as_slice(), [(from, to)] if keyword(&text[*from..*to]));
                match byte {
                    b':' if !bang && colons < 2 => colons += 1,
                    b'!' if !path.is_empty() && colons == 0 && !bang && !operator => {
                        // #1802: `$m !` invokes whatever `$m` names, `include` included,
                        // whatever its tokens are (`$m ! $args` too).
                        if metavariable && path.len() == 1 {
                            scan.signal.get_or_insert(path[0].0);
                        }
                        bang = true;
                    }
                    b'(' | b'[' | b'{' => {
                        let group = if defining {
                            Group::Definition
                        } else if bang {
                            group(&path)
                        } else {
                            Group::Plain
                        };
                        if matches!(group, Group::Untrusted | Group::Inert) {
                            scan.untrusted_macro.get_or_insert(path[0].0);
                        }
                        if group == Group::Include
                            && let Some(&(_, to)) = path.last()
                        {
                            scan.includes.push((to - b"include".len(), open.in_macro()));
                        }
                        if bang
                            && let Some(&(from, to)) = path.last()
                            && group != Group::Include
                            && (stripped(&text[from..to]) == b"include"
                                || (metavariable && path.len() == 1))
                        {
                            // #1802: a macro named `include` that is not the proved built-in,
                            // or one invoked through a metavariable, could be `include!`.
                            scan.signal.get_or_insert(path[0].0);
                        }
                        if bang
                            && let Some(&(from, to)) = path.last()
                            && matches!(stripped(&text[from..to]), b"concat_idents" | b"paste")
                        {
                            // #1795: these build identifiers from their tokens, so the region
                            // could hold any name a text search cannot find (`macroText`).
                            scan.code_string.get_or_insert(path[0].0);
                        }
                        if bang
                            && let Some(&(from, to)) = path.last()
                            && identity
                                .module_macros
                                .contains(&*macro_name(&text[from..to]))
                        {
                            // C4: the macro's body could load a module file here.
                            scan.signal.get_or_insert(path[0].0);
                        }
                        groups.push(open.with(group));
                        path.clear();
                        (colons, bang) = (0, false);
                    }
                    b')' | b']' | b'}' => {
                        groups.pop();
                        path.clear();
                        (colons, bang) = (0, false);
                    }
                    _ => {
                        path.clear();
                        (colons, bang) = (0, false);
                        dollar = byte == b'$';
                    }
                }
                defining = false;
                continue;
            }
            token => token,
        };
        let helper = helpers.next_if_eq(&at).is_some();
        let skip = match token {
            Lexeme::Comment => true,
            _ => {
                path.clear();
                (colons, bang, defining) = (0, false, false);
                let bare = at == 0 && end == text.len() && matches!(token, Lexeme::Str(..));
                let skip = trust
                    && !open.has(Group::Untrusted)
                    && !open.has(Group::Include)
                    && !(bare && identity.format_untrusted);
                // A built-in `include!`'s own argument, its `concat!` and `env!` included, is
                // judged as an include.
                if !skip && !open.has(Group::Include) {
                    scan.code_literal.get_or_insert(at);
                    if let Lexeme::Str(open, close, raw) = token {
                        scan.code_string.get_or_insert(at);
                        scan.kept.push((at, end, (!raw).then_some((open, close))));
                    }
                }
                skip
            }
        };
        if skip {
            scan.calls[at..end].fill(b' ');
            scan.references[at..end].fill(b' ');
            if let Lexeme::Str(open, close, raw) = token {
                // A helper's string holds only its value's names, for either probe (#1813).
                if helper {
                    let kind = (!raw).then_some(text[at]);
                    let names = attributes::identifiers(&text[open..close], kind);
                    scan.named
                        .extend(names.into_iter().map(|(at, name)| (open + at, name)));
                    continue;
                }
                for (from, to) in
                    keep_placeholders(&text[open..close], &mut scan.references[open..close], raw)
                {
                    scan.placeholders.push((open + from, open + to));
                }
            }
        }
    }
    // #1802: past a token boundary the scan cannot read, a name or reference probe cannot see
    // what the rest holds (an include-capable construct included), so the region holds any
    // name from there. Its text also stays code, so a call probe still matches by its `(`.
    if let Some(at) = lexer.stopped {
        scan.signal = min(scan.signal, Some(at));
        scan.stopped = true;
    }
    scan
}

/// A word as a name: a raw identifier's name without its `r#`.
fn stripped(word: &[u8]) -> &[u8] {
    word.strip_prefix(b"r#").unwrap_or(word)
}

/// [`stripped`], in NFC as Rust compares names: two spellings of a macro's name are one macro.
fn macro_name(word: &[u8]) -> Cow<'_, [u8]> {
    let name = stripped(word);
    std::str::from_utf8(name)
        .ok()
        .filter(|name| !name.is_ascii())
        .and_then(|name| crate::native_records::lookup("rust", name).ok())
        .map_or(Cow::Borrowed(name), |name| Cow::Owned(name.into_bytes()))
}

/// #1738: the masks of one document's opaque Rust regions, given which [`LITERAL_MACROS`]
/// names its scope does not prove ([`Identity`]). Two constructs turn a
/// literal into code:
/// - the built-in `include!` compiles another file's text in place. Its literal is a path;
///   [`Include`] says what the included text could hold.
/// - `${concat(…)}` and `concat_idents!` build identifiers from literals and other tokens. A
///   document whose regions use either keeps every literal as code.
fn rust_regions(regions: Vec<(usize, Vec<u8>)>, path: &str, identity: &Identity) -> Vec<Region> {
    let concat = regions.iter().any(|(start, bytes)| {
        let calls = rust_masks(bytes, *start, identity, true).calls;
        macro_call(&calls, b"concat_idents").is_some() || concat_expr(&calls)
    });
    regions
        .into_iter()
        .map(|(start, bytes)| {
            let mut scan = rust_masks(&bytes, start, identity, !concat);
            // #1795: a `${…}` metavariable expression (`${concat(…)}`) can build an
            // identifier from tokens and literals.
            if let Some(at) = metavariable_expr(&scan.calls) {
                scan.code_string = min(scan.code_string, Some(at));
            }
            let includes = scan
                .includes
                .iter()
                .map(|&(at, nested)| {
                    // #1795 (owner ruling 10): the one unverified build-output shape.
                    if unverified_output(identity, &scan.calls, at, nested) {
                        return (at, Include::OutDir);
                    }
                    // #1802: only a direct `include!` resolves from this document.
                    let include = (!nested)
                        .then(|| include_literal(&scan.calls, at))
                        .flatten()
                        .and_then(|(from, to)| {
                            include_path(path, &scan.calls[from..to]).map(|(path, parent)| {
                                Include::Path {
                                    path,
                                    literal: (from, to),
                                    parent,
                                }
                            })
                        })
                        .unwrap_or(Include::Gap);
                    (at, include)
                })
                .collect();
            Region {
                start,
                masks: Some(Masks {
                    calls: scan.calls,
                    references: scan.references,
                    includes,
                    code_literal: scan.code_literal,
                    code_string: scan.code_string,
                    kept: scan.kept,
                    named: scan.named,
                    signal: scan.signal,
                    stopped: scan.stopped,
                    untrusted_macro: scan.untrusted_macro,
                    placeholders: scan.placeholders,
                }),
                bytes,
            }
        })
        .collect()
}

/// Which [`LITERAL_MACROS`] names (and `include`) a document does not prove are the known
/// macros when invoked unqualified (`untrusted`), and whether a lone format-string region
/// there could belong to one of them: an untrusted format macro name the document invokes
/// (`format_untrusted`).
#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Identity {
    untrusted: BTreeSet<Vec<u8>>,
    format_untrusted: bool,
    /// The document rebinds a crate or macro name in a way this scan cannot follow: it
    /// declares a module named like a known crate, imports a known crate's name from
    /// elsewhere, or renames anything to a known crate or listed name. Then no listed macro or
    /// `include!` there is proved, qualified or not.
    poisoned: bool,
    /// #1788 A: the offset of each invocation's name that resolves to a literal-inert local
    /// macro. Empty in a poisoned or binding-open scope.
    inert: BTreeSet<usize>,
    /// #1788 C4: the macros whose `macro_rules!` body holds a `mod` token, whatever the scope.
    module_macros: BTreeSet<Vec<u8>>,
}

impl Identity {
    /// Read from the whole text, with its comments and literals blanked as a region's are. A
    /// name is untrusted when the document defines it with `macro_rules!`, imports it from
    /// outside [`KNOWN_CRATES`], or renames anything to it; every name is, when it brings in a
    /// crate's macros with `#[macro_use] extern crate` from outside them.
    ///
    /// #1788: a `macro_use` word is read as the attribute only inside an attribute's brackets
    /// or a macro's tokens (C2). The literal-inert local macros are found ([`macros`]), and a
    /// document where a macro could generate a binding is read as poisoned (C3).
    fn of(document: &[u8]) -> Self {
        let mut macros = macros::Document::read(document);
        let module_macros = macros.module_macros();
        let code = rust_masks(document, 0, &Identity::default(), true).calls;
        let mut untrusted: BTreeSet<Vec<u8>> = macro_definitions(&code)
            .into_iter()
            .filter(|name| listed(name))
            .collect();
        let words = |text: &[u8]| -> Vec<(usize, usize)> {
            let mut words = Vec::new();
            let mut at = 0;
            while at < text.len() {
                if identifier_byte(text[at]) {
                    let end = text[at..]
                        .iter()
                        .position(|&byte| !identifier_byte(byte))
                        .map_or(text.len(), |n| at + n);
                    words.push((at, end));
                    at = end;
                } else {
                    at += 1;
                }
            }
            words
        };
        let boundary = |at: usize, len: usize| {
            (at == 0 || !identifier_byte(code[at - 1]))
                && code
                    .get(at + len)
                    .is_none_or(|&byte| !identifier_byte(byte))
        };
        // The word after each `mod` and `as`: a known crate name there, or a listed name after
        // `as`, rebinds what this scan reads by name.
        let next_word = |at: usize| {
            let from = at
                + code[at..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_whitespace())
                    .count();
            let from = if code[from..].starts_with(b"r#") {
                from + 2
            } else {
                from
            };
            let to = code[from..]
                .iter()
                .position(|&byte| !identifier_byte(byte))
                .map_or(code.len(), |n| from + n);
            &code[from..to]
        };
        let mut poisoned = occurrences(&code, b"mod")
            .filter(|&at| boundary(at, 3))
            .any(|at| KNOWN_CRATES.contains(&next_word(at + 3)))
            || occurrences(&code, b"as")
                .filter(|&at| boundary(at, 2))
                .any(|at| {
                    let word = next_word(at + 2);
                    KNOWN_CRATES.contains(&word) || listed(word)
                });
        for at in occurrences(&code, b"use").filter(|&at| boundary(at, 3)) {
            // #1788: `use<…>` is a precise-capturing bound (`impl Trait + use<'a>`), never a
            // `use` item, whose tree cannot start with `<`.
            if code[at + 3..]
                .iter()
                .find(|byte| !byte.is_ascii_whitespace())
                == Some(&b'<')
            {
                continue;
            }
            let tail = &code[at + 3..code.len().min(at + 3 + 4096)];
            // An item this scan cannot read whole proves nothing in the document.
            let Some(end) = tail.iter().position(|&byte| byte == b';') else {
                poisoned = true;
                continue;
            };
            let Some(leaves) = use_leaves(&tail[..end]) else {
                poisoned = true;
                continue;
            };
            for leaf in leaves {
                // A glob from another crate is the stated limit.
                let Some(name) = leaf.name() else { continue };
                let root = leaf.path.first().map(Vec::as_slice);
                let from_home = root.is_some_and(|root| home(name).contains(&root));
                if leaf.alias.is_some() {
                    // A rename is judged by the name it introduces.
                    poisoned |= KNOWN_CRATES.contains(&name) || listed(name);
                } else if listed(name) && from_home {
                    // A listed macro from its own crate (`use anyhow::anyhow;`).
                } else if KNOWN_CRATES.contains(&name) {
                    // `use serde_json;` keeps the crate's own name; anything else rebinds it.
                    poisoned |= leaf.path.len() != 1;
                } else if listed(name) {
                    untrusted.insert(name.to_vec());
                }
            }
        }
        for &at in &macros.macro_use {
            // The item the attribute applies to: a module's macros are the stated limit, a
            // crate's are proved only for the known crates.
            let tail = &code[at..code.len().min(at + 512)];
            let words = words(tail);
            let mut item = words
                .iter()
                .map(|&(from, to)| &tail[from..to])
                .skip_while(|word| !matches!(*word, b"extern" | b"mod"));
            match (item.next(), item.next(), item.next()) {
                (Some(b"mod"), _, _) => {}
                (Some(b"extern"), Some(b"crate"), Some(name)) if KNOWN_CRATES.contains(&name) => {}
                _ => poisoned = true,
            }
        }
        let format_untrusted = FORMAT_MACROS
            .iter()
            .any(|name| untrusted.contains(*name) && macro_call(&code, name).is_some());
        if poisoned {
            return Self::poisoned(module_macros);
        }
        let mut identity = Self {
            untrusted,
            format_untrusted,
            poisoned,
            inert: BTreeSet::new(),
            module_macros,
        };
        let inert = macros.inert(&identity);
        // C3: `${concat}` and `concat_idents!` build identifiers, so bindings too.
        let concat = macro_call(&code, b"concat_idents").is_some() || concat_expr(&code);
        if concat || macros.binding_open(&identity, &inert) {
            return Self::poisoned(identity.module_macros);
        }
        identity.inert = inert;
        identity
    }

    /// This scope read inside an includer that does not prove every name: nothing is proved.
    fn inherited(&self) -> Self {
        Self::poisoned(self.module_macros.clone())
    }

    /// About how many bytes this holds in memory.
    fn bytes(&self) -> usize {
        let names = |names: &BTreeSet<Vec<u8>>| -> usize {
            names.iter().map(|name| name.capacity() + 40).sum()
        };
        std::mem::size_of::<Self>()
            + names(&self.untrusted)
            + names(&self.module_macros)
            + self.inert.len() * 16
    }

    /// A scope where no listed macro, `include!` or local macro is proved, and every lone
    /// format string is code. `module_macros` still holds (C4).
    fn poisoned(module_macros: BTreeSet<Vec<u8>>) -> Self {
        let mut untrusted: BTreeSet<Vec<u8>> = LITERAL_MACROS
            .iter()
            .map(|(name, _)| name.to_vec())
            .collect();
        untrusted.insert(b"include".to_vec());
        Self {
            untrusted,
            format_untrusted: true,
            poisoned: true,
            inert: BTreeSet::new(),
            module_macros,
        }
    }

    /// Whether the document proves every listed name it could use: an included file is read
    /// with its own identity only from such an includer.
    fn clean(&self) -> bool {
        !self.poisoned && !self.format_untrusted && self.untrusted.is_empty()
    }
}

/// One path a `use` item brings into scope: its segments (`self` dropped, `*` kept) and the
/// name it is renamed to.
#[derive(Debug, PartialEq, Eq)]
struct UseLeaf {
    path: Vec<Vec<u8>>,
    alias: Option<Vec<u8>>,
}

impl UseLeaf {
    /// The name the leaf introduces, or `None` for a glob.
    fn name(&self) -> Option<&[u8]> {
        match &self.alias {
            Some(alias) => Some(alias),
            None => self
                .path
                .last()
                .map(Vec::as_slice)
                .filter(|name| *name != b"*"),
        }
    }
}

/// The crates a listed name may come from.
fn home(name: &[u8]) -> &'static [&'static [u8]] {
    if name == b"include" {
        return &[b"std", b"core"];
    }
    LITERAL_MACROS
        .iter()
        .find(|(listed, _)| *listed == name)
        .map_or(&[], |(_, home)| home)
}

/// The leaves of the `use` tree `item` (the text between `use` and `;`, comments blank), or
/// `None` for any token or shape this reader does not know: nested braces, `self`, `as`, globs
/// and a leading `::` are read; anything else makes the whole item unread.
fn use_leaves(item: &[u8]) -> Option<Vec<UseLeaf>> {
    let mut tokens: Vec<&[u8]> = Vec::new();
    let mut at = 0;
    while at < item.len() {
        let byte = item[at];
        if byte.is_ascii_whitespace() {
            at += 1;
        } else if item[at..].starts_with(b"::") {
            tokens.push(b"::");
            at += 2;
        } else if matches!(byte, b'{' | b'}' | b',' | b'*') {
            tokens.push(&item[at..=at]);
            at += 1;
        } else if identifier_byte(byte) {
            let from = if item[at..].starts_with(b"r#") {
                at + 2
            } else {
                at
            };
            let to = item[from..]
                .iter()
                .position(|&byte| !identifier_byte(byte))
                .map_or(item.len(), |n| from + n);
            if to == from {
                return None;
            }
            tokens.push(&item[from..to]);
            at = to;
        } else {
            return None;
        }
    }
    let mut leaves = Vec::new();
    let mut at = usize::from(tokens.first() == Some(&b"::".as_slice()));
    use_tree(&tokens, &mut at, &[], &mut leaves)?;
    (at == tokens.len()).then_some(leaves)
}

/// Read one use tree from `tokens` at `at` under `prefix`, adding its leaves.
fn use_tree(
    tokens: &[&[u8]],
    at: &mut usize,
    prefix: &[Vec<u8>],
    leaves: &mut Vec<UseLeaf>,
) -> Option<()> {
    let mut path = prefix.to_vec();
    loop {
        match *tokens.get(*at)? {
            b"{" => {
                *at += 1;
                loop {
                    if tokens.get(*at) == Some(&b"}".as_slice()) {
                        break;
                    }
                    use_tree(tokens, at, &path, leaves)?;
                    match *tokens.get(*at)? {
                        b"," => *at += 1,
                        b"}" => break,
                        _ => return None,
                    }
                }
                *at += 1;
                return Some(());
            }
            b"*" => {
                *at += 1;
                path.push(b"*".to_vec());
                leaves.push(UseLeaf { path, alias: None });
                return Some(());
            }
            b"::" | b"," | b"}" | b"as" => return None,
            segment => {
                *at += 1;
                if segment != b"self" || path.is_empty() {
                    path.push(segment.to_vec());
                }
                match tokens.get(*at).copied() {
                    Some(b"::") => *at += 1,
                    Some(b"as") => {
                        let alias = tokens.get(*at + 1)?.to_vec();
                        if matches!(alias.as_slice(), b"::" | b"{" | b"}" | b"," | b"*") {
                            return None;
                        }
                        *at += 2;
                        leaves.push(UseLeaf {
                            path,
                            alias: Some(alias),
                        });
                        return Some(());
                    }
                    _ => {
                        leaves.push(UseLeaf { path, alias: None });
                        return Some(());
                    }
                }
            }
        }
    }
}

/// The names `macro_rules!` defines in `text`, read from its bytes (a mention in a literal or
/// comment only adds a name, which is conservative).
fn macro_definitions(text: &[u8]) -> Vec<Vec<u8>> {
    let skip = |mut at: usize| {
        while text.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    };
    occurrences(text, b"macro_rules")
        .filter(|&at| at == 0 || !identifier_byte(text[at - 1]))
        .filter_map(|at| {
            let bang = skip(at + b"macro_rules".len());
            (text.get(bang) == Some(&b'!')).then_some(())?;
            let mut from = skip(bang + 1);
            if text[from..].starts_with(b"r#") {
                from += 2;
            }
            let to = text[from..]
                .iter()
                .position(|&byte| !identifier_byte(byte))
                .map_or(text.len(), |n| from + n);
            (from < to).then(|| text[from..to].to_vec())
        })
        .collect()
}

/// The offset of the first whole identifier `name` in `code` followed by `!`, with only
/// whitespace between (comments are already blank).
fn macro_call(code: &[u8], name: &[u8]) -> Option<usize> {
    macro_calls(code, name).next()
}

/// Every offset of a whole identifier `name` in `code` followed by `!`, as [`macro_call`].
fn macro_calls<'c>(code: &'c [u8], name: &'c [u8]) -> impl Iterator<Item = usize> + 'c {
    occurrences(code, name).filter(move |&at| {
        (at == 0 || !identifier_byte(code[at - 1]))
            && code[at + name.len()..]
                .iter()
                .find(|byte| !byte.is_ascii_whitespace())
                == Some(&b'!')
    })
}

/// The range of the text of the one plain string literal that is the whole argument of the
/// `include!` at `at` in `code` (comments blank): `include!("path")`, with any delimiter, an
/// optional trailing comma, and a raw literal allowed. `None` for any other argument, or a
/// literal with an escape.
fn include_literal(code: &[u8], at: usize) -> Option<(usize, usize)> {
    let skip = |mut at: usize| {
        while code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    };
    let bang = skip(at + b"include".len());
    (code.get(bang) == Some(&b'!')).then_some(())?;
    let open = skip(bang + 1);
    let close = match code.get(open)? {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => return None,
    };
    let mut from = skip(open + 1);
    let raw = code.get(from) == Some(&b'r');
    let mut hashes = 0;
    if raw {
        hashes = code[from + 1..]
            .iter()
            .take_while(|&&byte| byte == b'#')
            .count();
        from += 1 + hashes;
    }
    (code.get(from) == Some(&b'"')).then_some(())?;
    let text = from + 1;
    let mut closing = vec![b'"'];
    closing.resize(hashes + 1, b'#');
    let end = text + occurrences(&code[text..], &closing).next()?;
    if !raw && code[text..end].contains(&b'\\') {
        return None;
    }
    let mut after = skip(end + closing.len());
    if code.get(after) == Some(&b',') {
        after = skip(after + 1);
    }
    (code.get(after) == Some(&close)).then_some((text, end))
}

/// #1795 (owner ruling 10): whether the `include!` at `at` in `code` (comments blank) is exactly
/// `include!(concat!(env!("OUT_DIR"), "/a/b.rs"))`: an unqualified `concat!` and `env!` with
/// parentheses, `"OUT_DIR"`, and a suffix literal with no escape that starts with `/` and whose
/// segments are all plain names (no `.`, `..` or empty one). Optional trailing commas are
/// allowed, and the `include!` may use any delimiter. Anything else is not the shape.
fn out_dir_include(code: &[u8], at: usize) -> bool {
    let mut at = at;
    let skip = |at: &mut usize| {
        while code.get(*at).is_some_and(u8::is_ascii_whitespace) {
            *at += 1;
        }
    };
    let token = |at: &mut usize, want: &[u8]| {
        skip(at);
        let found = code[*at..].starts_with(want)
            && (!want[0].is_ascii_alphanumeric()
                || code
                    .get(*at + want.len())
                    .is_none_or(|&byte| !identifier_byte(byte)));
        if found {
            *at += want.len();
        }
        found
    };
    let literal = |at: &mut usize| -> Option<&[u8]> {
        skip(at);
        (code.get(*at) == Some(&b'"')).then_some(())?;
        let from = *at + 1;
        let to = from + code[from..].iter().position(|&byte| byte == b'"')?;
        let text = &code[from..to];
        (!text.contains(&b'\\')).then_some(())?;
        *at = to + 1;
        Some(text)
    };
    if !token(&mut at, b"include") || !token(&mut at, b"!") {
        return false;
    }
    skip(&mut at);
    let close = match code.get(at) {
        Some(b'(') => b")",
        Some(b'[') => b"]",
        Some(b'{') => b"}",
        _ => return false,
    };
    at += 1;
    if !(token(&mut at, b"concat")
        && token(&mut at, b"!")
        && token(&mut at, b"(")
        && token(&mut at, b"env")
        && token(&mut at, b"!")
        && token(&mut at, b"(")
        && literal(&mut at) == Some(b"OUT_DIR".as_slice()))
    {
        return false;
    }
    token(&mut at, b",");
    if !token(&mut at, b")") || !token(&mut at, b",") {
        return false;
    }
    let Some(suffix) = literal(&mut at) else {
        return false;
    };
    let plain = suffix.first() == Some(&b'/')
        && suffix[1..]
            .split(|&byte| byte == b'/')
            .all(|segment| !segment.is_empty() && segment != b"." && segment != b"..");
    token(&mut at, b",");
    if !plain || !token(&mut at, b")") {
        return false;
    }
    token(&mut at, b",");
    token(&mut at, close)
}

/// The checkout path `include!(literal)` in the document at `path` names, joined to the
/// document's directory, and whether it starts with `..` segments; or `None` when it is
/// absolute, not UTF-8, climbs above the checkout root, or has a `..` after a name. rustc
/// resolves `..` through the file system, where a symbolic link may lead elsewhere than the
/// lexical path. A captured document's directory is a real directory, though (capture never
/// walks a symbolic link), so `..` segments before any name step to its real parents (#1802);
/// the rest must only descend.
fn include_path(path: &str, literal: &[u8]) -> Option<(String, bool)> {
    let literal = std::str::from_utf8(literal).ok()?;
    if literal.is_empty() || literal.starts_with('/') || literal.contains(['\\', '\0', ':']) {
        return None;
    }
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    let (mut parent, mut named) = (false, false);
    for part in literal.split('/') {
        match part {
            "" | "." => {}
            ".." if !named => {
                parts.pop()?;
                parent = true;
            }
            ".." => return None,
            part => {
                named = true;
                parts.push(part);
            }
        }
    }
    (!parts.is_empty()).then(|| (parts.join("/"), parent))
}

/// The first `${…}` metavariable expression in `code`: `$`, then `{` after any whitespace.
fn metavariable_expr(code: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(offset) = code[at..].iter().position(|&byte| byte == b'$') {
        let dollar = at + offset;
        let next = code[dollar + 1..]
            .iter()
            .position(|byte| !byte.is_ascii_whitespace());
        if next.is_some_and(|next| code[dollar + 1 + next] == b'{') {
            return Some(dollar);
        }
        at = dollar + 1;
    }
    None
}

/// #1795 (owner ruling 10): whether the include at `at` in `code` is the one unverified
/// build-output shape: direct, with `concat!` and `env!` the proved built-ins too.
fn unverified_output(identity: &Identity, code: &[u8], at: usize, nested: bool) -> bool {
    !nested
        && !identity.poisoned
        && !identity.untrusted.contains(b"concat".as_slice())
        && !identity.untrusted.contains(b"env".as_slice())
        && out_dir_include(code, at)
}

/// Whether `code` holds a `${concat` metavariable expression.
fn concat_expr(code: &[u8]) -> bool {
    let before = |at: usize| {
        code[..at]
            .iter()
            .rposition(|byte| !byte.is_ascii_whitespace())
    };
    occurrences(code, b"concat").any(|at| {
        code.get(at + 6).is_none_or(|&byte| !identifier_byte(byte))
            && before(at).is_some_and(|brace| {
                code[brace] == b'{' && before(brace).is_some_and(|dollar| code[dollar] == b'$')
            })
    })
}

fn word_byte(byte: u8) -> bool {
    identifier_byte(byte) || byte >= 0x80
}

/// The length of the Rust whitespace character (Pattern_White_Space) at `at`, or 0: ASCII
/// tab, line feed, vertical tab, form feed, carriage return and space, U+0085, U+200E LEFT-TO-RIGHT
/// MARK, U+200F RIGHT-TO-LEFT MARK, U+2028 and U+2029 (#1788). Rustc separates tokens at each.
fn rust_space(text: &[u8], at: usize) -> usize {
    match text.get(at..) {
        Some([b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ', ..]) => 1,
        Some([0xc2, 0x85, ..]) => 2,
        Some([0xe2, 0x80, 0x8e | 0x8f | 0xa8 | 0xa9, ..]) => 3,
        _ => 0,
    }
}

/// The end of the word starting at `from`: its word bytes up to Rust whitespace.
fn word_end(text: &[u8], from: usize) -> usize {
    let mut at = from;
    while at < text.len() && word_byte(text[at]) && rust_space(text, at) == 0 {
        at += 1;
    }
    at
}

/// Whether an identifier or a number starts at `at`, also outside ASCII.
fn identifier_starts(text: &[u8], at: usize) -> bool {
    let Some(rest) = text.get(at..).filter(|rest| !rest.is_empty()) else {
        return false;
    };
    let first = rest[..rest.len().min(4)].utf8_chunks().next();
    let first = first.and_then(|chunk| chunk.valid().chars().next());
    identifier_byte(rest[0]) || first.is_some_and(unicode_ident::is_xid_start)
}

/// Write every non-ASCII or vertical-tab Rust whitespace character in `mask`, a run of token
/// separators, as ASCII spaces, so the byte-level readers of a mask see it as whitespace.
/// Offsets are kept.
fn blank_rust_spaces(mask: &mut [u8]) {
    let mut at = 0;
    while at < mask.len() {
        let space = rust_space(mask, at);
        if space > 0 {
            mask[at..at + space].fill(b' ');
            at += space;
        } else {
            at += 1;
        }
    }
}

/// The end of the nested block comment opening at `at`, past its `*/`.
fn block_comment_end(text: &[u8], at: usize) -> Option<usize> {
    let mut depth = 0_usize;
    let mut i = at;
    while i + 1 < text.len() {
        match (text[i], text[i + 1]) {
            (b'/', b'*') => {
                depth += 1;
                i += 2;
            }
            (b'*', b'/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// The end, past its closing quote, of the escaped string literal whose text starts at `open`.
fn string_end(text: &[u8], open: usize) -> Option<usize> {
    let mut i = open;
    while i < text.len() {
        match text[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// What a `'` starts.
enum Quote {
    /// A character or byte literal, ending at this offset past its closing quote.
    Char(usize),
    /// A lifetime or label: `'` and an identifier with no closing quote.
    Lifetime,
}

/// What the `'` at `at` starts, or `None` when it is neither a well-formed character literal
/// nor a lifetime.
fn char_end(text: &[u8], at: usize) -> Option<Quote> {
    let closed = |end: usize| (text.get(end) == Some(&b'\'')).then_some(Quote::Char(end + 1));
    let first = *text.get(at + 1)?;
    if first == b'\\' {
        return match *text.get(at + 2)? {
            b'n' | b'r' | b't' | b'\\' | b'0' | b'\'' | b'"' => closed(at + 3),
            b'x' => text
                .get(at + 3..at + 5)
                .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
                .and_then(|_| closed(at + 5)),
            b'u' if text.get(at + 3) == Some(&b'{') => {
                let digits = text[at + 4..]
                    .iter()
                    .take_while(|&&byte| byte.is_ascii_hexdigit() || byte == b'_')
                    .count();
                (text.get(at + 4 + digits) == Some(&b'}'))
                    .then(|| closed(at + 5 + digits))
                    .flatten()
            }
            _ => None,
        };
    }
    let width = match first {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    if let Some(quote) = closed(at + 1 + width) {
        return Some(quote);
    }
    // #1802: a lifetime or label starts with an identifier character, Unicode ones included
    // (`'α`), as rustc reads it (XID_Start or `_`).
    let start = text
        .get(at + 1..at + 1 + width)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| text.chars().next())?;
    (start == '_' || unicode_ident::is_xid_start(start)).then_some(Quote::Lifetime)
}

/// Restore into a string literal's blanked text the inside of each `{…}` placeholder of its
/// value (`{{` is an escaped brace). A non-raw literal is judged by its decoded value, as
/// Decision 0019 item 4 judges a format string, so `"\x7bNAME}"` keeps `NAME`. Each
/// placeholder's value is written from where its `{` is in the text; a value is never longer
/// than the text it decodes from, so a placeholder stays within its own text. Its range is
/// returned, so a match inside it is reported at its `{`, on that line, whatever line
/// continuations come before or inside it. A literal whose escapes do not decode is restored
/// whole.
fn keep_placeholders(body: &[u8], references: &mut [u8], raw: bool) -> Vec<(usize, usize)> {
    let mut placeholders = Vec::new();
    let (value, sources) = if raw {
        (body.to_vec(), (0..body.len()).collect())
    } else if let Some(decoded) = unescape(body) {
        decoded
    } else {
        references.copy_from_slice(body);
        return placeholders;
    };
    let mut i = 0;
    while i < value.len() {
        if value[i] != b'{' {
            i += 1;
        } else if value.get(i + 1) == Some(&b'{') {
            i += 2;
        } else {
            let to = value[i..]
                .iter()
                .position(|&byte| byte == b'}')
                .map_or(value.len(), |n| i + n);
            let at = sources[i];
            let end = references.len().min(at + (to - i));
            references[at..end].copy_from_slice(&value[i..i + (end - at)]);
            placeholders.push((at, end));
            i = to;
        }
    }
    placeholders
}

/// The decoded value of a non-raw string literal's text, with the offset in the text that
/// each of its bytes decodes from (a multi-byte character's bytes from its escape's
/// successive bytes), or `None` for an escape Rust does not accept. Every escape is at least
/// as long as what it decodes to.
fn unescape(body: &[u8]) -> Option<(Vec<u8>, Vec<usize>)> {
    let hex = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .ok()
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
    };
    let mut value = Vec::with_capacity(body.len());
    let mut sources = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] != b'\\' {
            value.push(body[i]);
            sources.push(i);
            i += 1;
            continue;
        }
        let start = i;
        let escape = *body.get(i + 1)?;
        i += 2;
        let decoded: Vec<u8> = match escape {
            b'n' => vec![b'\n'],
            b'r' => vec![b'\r'],
            b't' => vec![b'\t'],
            b'0' => vec![0],
            b'\\' | b'\'' | b'"' => vec![escape],
            b'x' => {
                let byte = u8::try_from(hex(body.get(i..i + 2)?)?).ok()?;
                i += 2;
                vec![byte]
            }
            b'u' => {
                if body.get(i) != Some(&b'{') {
                    return None;
                }
                let close = i + body[i..].iter().position(|&byte| byte == b'}')?;
                let digits: Vec<u8> = body[i + 1..close]
                    .iter()
                    .copied()
                    .filter(|&byte| byte != b'_')
                    .collect();
                let decoded = char::from_u32(hex(&digits)?)?;
                i = close + 1;
                decoded.encode_utf8(&mut [0; 4]).as_bytes().to_vec()
            }
            // A line continuation skips the newline and the whitespace after it.
            b'\n' | b'\r' => {
                while body.get(i).is_some_and(u8::is_ascii_whitespace) {
                    i += 1;
                }
                Vec::new()
            }
            _ => return None,
        };
        sources.extend((start..).take(decoded.len()));
        value.extend(decoded);
    }
    Some((value, sources))
}

/// One partial or failed document's unmeasured source, read once and probed for any number
/// of answers (a caller graph probes every expanded node's name).
pub(crate) struct DocumentRegions {
    vid: i64,
    /// Admitted without its text (#576): the stored placeholder stands for source that could
    /// hold anything, so every probe matches at its start.
    unread: bool,
    path: String,
    language: String,
    rust_opaque: bool,
    regions: Vec<Region>,
    /// #1802: the document renames the built-in `include` (or is an unread Rust document of the
    /// revision), so every probe matches here, whether or not its regions do.
    any_at: Option<usize>,
    /// #2154: the document's first `mod name;` whose file may not be indexed. Every probe
    /// matches here too.
    module_at: Option<usize>,
    /// #1795: a Rust document unmeasured whole, read as one recorded region: the same token
    /// scan, identity and include shape check, so it holds what a recorded region holds, by
    /// the same causes and with the same `OUT_DIR` disclosure. Its regions still match by name
    /// over the raw text.
    whole: Option<Region>,
    /// Whether the answer searches this document: false for a revision-wide blocker it does
    /// not (#1795).
    searched: bool,
    /// #2154: where a measured call without a name key spells the answer's name, as in
    /// `(target)()`. No list has that call, so the document could hold another site.
    called_at: Option<usize>,
}

/// #1795: one gap document's cause, its first place, the kind of region that holds it, and
/// its first unverified `OUT_DIR` include, kept apart from the cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Class {
    cause: Cause,
    at: usize,
    region: &'static str,
    unverified: Option<usize>,
    /// The first place of an [`Cause::Include`] that is no `mod name;` (#2154).
    include: Option<usize>,
    /// What the document holds besides its cause (#2154): the name in code, or in a string a
    /// macro keeps, or that the search for either stopped before its end.
    mentions: bool,
    literal: bool,
    limited: bool,
}

/// The kind of a gap region, from its leading tokens (#1795).
fn region_kind(bytes: &[u8]) -> &'static str {
    let from = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let text = &bytes[from..];
    if text.starts_with(b"#") {
        return "attribute";
    }
    if text.starts_with(b"macro_rules") {
        return "macroRules";
    }
    let mut tokens = Lexer::new(text).filter(|(_, _, lexeme)| *lexeme != Lexeme::Comment);
    match (tokens.next(), tokens.next()) {
        (Some((_, _, Lexeme::Str(..))), None) => "format",
        _ => "macro",
    }
}

/// Every whole-identifier occurrence of `name` in `text`, as [`first_match`] matches one.
fn exact_places<'t>(text: &'t [u8], name: &'t str) -> impl Iterator<Item = usize> + 't {
    let needle = name.as_bytes();
    (!needle.is_empty())
        .then(|| occurrences(text, needle))
        .into_iter()
        .flatten()
        .filter(move |&at| {
            (at == 0 || !identifier_byte(text[at - 1]))
                && text
                    .get(at + needle.len())
                    .is_none_or(|&byte| !identifier_byte(byte))
        })
}

/// The token at `at` in `text` when it is exactly `name`, with a raw identifier's `r#`.
fn written_name(text: &[u8], at: usize, name: &str) -> Option<std::ops::Range<usize>> {
    let boundary = |byte: Option<&u8>| byte.is_none_or(|&byte| !identifier_byte(byte));
    let end = at + name.len();
    if name.is_empty() || text.get(at..end) != Some(name.as_bytes()) || !boundary(text.get(end)) {
        return None;
    }
    let raw = at.checked_sub(2).filter(|&raw| {
        text[raw..at] == *b"r#" && boundary(raw.checked_sub(1).map(|before| &text[before]))
    });
    let start = raw.unwrap_or(at);
    boundary(start.checked_sub(1).map(|before| &text[before])).then_some(start..end)
}

/// The first offset in a kept literal's tokens `body` where it spells `name`: as written or,
/// for a literal that is not raw, as its `text` decodes (at its start). Rust decodes no escape
/// in a raw literal.
fn literal_spelling(body: &[u8], text: Option<&[u8]>, language: &str, name: &str) -> Option<usize> {
    let written = first_match(body, language, false, Probe::Name(name));
    let decoded = text
        .filter(|text| text.contains(&b'\\'))
        .and_then(unescape)
        .is_some_and(|(decoded, _)| {
            first_match(&decoded, language, false, Probe::Name(name)).is_some()
        })
        .then_some(0);
    min(written, decoded)
}

/// Whether the word after `at` in `code` (comments blank) is `as`.
fn followed_by_as(code: &[u8], at: usize) -> bool {
    let from = at
        + code[at..]
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count();
    code[from..].starts_with(b"as")
        && code
            .get(from + 2)
            .is_none_or(|&byte| !identifier_byte(byte))
}

/// One merged region: its absolute start, its bytes and, in an opaque Rust document, its
/// [`rust_regions`] masks.
struct Region {
    start: usize,
    bytes: Vec<u8>,
    masks: Option<Masks>,
}

/// What an opaque Rust region could hold: [`rust_masks`] for calls and for references, each
/// built-in `include!` in it by offset, and the first literal, string literal and macro
/// invocation that may turn into code (see [`Scan`]).
struct Masks {
    calls: Vec<u8>,
    references: Vec<u8>,
    includes: Vec<(usize, Include)>,
    code_literal: Option<usize>,
    code_string: Option<usize>,
    kept: Vec<Kept>,
    named: Vec<(usize, String)>,
    signal: Option<usize>,
    stopped: bool,
    untrusted_macro: Option<usize>,
    placeholders: Vec<(usize, usize)>,
}

impl Masks {
    /// #1813: the first offset where a helper attribute's string spells `name`.
    fn named(&self, name: &str) -> Option<usize> {
        self.named
            .iter()
            .find(|(_, spelled)| spelled == name)
            .map(|(at, _)| *at)
    }
}

/// One built-in `include!` in an opaque Rust region: what its included text could hold.
#[derive(Clone)]
enum Include {
    /// Unknown: the argument is not one plain literal, or its path does not name a captured
    /// document. It could hold any site.
    Gap,
    /// [`Self::Gap`] because a bound of [`IncludeScope`] stopped the search (#2154).
    Limit,
    /// #1795 (owner ruling 10): a direct, proved-built-in
    /// `include!(concat!(env!("OUT_DIR"), "/a/b.rs"))` whose suffix only descends. Its bytes are
    /// unverified build output: it could hold any site, as a gap could, and `textual` names it
    /// as an unverified include beyond its claim.
    OutDir,
    /// A checkout path, with its literal's range in the region, not yet looked up (outside a
    /// store read, or for a probe that does not follow includes, it stays a gap). `parent`: the
    /// literal starts with `..` segments, so it is followed only from the probed document
    /// itself, to a document the answer searches (#1802).
    Path {
        path: String,
        literal: (usize, usize),
        parent: bool,
    },
    /// The captured text at that path in the same revision, scanned whole, measured parts
    /// included, with these same rules: the included occurrence's owner, role and count may
    /// differ from the document's own, so only what the text could spell counts.
    Text(Arc<Spelled>, bool),
}

/// What a text could spell, with its own `include!`s merged in, for a name or reference probe:
/// every identifier of its calls and references masks, whether those hold a non-ASCII byte or
/// the Kelvin sign (the other Rust spellings), and whether anything in it could hold any name:
/// an include-capable signal, an `include!` that is a gap, or an unread or overlong text
/// (`unknown`); or a string literal kept as code (`literal`). Built once per target, so a probe
/// never walks an include tree.
#[derive(Default)]
struct Spelled {
    unknown: bool,
    /// The search stopped before its end, here or somewhere below (#2154).
    limited: bool,
    literal: bool,
    calls: Words,
    references: Words,
    /// The identifiers its helper attributes' strings spell (#1813).
    named: BTreeSet<String>,
}

#[derive(Default)]
struct Words {
    words: BTreeSet<Vec<u8>>,
    non_ascii: bool,
    kelvin: bool,
}

impl Words {
    fn add(&mut self, mask: &[u8]) {
        self.non_ascii |= mask.iter().any(|&byte| byte >= 0x80);
        self.kelvin |= occurrences(mask, KELVIN).next().is_some();
        let mut at = 0;
        while at < mask.len() {
            if identifier_byte(mask[at]) {
                let end = mask[at..]
                    .iter()
                    .position(|&byte| !identifier_byte(byte))
                    .map_or(mask.len(), |n| at + n);
                self.words.insert(mask[at..end].to_vec());
                at = end;
            } else {
                at += 1;
            }
        }
    }

    fn merge(&mut self, other: &Words) {
        self.words.extend(other.words.iter().cloned());
        self.non_ascii |= other.non_ascii;
        self.kelvin |= other.kelvin;
    }

    /// Whether a Rust text with these words could spell `name`, as [`first_match`] matches it.
    fn could_spell(&self, name: &str) -> bool {
        self.words.contains(name.as_bytes())
            || (!name.is_ascii() && self.non_ascii)
            || (name.contains('K') && self.kelvin)
    }
}

impl Spelled {
    /// What `document`, an included target read whole, could spell. Each distinct child
    /// summary is merged once, its words charged to `scope`'s [`INCLUDE_WORDS`] bound under
    /// the deadline; past the bound the text could spell anything.
    fn of(document: &DocumentRegions, scope: &IncludeScope<'_>) -> Result<Self> {
        let mut spelled = Spelled {
            unknown: document.unread || document.any_at.is_some(),
            ..Default::default()
        };
        let mut merged = BTreeSet::new();
        for region in &document.regions {
            let Some(masks) = &region.masks else {
                (spelled.unknown, spelled.limited) = (true, true);
                continue;
            };
            spelled.calls.add(&masks.calls);
            spelled.references.add(&masks.references);
            spelled
                .named
                .extend(masks.named.iter().map(|(_, name)| name.clone()));
            spelled.literal |= masks.code_string.is_some();
            spelled.unknown |= masks.signal.is_some();
            spelled.limited |= masks.stopped;
            for (_, include) in &masks.includes {
                match include {
                    // An unverified output in included text is an include like any other.
                    Include::Limit => (spelled.unknown, spelled.limited) = (true, true),
                    Include::Gap | Include::OutDir | Include::Path { .. } => spelled.unknown = true,
                    Include::Text(inner, _) => {
                        if !merged.insert(Arc::as_ptr(inner) as usize) {
                            continue;
                        }
                        (scope.check)()?;
                        spelled.unknown |= inner.unknown;
                        spelled.limited |= inner.limited;
                        spelled.literal |= inner.literal;
                        let mut walk = scope.walk.borrow_mut();
                        walk.words = walk.words.saturating_add(
                            inner.calls.words.len()
                                + inner.references.words.len()
                                + inner.named.len(),
                        );
                        if walk.words > INCLUDE_WORDS {
                            (spelled.unknown, spelled.limited) = (true, true);
                            continue;
                        }
                        spelled.calls.merge(&inner.calls);
                        spelled.references.merge(&inner.references);
                        spelled.named.extend(inner.named.iter().cloned());
                    }
                }
            }
        }
        Ok(spelled)
    }
}

impl Include {
    /// Whether the included text could hold a site of a name or reference probe.
    fn could_hold(&self, probe: Probe<'_>) -> bool {
        match self {
            Include::Gap | Include::Limit | Include::OutDir | Include::Path { .. } => true,
            Include::Text(text, _) => {
                text.unknown
                    || text.literal
                    || match probe {
                        Probe::Name(name) => {
                            text.calls.could_spell(name) || text.named.contains(name)
                        }
                        Probe::Reference(name) => {
                            text.references.could_spell(name) || text.named.contains(name)
                        }
                        Probe::Contains(_) | Probe::CallWithin(..) | Probe::Within(..) => true,
                    }
            }
        }
    }
}

/// How the `include!`s of the documents one answer reads are followed: in the selected
/// revision, at most [`INCLUDE_DEPTH`] deep, each target read once per remaining depth, within
/// a total of [`INCLUDE_DOCUMENTS`] reads and [`INCLUDE_BYTES`] bytes and the answer's
/// deadline (`check`). A target past any bound is a gap.
pub(crate) struct IncludeScope<'a> {
    revision: &'a str,
    check: &'a dyn Fn() -> Result<()>,
    /// The documents the answer searches: the only targets a leading-`..` path may name
    /// (#1802). `None` follows no such path.
    searched: Option<&'a dyn Fn(&crate::native_records::DocumentKey) -> bool>,
    depth: std::cell::Cell<usize>,
    /// The document being read is included from one that does not prove every name it could
    /// use: an included file is expanded in its includer's scope, so nothing in it is proved.
    inherited: std::cell::Cell<bool>,
    walk: std::cell::RefCell<IncludeWalk>,
}

#[derive(Default)]
struct IncludeWalk {
    /// Each target (source set, path, remaining depth) looked up, and what it could hold; a
    /// gap while it is being read, so a cycle is a gap.
    seen: BTreeMap<(String, String, usize, bool), Include>,
    documents: usize,
    /// Words merged into summaries.
    words: usize,
    bytes: usize,
}

impl<'a> IncludeScope<'a> {
    fn new(
        revision: &'a str,
        check: &'a dyn Fn() -> Result<()>,
        searched: Option<&'a dyn Fn(&crate::native_records::DocumentKey) -> bool>,
    ) -> Self {
        Self {
            revision,
            check,
            searched,
            depth: std::cell::Cell::new(INCLUDE_DEPTH),
            inherited: std::cell::Cell::new(false),
            walk: Default::default(),
        }
    }
}

/// How many nested `include!`s a probe follows before it counts one as a gap.
const INCLUDE_DEPTH: usize = 4;
/// How many `include!` targets one answer looks up, found or not.
const INCLUDE_DOCUMENTS: usize = 64;
/// How many bytes of `include!` targets one answer reads.
const INCLUDE_BYTES: usize = 8 << 20;
/// How many words one answer merges into `include!` target summaries.
const INCLUDE_WORDS: usize = 1 << 14;

impl DocumentRegions {
    /// The document's bytes of the token at `at`, when [`written_name`] reads `name` there.
    fn written(&self, at: usize, name: &str) -> Option<std::ops::Range<usize>> {
        let region = self
            .regions
            .iter()
            .find(|region| region.start <= at && at < region.start + region.bytes.len())?;
        let found = written_name(&region.bytes, at - region.start, name)?;
        Some(region.start + found.start..region.start + found.end)
    }

    /// #1795: why this document could hold a call spelled `name`, as [`Self::first`] finds it
    /// could: `Some` exactly when `first(Probe::Name(name))` is.
    fn classify(&self, name: &str) -> Option<Class> {
        self.classify_counted(name, &mut 0)
    }

    /// [`Self::classify`], adding to `steps` one per kept literal and per exact place it
    /// visits: linear in the region, whatever the literals repeat.
    fn classify_counted(&self, name: &str, steps: &mut usize) -> Option<Class> {
        if self.unread {
            return Some(Class {
                cause: Cause::Unread,
                at: 0,
                region: "document",
                unverified: None,
                include: None,
                mentions: false,
                literal: false,
                limited: false,
            });
        }
        let (mut include_at, mut limited) = (None, false);
        let (mut mentions, mut literal) = (false, false);
        let mut best: Option<(Cause, usize, &'static str)> = None;
        let mut unverified = None;
        if let Some(at) = self.module_at {
            best = Some((Cause::Include, at, "document"));
        }
        let mut note = |cause: Cause, at: usize, region: &'static str| {
            match cause {
                Cause::Name | Cause::Alias => mentions = true,
                Cause::Literal => literal = true,
                Cause::Include => include_at = min(include_at, Some(at)),
                _ => {}
            }
            if best.is_none_or(|(c, a, _)| (cause, at) < (c, a)) {
                best = Some((cause, at, region));
            }
        };
        if let Some(at) = self.any_at {
            note(Cause::Include, at, "document");
        }
        if let Some(at) = self.called_at {
            note(Cause::Name, at, "document");
        }
        for region in self.regions.iter().chain(&self.whole) {
            let start = region.start;
            let Some(masks) = &region.masks else {
                if let Some(at) =
                    first_match(&region.bytes, &self.language, false, Probe::Name(name))
                {
                    note(Cause::Name, start + at, "document");
                }
                continue;
            };
            limited |= masks.stopped;
            let kind = if self.whole.is_some() {
                "document"
            } else {
                region_kind(&region.bytes)
            };
            // One pass over the kept literals, and one over the code without them: each
            // spelling in code is `name` (or `alias`) whatever a literal spells before it.
            let mut code = masks.calls.clone();
            for &(from, to, text) in &masks.kept {
                *steps += 1;
                let body = &masks.calls[from..to];
                let text = text.map(|(open, close)| &masks.calls[open..close]);
                if let Some(at) = literal_spelling(body, text, &self.language, name) {
                    note(Cause::Literal, start + from + at, kind);
                }
                code[from..to].fill(b' ');
            }
            *steps += masks.named.len();
            if let Some(at) = masks.named(name) {
                note(Cause::Literal, start + at, kind);
            }
            for at in exact_places(&code, name) {
                *steps += 1;
                let cause = if followed_by_as(&code, at + name.len()) {
                    Cause::Alias
                } else {
                    Cause::Name
                };
                note(cause, start + at, kind);
            }
            if let Some(at) = other_spelling(&code, &self.language, name, false) {
                note(Cause::Name, start + at, kind);
            }
            for (at, include) in &masks.includes {
                let at = start + at;
                match include {
                    Include::OutDir => unverified = min(unverified, Some(at)),
                    Include::Gap | Include::Limit | Include::Path { .. } => {
                        limited |= matches!(include, Include::Limit);
                        note(Cause::Include, at, "include");
                    }
                    Include::Text(text, searched) => {
                        limited |= text.limited;
                        if text.unknown {
                            note(Cause::Include, at, "include");
                        } else if text.calls.could_spell(name) || text.named.contains(name) {
                            let cause = if *searched {
                                Cause::Included
                            } else {
                                Cause::Include
                            };
                            note(cause, at, "include");
                        } else if text.literal {
                            note(Cause::MacroText, at, "include");
                        }
                    }
                }
            }
            if let Some(at) = masks.signal {
                note(Cause::Include, start + at, kind);
            }
            if let Some(at) = masks.code_string {
                note(Cause::MacroText, start + at, kind);
            }
        }
        let (cause, at, region) = match (best, unverified) {
            (Some(best), _) if best.0 < Cause::UnverifiedInclude => best,
            (_, Some(at)) => (Cause::UnverifiedInclude, at, "include"),
            (Some(best), None) => best,
            (None, None) => return None,
        };
        Some(Class {
            cause,
            at,
            region,
            unverified,
            include: include_at,
            mentions,
            literal,
            limited,
        })
    }

    /// The first byte offset where `probe` could match, conservatively.
    fn first(&self, probe: Probe<'_>) -> Option<usize> {
        if self.unread {
            return Some(0);
        }
        let region_first = |region: &Region| {
            let start = region.start;
            let bytes = match (probe, &region.masks) {
                (Probe::Name(_) | Probe::CallWithin(..), Some(masks)) => &masks.calls,
                (Probe::Reference(_), Some(masks)) => &masks.references,
                _ => &region.bytes,
            };
            let (from, to) = match probe {
                Probe::CallWithin(a, b) | Probe::Within(a, b) => {
                    (a.max(start), b.min(start + bytes.len()))
                }
                Probe::Name(_) | Probe::Reference(_) | Probe::Contains(_) => {
                    (start, start + bytes.len())
                }
            };
            let found = (from < to)
                .then(|| &bytes[from - start..to - start])
                .and_then(|text| first_match(text, &self.language, self.rust_opaque, probe))
                .map(|offset| from + offset);
            let Some(masks) = &region.masks else {
                return found;
            };
            // A reference inside a format placeholder is reported at its `{`.
            let found = match probe {
                Probe::Reference(_) => found.map(|at| {
                    masks
                        .placeholders
                        .iter()
                        .find(|&&(from, to)| from <= at - start && at - start < to)
                        .map_or(at, |&(from, _)| start + from)
                }),
                _ => found,
            };
            let inside = |at: &usize| from <= *at && *at < to;
            let code = match probe {
                // An included text's sites are counted where that text is measured, under
                // its own document; a string literal a user macro keeps could be forwarded to
                // `include!` and name any file.
                Probe::Name(name) | Probe::Reference(name) => [
                    masks
                        .includes
                        .iter()
                        .filter(|(_, include)| include.could_hold(probe))
                        .map(|(at, _)| *at)
                        .min(),
                    masks.code_string,
                    masks.signal,
                    // A helper attribute's string holds only the names it spells (#1813).
                    masks.named(name),
                ]
                .into_iter()
                .flatten()
                .map(|at| start + at)
                .min(),
                // A call in included text is never attributed to the declaration that
                // includes it; a user macro may emit any call, or build one from a literal.
                Probe::CallWithin(..) => [
                    masks.includes.iter().map(|(at, _)| *at).min(),
                    masks.code_literal,
                    masks.untrusted_macro,
                ]
                .into_iter()
                .flatten()
                .map(|at| start + at)
                .filter(inside)
                .min(),
                Probe::Contains(_) | Probe::Within(..) => None,
            };
            min(found, code)
        };
        let found = min(
            self.regions.iter().find_map(region_first),
            self.whole.as_ref().and_then(region_first),
        );
        // A place that holds any name counts for a probe only inside the probe's range.
        let any = min(self.any_at, self.module_at).filter(|&at| match probe {
            Probe::CallWithin(from, to) | Probe::Within(from, to) => from <= at && at < to,
            Probe::Name(_) | Probe::Reference(_) => true,
            // Find reads no include (#1738), and its probe is unchanged.
            Probe::Contains(_) => false,
        });
        let called = self.called_at.filter(|_| matches!(probe, Probe::Name(_)));
        min(min(found, any), called)
    }
}

impl EvidenceResponse {
    /// [`unmeasured_regions`] over this response's snapshot.
    pub(crate) fn mcp_unmeasured_regions(
        &self,
        version_id: &str,
        coverage: &crate::native_records::Coverage,
    ) -> Result<Option<DocumentRegions>> {
        unmeasured_regions(&self.db, &self.facts, version_id, coverage)
    }
}

/// The unmeasured source of the selected document version `version_id`, whose selected
/// native tuple is `coverage` (already read and checked by the caller), or `None` when it
/// measured everything. Only the regions' own bytes are read. These probes look for calls
/// inside one declaration, where every `include!` is a gap, so none is followed.
pub(crate) fn unmeasured_regions(
    db: &Connection,
    facts: &facts::Facts,
    version_id: &str,
    coverage: &crate::native_records::Coverage,
) -> Result<Option<DocumentRegions>> {
    if !coverage.selected || coverage.state == "complete" {
        return Ok(None);
    }
    let (vid, length): (i64, i64) = db
        .prepare_cached("SELECT vid,byte_length FROM document_versions WHERE id=?1")?
        .query_row([version_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or_else(|| SelectedIntegrity("store_unavailable: unmeasured version absent".into()))?;
    let recorded = recorded_only(&coverage.state, coverage.diagnostic.as_deref());
    let gaps = if recorded {
        db
                .prepare_cached(
                    "SELECT start_byte,end_byte FROM native_version_capability_gaps WHERE vid=?1 AND kind='callee' ORDER BY start_byte,end_byte",
                )?
                .query_map([vid], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let key = crate::native_records::DocumentKey {
        source_set_id: coverage.source_set_id.clone(),
        language: coverage.language.clone(),
        path: coverage.document_path.clone(),
    };
    let mut blob = None;
    let mut regions = read_regions(
        db,
        facts,
        &mut blob,
        vid,
        usize::try_from(length)?,
        &key,
        recorded,
        &gaps,
        None,
    )?;
    regions.unread = unread(coverage.diagnostic.as_deref());
    Ok(Some(regions))
}

/// What the text an `include!` in document `key` brings in from `path` could hold: what the
/// captured text of the selected document at that path, in the same revision, source set and
/// language, could spell, read whole within `scope`'s bounds. Anything else is a gap.
fn included(
    db: &Connection,
    facts: &facts::Facts,
    key: &crate::native_records::DocumentKey,
    path: String,
    parent: bool,
    scope: &IncludeScope<'_>,
    inherited: bool,
) -> Result<Include> {
    // The depth bound comes first, and a target is shared only at the same remaining depth,
    // so a cached target never carries a deeper walk than this edge may take.
    let depth = scope.depth.get();
    if depth == 0 {
        return Ok(Include::Limit);
    }
    // #1802: a leading `..` is anchored only in the probed document's own captured directory,
    // and is followed only to a document the answer searches.
    if parent {
        let target = crate::native_records::DocumentKey {
            source_set_id: key.source_set_id.clone(),
            language: key.language.clone(),
            path: path.clone(),
        };
        if depth != INCLUDE_DEPTH || !scope.searched.is_some_and(|searched| searched(&target)) {
            return Ok(Include::Gap);
        }
    }
    let seen = (key.source_set_id.clone(), path, depth, inherited);
    {
        let mut walk = scope.walk.borrow_mut();
        if let Some(include) = walk.seen.get(&seen) {
            return Ok(include.clone());
        }
        // Every lookup counts, found or not, before it is made; past the bound no lookup is
        // made or kept, and the include is a gap.
        if walk.documents >= INCLUDE_DOCUMENTS {
            return Ok(Include::Limit);
        }
        walk.documents += 1;
    }
    (scope.check)()?;
    let target = crate::native_records::DocumentKey {
        source_set_id: key.source_set_id.clone(),
        language: key.language.clone(),
        path: seen.1.clone(),
    };
    let row: Option<(i64, i64, Option<String>)> = db
        .prepare_cached(
            "SELECT m.vid,d.byte_length,m.coverage_diagnostic
             FROM revision_documents m
             JOIN native_revisions r ON r.id=m.revision_id
             JOIN document_versions d ON d.vid=m.vid AND d.language=m.language AND d.path=m.path
             WHERE m.revision_id=?1 AND r.source_set_id=?2 AND m.language=?3 AND m.path=?4
               AND m.coverage_selected=1",
        )?
        .query_row(
            params![
                scope.revision,
                target.source_set_id,
                target.language,
                target.path
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let mut walk = scope.walk.borrow_mut();
    let readable = row.and_then(|(vid, length, diagnostic)| {
        let length = usize::try_from(length).ok()?;
        (!unread(diagnostic.as_deref())).then_some((vid, length))
    });
    // A gap until it is read, so a cycle is a gap.
    walk.seen.insert(seen.clone(), Include::Gap);
    let Some((vid, length)) = readable else {
        return Ok(Include::Gap);
    };
    if walk.bytes.saturating_add(length) > INCLUDE_BYTES {
        walk.seen.insert(seen, Include::Limit);
        return Ok(Include::Limit);
    }
    walk.bytes += length;
    drop(walk);
    scope.depth.set(depth - 1);
    let outer = scope.inherited.replace(inherited);
    let mut blob = None;
    let text = read_region_bytes(
        db,
        facts,
        &mut blob,
        vid,
        length,
        &target,
        true,
        vec![(0, length)],
        Some(scope),
    );
    scope.depth.set(depth);
    scope.inherited.set(outer);
    // #1795: whether the answer searches the included document, whose own text then accounts
    // for what it spells.
    let searched = scope.searched.is_some_and(|searched| searched(&target));
    let include = Include::Text(Arc::new(Spelled::of(&text?, scope)?), searched);
    scope.walk.borrow_mut().seen.insert(seen, include.clone());
    Ok(include)
}

/// Read one document's regions through `blob`, reopened on its row: the regions' own bytes.
#[allow(clippy::too_many_arguments)]
fn read_regions<'b>(
    db: &'b Connection,
    facts: &facts::Facts,
    blob: &mut Option<rusqlite::blob::Blob<'b>>,
    vid: i64,
    length: usize,
    key: &crate::native_records::DocumentKey,
    recorded: bool,
    gaps: &[(i64, i64)],
    scope: Option<&IncludeScope<'_>>,
) -> Result<DocumentRegions> {
    let ranges = ranges(recorded, length, gaps)?;
    read_region_bytes(db, facts, blob, vid, length, key, recorded, ranges, scope)
}

#[allow(clippy::too_many_arguments)]
fn read_region_bytes<'b>(
    db: &'b Connection,
    facts: &facts::Facts,
    blob: &mut Option<rusqlite::blob::Blob<'b>>,
    vid: i64,
    length: usize,
    key: &crate::native_records::DocumentKey,
    recorded: bool,
    ranges: Vec<(usize, usize)>,
    scope: Option<&IncludeScope<'_>>,
) -> Result<DocumentRegions> {
    let handle = match blob {
        Some(handle) => {
            handle.reopen(vid)?;
            handle
        }
        None => blob.insert(db.blob_open(
            rusqlite::MAIN_DB,
            "document_versions",
            "source_bytes",
            vid,
            true,
        )?),
    };
    ensure!(
        handle.len() == length,
        SelectedIntegrity("store_unavailable: unmeasured source length".into())
    );
    let rust_opaque = key.language == "rust" && recorded;
    let (regions, whole) = if rust_opaque {
        // The whole text says which macro names the document defines or imports.
        let mut identity = facts.identity(&content_hash(db, vid)?, || {
            let mut document = vec![0; length];
            handle.read_at_exact(&mut document, 0)?;
            Ok(Identity::of(&document))
        })?;
        if scope.is_some_and(|scope| scope.inherited.get()) {
            identity = Arc::new(identity.inherited());
        }
        let regions = ranges
            .into_iter()
            .map(|(start, end)| {
                let mut bytes = vec![0; end - start];
                handle.read_at_exact(&mut bytes, start)?;
                Ok((start, bytes))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut regions = rust_regions(regions, &key.path, &identity);
        for masks in regions
            .iter_mut()
            .filter_map(|region| region.masks.as_mut())
        {
            for index in 0..masks.includes.len() {
                let Include::Path {
                    path,
                    literal,
                    parent,
                } = &mut masks.includes[index].1
                else {
                    continue;
                };
                let (path, (from, to), parent) = (std::mem::take(path), *literal, *parent);
                let include = match scope {
                    Some(scope) => {
                        included(db, facts, key, path, parent, scope, !identity.clean())?
                    }
                    None => Include::Gap,
                };
                if matches!(include, Include::Text(..)) {
                    // A resolved path names a file, not a site.
                    masks.calls[from..to].fill(b' ');
                    masks.references[from..to].fill(b' ');
                }
                masks.includes[index].1 = include;
            }
        }
        (regions, None)
    } else {
        let regions = ranges
            .into_iter()
            .map(|(start, end)| {
                let mut bytes = vec![0; end - start];
                handle.read_at_exact(&mut bytes, start)?;
                Ok(Region {
                    start,
                    bytes,
                    masks: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // #1802: a Rust document unmeasured whole (parser recovery, walk bounds, a kept file
        // module, a failed tuple) is matched by name over its raw text, which sees no
        // include-capable construct. Its tokens are scanned for them too, as one recorded
        // region (#1795: with the same causes and disclosure).
        let whole = (key.language == "rust")
            .then(|| regions.iter().find(|region| region.start == 0))
            .flatten()
            .filter(|region| region.bytes.len() == length)
            .map(|region| {
                let hash = content_hash(db, vid)?;
                let identity = facts.identity(&hash, || Ok(Identity::of(&region.bytes)))?;
                Ok::<_, anyhow::Error>(whole_region(&region.bytes, &key.path, &identity))
            })
            .transpose()?;
        (regions, whole)
    };
    Ok(DocumentRegions {
        vid,
        unread: false,
        path: key.path.clone(),
        language: key.language.clone(),
        rust_opaque,
        regions,
        any_at: None,
        whole,
        searched: true,
        called_at: None,
        module_at: None,
    })
}

/// The most bytes of text a [`know_identities`] batch holds, unless one document alone is
/// larger.
const IDENTITY_BATCH_BYTES: usize = 4 << 20;

/// Compute the [`Identity`] of each Rust document of `documents`, given as version and length,
/// that is not known yet, on several threads: the first callers question after a start needs
/// them all. The texts are read and dropped in batches of at most `limit` bytes. `check` runs
/// before each document is looked up or read, before the last batch, and after each identity.
/// Those are taken in document order, so that check can wait for the slowest one that was
/// started. A document whose stored length is wrong is left to the read that reports it.
fn know_identities(
    db: &Connection,
    facts: &facts::Facts,
    documents: impl Iterator<Item = (i64, usize)>,
    limit: usize,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let workers = crate::parallel::half_workers();
    let mut seen = BTreeSet::new();
    let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
    let mut held = 0;
    let mut blob: Option<rusqlite::blob::Blob<'_>> = None;
    for (vid, length) in documents {
        check()?;
        let hash = content_hash(db, vid)?;
        if length == 0 || facts.knows_identity(&hash) || !seen.insert(hash.clone()) {
            continue;
        }
        if !batch.is_empty() && held + length > limit {
            facts.identities(&batch, workers, check)?;
            batch.clear();
            held = 0;
        }
        let handle = match &mut blob {
            Some(handle) => {
                handle.reopen(vid)?;
                handle
            }
            None => blob.insert(db.blob_open(
                rusqlite::MAIN_DB,
                "document_versions",
                "source_bytes",
                vid,
                true,
            )?),
        };
        if handle.len() != length {
            continue;
        }
        let mut text = vec![0; length];
        handle.read_at_exact(&mut text, 0)?;
        held += length;
        batch.push((hash, text));
    }
    check()?;
    facts.identities(&batch, workers, check)
}

fn content_hash(db: &Connection, vid: i64) -> Result<String> {
    Ok(db
        .prepare_cached("SELECT content_hash FROM document_versions WHERE vid=?1")?
        .query_row([vid], |row| row.get(0))?)
}

/// A Rust document read whole, as one recorded region under its own identity. Its includes
/// are not followed: a path is an `include` gap.
fn whole_region(text: &[u8], path: &str, identity: &Identity) -> Region {
    rust_regions(vec![(0, text.to_vec())], path, identity)
        .pop()
        .expect("one region in, one out")
}

/// #1802: a selected Rust document of the revision that could hand any name to a name or
/// reference answer, whatever that answer searches: at `at`, it renames the built-in `include`
/// (`pub use std::include as inc;`), which another document can then invoke with no literal
/// and no `include` token of its own (`facade::inc!(stringify!(piece))`); or (`unread`) it
/// was admitted without its text (#576), so it could hold such a rename anywhere.
struct Blocker {
    vid: i64,
    /// Where every probe matches, at most one of the two for an unread document; neither for
    /// a document that is here only for `called`.
    at: Option<usize>,
    /// #2154: see [`DocumentRegions::module_at`].
    module: Option<usize>,
    unread: bool,
    /// #2154: see [`DocumentRegions::called_at`].
    called: Option<usize>,
}

/// The first place in Rust `text` that renames `include`: the token run `include` `as` name,
/// outside comments and literals (a `use` leaf, a grouped `use` tree, or the same run in a
/// macro's tokens). A raw `r#include` counts too. Where the tokenizer stops unsure of a
/// boundary, the rest of the text is unread, so an `include` there counts at that place.
fn include_rename(text: &[u8]) -> Option<usize> {
    let mut lexer = Lexer::new(text);
    let mut window: [Option<(usize, usize, Lexeme)>; 2] = [None, None];
    let mut read = 0;
    for (at, end, lexeme) in lexer.by_ref() {
        read = end;
        if lexeme == Lexeme::Comment {
            continue;
        }
        if lexeme == Lexeme::Word
            && let [
                Some((first, first_end, Lexeme::Word)),
                Some((second, second_end, Lexeme::Word)),
            ] = window
            && stripped(&text[first..first_end]) == b"include"
            && &text[second..second_end] == b"as"
        {
            return Some(first);
        }
        window = [window[1], Some((at, end, lexeme))];
    }
    (lexer.uncertain && occurrences(&text[read..], b"include").next().is_some()).then_some(read)
}

/// #1802: every [`Blocker`] of the revision, by document. One grouped read lists the selected
/// Rust documents; then, one at a time and after a deadline check, an unread one counts as is,
/// and any other is searched for the bytes `include` in its own statement, and read and scanned
/// by [`include_rename`] only when it holds them. `check` runs every [`CHECK_ROWS`] grouped rows
/// and before each document, so the deadline bounds the scan between documents. The grouped read
/// also checks that each document's bytes are as long as published, from the row alone, so a
/// known rename never hides damaged source (#1820).
fn rust_blockers(
    db: &Connection,
    facts: &facts::Facts,
    selected: &ReadRevision,
    check: &dyn Fn() -> Result<()>,
) -> Result<BTreeMap<crate::native_records::DocumentKey, Blocker>> {
    check()?;
    let mut candidates = Vec::new();
    {
        let mut statement = db.prepare_cached(
            "SELECT s.id,m.path,m.vid,d.byte_length,m.coverage_diagnostic,d.content_hash,
                    typeof(d.source_bytes)='blob' AND length(d.source_bytes)=d.byte_length,
                    m.unclear_module
             FROM revision_documents m
             JOIN native_revisions r ON r.id=m.revision_id
             JOIN native_source_sets s ON s.id=r.source_set_id
             JOIN document_versions d ON d.vid=m.vid AND d.language=m.language AND d.path=m.path
             WHERE m.revision_id=?1 AND m.coverage_selected=1 AND m.language='rust'
             ORDER BY m.path,s.id",
        )?;
        let mut rows = statement.query(params![selected.key])?;
        let mut read = 0_usize;
        while let Some(row) = rows.next()? {
            read += 1;
            if read.is_multiple_of(CHECK_ROWS) {
                check()?;
            }
            let key = crate::native_records::DocumentKey {
                source_set_id: row.get(0)?,
                language: "rust".into(),
                path: row.get(1)?,
            };
            let diagnostic: Option<String> = row.get(4)?;
            let unread = unread(diagnostic.as_deref());
            candidates.push((
                key,
                row.get::<_, i64>(2)?,
                usize::try_from(row.get::<_, i64>(3)?)?,
                unread,
                row.get::<_, String>(5)?,
                row.get::<_, bool>(6)?,
                row.get::<_, Option<i64>>(7)?,
            ));
        }
    }
    let mut blockers = BTreeMap::new();
    let mut blob: Option<rusqlite::blob::Blob<'_>> = None;
    // Each document's bytes are searched in a statement of their own, after a deadline check,
    // so no one SQLite step scans the whole inventory (trellisbot on #1805).
    let mut holds =
        db.prepare_cached("SELECT instr(source_bytes,?2)>0 FROM document_versions WHERE vid=?1")?;
    for (key, vid, length, unread, hash, intact, module) in candidates {
        check()?;
        if unread {
            blockers.insert(
                key,
                Blocker {
                    vid,
                    at: Some(0),
                    module: None,
                    unread: true,
                    called: None,
                },
            );
            continue;
        }
        ensure!(
            intact,
            SelectedIntegrity("store_unavailable: unmeasured source length".into())
        );
        let rename = facts.rename(&hash, || {
            if !holds.query_row(params![vid, b"include".as_slice()], |row| {
                row.get::<_, bool>(0)
            })? {
                return Ok(None);
            }
            let handle = match &mut blob {
                Some(handle) => {
                    handle.reopen(vid)?;
                    handle
                }
                None => blob.insert(db.blob_open(
                    rusqlite::MAIN_DB,
                    "document_versions",
                    "source_bytes",
                    vid,
                    true,
                )?),
            };
            let mut text = vec![0; length];
            handle.read_at_exact(&mut text, 0)?;
            Ok(include_rename(&text))
        })?;
        // #2154: a module's file may not be indexed, so it could hold any call.
        let module = module.map(usize::try_from).transpose()?;
        if rename.is_some() || module.is_some() {
            blockers.insert(
                key,
                Blocker {
                    vid,
                    at: rename,
                    module,
                    unread: false,
                    called: None,
                },
            );
        }
    }
    Ok(blockers)
}

impl Blocker {
    /// The document a blocker stands for when no answer probe reads it: no regions, and every
    /// probe matching at the blocker's place. `searched` says whether the answer searches it.
    fn document(
        &self,
        key: &crate::native_records::DocumentKey,
        searched: bool,
    ) -> DocumentRegions {
        DocumentRegions {
            vid: self.vid,
            unread: self.unread,
            path: key.path.clone(),
            language: key.language.clone(),
            rust_opaque: false,
            regions: Vec::new(),
            any_at: self.at,
            module_at: self.module,
            whole: None,
            searched,
            called_at: self.called,
        }
    }
}

/// #2154: where measured Rust calls without a name key spell a name.
#[derive(Default)]
pub(crate) struct NamelessCalls {
    /// The first such place in each document, with the document's version.
    pub(crate) found: BTreeMap<crate::native_records::DocumentKey, (i64, usize)>,
    /// The callee of one couldn't be read to its end.
    pub(crate) unfinished: bool,
    /// How many calls were read, with and without a name key, in every query.
    pub(crate) read: usize,
}

/// The calls of one document that have no name key. Their index holds only such calls.
pub(super) const CALLS_WITHOUT_A_NAME: &str = "SELECT start_byte,spelling
    FROM native_version_calls WHERE vid=?1 AND callee_lookup_key IS NULL ORDER BY start_byte";

impl EvidenceResponse {
    /// #2154: the calls of `keep`'s documents whose callee has no name key but spells one of
    /// `names`. A place that is itself the callee of a call with a name key doesn't count: that
    /// call is found by its name. `check` runs every [`CHECK_ROWS`] rows, and before each
    /// document and each call without a name key.
    pub(crate) fn mcp_calls_without_a_name(
        &self,
        selected: &ReadRevision,
        keep: &dyn Fn(&crate::native_records::DocumentKey) -> bool,
        names: &[String],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<NamelessCalls> {
        let mut rows_read = 0_usize;
        let mut each = |check: &mut dyn FnMut() -> Result<()>| {
            rows_read += 1;
            if rows_read.is_multiple_of(CHECK_ROWS) {
                check()?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let mut documents = Vec::new();
        {
            let mut statement = self.db.prepare_cached(
                "SELECT s.id,m.path,m.vid FROM revision_documents m
                 JOIN native_revisions r ON r.id=m.revision_id
                 JOIN native_source_sets s ON s.id=r.source_set_id
                 WHERE m.revision_id=?1 AND m.language='rust' AND m.coverage_selected=1
                   AND m.coverage_state IN ('complete','partial')",
            )?;
            let mut rows = statement.query([&selected.key])?;
            while let Some(row) = rows.next()? {
                each(check)?;
                let key = crate::native_records::DocumentKey {
                    source_set_id: row.get(0)?,
                    language: "rust".into(),
                    path: row.get(1)?,
                };
                if keep(&key) {
                    documents.push((key, row.get::<_, i64>(2)?));
                }
            }
        }
        let mut calls = self.db.prepare_cached(CALLS_WITHOUT_A_NAME)?;
        let mut callees = self.db.prepare_cached(
            "SELECT callee_start FROM native_version_calls
             WHERE vid=?1 AND callee_lookup_key IS NOT NULL AND callee_start IS NOT NULL",
        )?;
        let mut source = self
            .db
            .prepare_cached("SELECT source_bytes FROM document_versions WHERE vid=?1")?;
        let mut result = NamelessCalls::default();
        for (key, vid) in documents {
            check()?;
            let mut nameless: Vec<(usize, Option<String>)> = Vec::new();
            let mut rows = calls.query([vid])?;
            while let Some(row) = rows.next()? {
                each(check)?;
                result.read += 1;
                nameless.push((usize::try_from(row.get::<_, i64>(0)?)?, row.get(1)?));
            }
            if nameless.is_empty() {
                continue;
            }
            // Where the callees of the document's other calls start, read once it matters.
            let mut keyed: Option<BTreeSet<usize>> = None;
            let text: Vec<u8> = source.query_row([vid], |row| row.get(0))?;
            for (start, spelling) in nameless {
                check()?;
                let callee = spelling
                    .as_deref()
                    .filter(|callee| text[start.min(text.len())..].starts_with(callee.as_bytes()));
                let Some(callee) = callee else {
                    // Without its callee's text, the call could be of any name.
                    result.found.insert(key, (vid, start));
                    break;
                };
                let (places, finished) = identifier_places(callee.as_bytes(), names);
                result.unfinished |= !finished;
                if places.is_empty() {
                    continue;
                }
                let keyed = match &mut keyed {
                    Some(keyed) => keyed,
                    None => {
                        let mut starts = BTreeSet::new();
                        let mut rows = callees.query([vid])?;
                        while let Some(row) = rows.next()? {
                            each(check)?;
                            result.read += 1;
                            starts.insert(usize::try_from(row.get::<_, i64>(0)?)?);
                        }
                        keyed.insert(starts)
                    }
                };
                let mut places = places.into_iter().map(|at| start + at);
                if let Some(at) = places.find(|at| !keyed.contains(at)) {
                    result.found.insert(key, (vid, at));
                    break;
                }
            }
        }
        Ok(result)
    }
}

/// Every place in the Rust expression `text` that is one of the identifiers `names`, compared
/// as a name key is (without `r#`, in NFC), outside comments and literals, and whether the
/// tokenizer read it to its end. Where it stops unsure of a boundary, the rest counts from
/// there if it could spell a name.
fn identifier_places(text: &[u8], names: &[String]) -> (Vec<usize>, bool) {
    let mut lexer = Lexer::new(text);
    let mut places = Vec::new();
    let mut read = 0;
    for (at, end, lexeme) in lexer.by_ref() {
        read = end;
        if lexeme == Lexeme::Word
            && std::str::from_utf8(&text[at..end])
                .ok()
                .and_then(|word| crate::native_records::lookup("rust", word).ok())
                .is_some_and(|word| names.contains(&word))
        {
            places.push(at);
        }
    }
    let rest = &text[read..];
    if lexer.uncertain
        && names
            .iter()
            .any(|name| first_match(rest, "rust", false, Probe::Name(name)).is_some())
    {
        places.push(read);
    }
    (places, !lexer.uncertain)
}

impl EvidenceResponse {
    /// Add `document` to `unmeasured` when `probe` could match its unmeasured source. Only a
    /// sampled document's line is counted, from its leading bytes.
    pub(crate) fn mcp_probe_unmeasured(
        &self,
        document: &DocumentRegions,
        probe: Probe<'_>,
        unmeasured: &mut Unmeasured,
    ) -> Result<()> {
        self.mcp_probe_any(document, &[probe], unmeasured)
    }

    /// #1795: add `document` to `unmeasured` when it could hold a call spelled `name`, with its
    /// cause, and its candidate row or gap sample while they fit their caps, in path order.
    /// `unmeasured.textual` must be set. A `literal` document whose row does not fit is
    /// `bounds`. Only a listed or sampled place's line is counted, from its leading bytes.
    pub(crate) fn mcp_classify_unmeasured(
        &self,
        document: &DocumentRegions,
        names: &[String],
        unmeasured: &mut Unmeasured,
    ) -> Result<()> {
        // #2006: a document counts once, for the most serious cause any of the names gives it.
        let classes: Vec<_> = names
            .iter()
            .filter_map(|name| Some((name, document.classify(name)?)))
            .collect();
        let any = |fact: fn(&Class) -> bool| classes.iter().any(|(_, class)| fact(class));
        let (mentions, literal, limited) = (
            any(|class| class.mentions),
            any(|class| class.literal),
            any(|class| class.limited),
        );
        let Some((name, class)) = classes
            .into_iter()
            .min_by_key(|(_, class)| (class.cause, class.at))
        else {
            return Ok(());
        };
        let line = |at: usize| -> Result<u64> {
            let blob = self.db.blob_open(
                rusqlite::MAIN_DB,
                "document_versions",
                "source_bytes",
                document.vid,
                true,
            )?;
            let at = at.min(blob.len());
            let mut prefix = vec![0; at];
            blob.read_at_exact(&mut prefix, 0)?;
            Ok(u64::try_from(prefix.iter().filter(|&&byte| byte == b'\n').count())? + 1)
        };
        unmeasured.documents += 1;
        // The first places #1674 samples, kept for the readers that still want them.
        if unmeasured.samples.len() < SAMPLES
            && let Some(at) = document.first(Probe::Name(name))
        {
            unmeasured.samples.push(UnmeasuredPlace {
                path: document.path.clone(),
                line: line(at)?,
            });
        }
        let textual = unmeasured
            .textual
            .as_mut()
            .expect("a classified scope keeps a textual summary");
        let mut cause = class.cause;
        // The cause's line, read at most once.
        let mut at_line = None;
        let cause_line = |at_line: &mut Option<u64>| -> Result<u64> {
            if let Some(line) = *at_line {
                return Ok(line);
            }
            let found = line(class.at)?;
            *at_line = Some(found);
            Ok(found)
        };
        if matches!(cause, Cause::Name | Cause::Alias | Cause::Literal) {
            let mut fitted = false;
            if !textual.candidates_full && textual.candidates.len() < CANDIDATES {
                let row = Candidate {
                    path: document.path.clone(),
                    line: cause_line(&mut at_line)?,
                    written: document.written(class.at, name),
                    cause: cause.code(),
                    region: class.region,
                };
                let sizes = textual
                    .candidates
                    .iter()
                    .map(|row| encoded(&row.value()))
                    .chain([encoded(&row.value())]);
                if list_bytes(sizes) <= CANDIDATE_BYTES {
                    textual.candidates.push(row);
                    fitted = true;
                } else {
                    textual.candidates_full = true;
                }
            }
            if !fitted && cause == Cause::Literal {
                cause = Cause::Bounds;
            }
        }
        if matches!(cause, Cause::Unread | Cause::Include | Cause::Bounds) {
            if cause == Cause::Include && !document.searched {
                textual.outside += 1;
            }
            if !textual.blocking_full && textual.blocking.len() < SAMPLES {
                let gap = TextualGap {
                    path: document.path.clone(),
                    line: cause_line(&mut at_line)?,
                    cause: cause.code(),
                };
                let sizes = textual
                    .blocking
                    .iter()
                    .map(|gap| encoded(&gap.value()))
                    .chain([encoded(&gap.value())]);
                if list_bytes(sizes) <= GAP_SAMPLE_BYTES {
                    textual.blocking.push(gap);
                } else {
                    textual.blocking_full = true;
                }
            }
        }
        if let Some(at) = class.unverified {
            textual.unverified_includes += 1;
            if textual.unverified.len() < SAMPLES {
                textual.unverified.push(TextualGap {
                    path: document.path.clone(),
                    line: line(at)?,
                    cause: Cause::UnverifiedInclude.code(),
                });
            }
        }
        if document.searched {
            textual.other_mentions +=
                u64::from(mentions && !matches!(class.cause, Cause::Name | Cause::Alias));
            textual.unaccounted |= literal || limited || class.cause == Cause::Unread;
        }
        if textual.rust
            && let Some((last, kind, at)) = match class.cause {
                Cause::Unread => Some((0, "unread", 0)),
                Cause::Include => match (class.include, document.module_at) {
                    (Some(at), _) => Some((0, "include", at)),
                    (None, at) => Some((0, "module", at.unwrap_or(class.at))),
                },
                _ => class.unverified.map(|at| (1, "outDir", at)),
            }
        {
            textual.unread_documents += 1;
            if textual.places[last].len() < PLACES {
                textual.places[last].push(UnreadPlace {
                    path: document.path.clone(),
                    line: line(at)?,
                    kind,
                });
            }
        }
        *textual.causes.entry(cause.code()).or_default() += 1;
        Ok(())
    }

    /// #1795: how many selected documents of the head `keep` accepts: the documents an answer
    /// searches. One grouped read, checked every [`CHECK_ROWS`] rows.
    pub(crate) fn mcp_searched_documents(
        &self,
        selected: &ReadRevision,
        keep: &dyn Fn(&crate::native_records::DocumentKey) -> bool,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<u64> {
        let mut statement = self.db.prepare_cached(
            "SELECT s.id,m.language,m.path FROM revision_documents m
             JOIN native_revisions r ON r.id=m.revision_id
             JOIN native_source_sets s ON s.id=r.source_set_id
             WHERE m.revision_id=?1 AND m.coverage_selected=1",
        )?;
        let mut rows = statement.query([&selected.key])?;
        let (mut read, mut searched) = (0_usize, 0_u64);
        while let Some(row) = rows.next()? {
            read += 1;
            if read.is_multiple_of(CHECK_ROWS) {
                check()?;
            }
            let key = crate::native_records::DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            };
            searched += u64::from(keep(&key));
        }
        Ok(searched)
    }

    /// [`probe_any`] over this response's snapshot.
    pub(crate) fn mcp_probe_any(
        &self,
        document: &DocumentRegions,
        probes: &[Probe<'_>],
        unmeasured: &mut Unmeasured,
    ) -> Result<()> {
        probe_any(&self.db, document, probes, unmeasured)
    }

    /// Probe one document version's unmeasured source, read for this probe alone.
    pub(crate) fn mcp_probe_version(
        &self,
        version_id: &str,
        coverage: &crate::native_records::Coverage,
        probe: Probe<'_>,
        unmeasured: &mut Unmeasured,
    ) -> Result<()> {
        if let Some(document) = self.mcp_unmeasured_regions(version_id, coverage)? {
            self.mcp_probe_unmeasured(&document, probe, unmeasured)?;
        }
        Ok(())
    }

    /// Visit every selected partial or failed document of the admitted head that `keep`
    /// accepts, in path order, with its unmeasured source. Two grouped reads find the
    /// documents and the recorded gaps of the kept ones; then each document's regions are read
    /// through one reopened blob handle, visited and dropped before the next, so at most one
    /// document's source is held. Before that, [`know_identities`] holds up to one batch.
    /// `check` runs every [`CHECK_ROWS`] grouped rows and before each document, so the call's
    /// deadline bounds all of it. With `follow`, for name and reference probes, each `include!`
    /// target is read too, within [`IncludeScope`]'s bounds. With `calls`, for a probe of Rust
    /// names, every [`Blocker`] of the revision is visited as well, kept or not, matching every
    /// probe at its place (#1802), and each of these calls with its document (#2154).
    pub(crate) fn mcp_scope_each(
        &self,
        selected: &ReadRevision,
        keep: &dyn Fn(&crate::native_records::DocumentKey) -> bool,
        follow: bool,
        calls: Option<NamelessCalls>,
        check: &mut dyn FnMut() -> Result<()>,
        visit: &mut dyn FnMut(&crate::native_records::DocumentKey, &DocumentRegions) -> Result<()>,
    ) -> Result<()> {
        check()?;
        let mut documents = Vec::new();
        let mut recorded_vids = BTreeSet::new();
        {
            let mut statement = self.db.prepare_cached(
                "SELECT s.id,m.language,m.path,m.vid,d.byte_length,m.coverage_state,m.coverage_diagnostic
                 FROM revision_documents m
                 JOIN native_revisions r ON r.id=m.revision_id
                 JOIN native_source_sets s ON s.id=r.source_set_id
                 JOIN document_versions d ON d.vid=m.vid AND d.language=m.language AND d.path=m.path
                 WHERE m.revision_id=?1 AND m.coverage_selected=1
                   AND m.coverage_state IN ('partial','failed')
                 ORDER BY m.path,m.language,s.id",
            )?;
            let mut rows = statement.query([&selected.key])?;
            let mut read = 0_usize;
            while let Some(row) = rows.next()? {
                read += 1;
                if read.is_multiple_of(CHECK_ROWS) {
                    check()?;
                }
                let key = crate::native_records::DocumentKey {
                    source_set_id: row.get(0)?,
                    language: row.get(1)?,
                    path: row.get(2)?,
                };
                if !keep(&key) {
                    continue;
                }
                let (vid, length, state, diagnostic): (i64, i64, String, Option<String>) =
                    (row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?);
                let recorded = recorded_only(&state, diagnostic.as_deref());
                if recorded {
                    recorded_vids.insert(vid);
                }
                let unread = unread(diagnostic.as_deref());
                documents.push((key, vid, usize::try_from(length)?, recorded, unread));
            }
        }
        // Native extraction records the same gaps under every measurement family, so the
        // callee family's rows are all of them. Only the kept documents' rows are held.
        let mut gaps: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
        if !recorded_vids.is_empty() {
            let mut statement = self.db.prepare_cached(
                "SELECT g.vid,g.start_byte,g.end_byte FROM revision_documents m
                 JOIN native_version_capability_gaps g ON g.vid=m.vid AND g.kind='callee'
                 WHERE m.revision_id=?1 AND m.coverage_selected=1 AND m.coverage_state='partial'
                   AND m.coverage_diagnostic=?2",
            )?;
            let mut rows = statement.query(params![selected.key, OPAQUE_ONLY_DIAGNOSTIC])?;
            let mut read = 0_usize;
            while let Some(row) = rows.next()? {
                read += 1;
                if read.is_multiple_of(CHECK_ROWS) {
                    check()?;
                }
                let vid: i64 = row.get(0)?;
                if recorded_vids.contains(&vid) {
                    gaps.entry(vid)
                        .or_default()
                        .push((row.get(1)?, row.get(2)?));
                }
            }
        }
        let check = std::cell::RefCell::new(check);
        let tick = || {
            let mut check = check.borrow_mut();
            (*check)()
        };
        let scope = follow.then(|| IncludeScope::new(&selected.key, &tick, Some(keep)));
        let mut found = if calls.is_some() {
            rust_blockers(&self.db, &self.facts, selected, &tick)?
        } else {
            BTreeMap::new()
        };
        for (key, (vid, at)) in calls.unwrap_or_default().found {
            let blocker = found.entry(key).or_insert(Blocker {
                vid,
                at: None,
                module: None,
                unread: false,
                called: None,
            });
            blocker.called = Some(at);
        }
        // A blocker of a visited document joins it; the rest are visited between the
        // documents, so every document is visited in the same path order.
        let order = |key: &crate::native_records::DocumentKey| {
            (
                key.path.clone(),
                key.language.clone(),
                key.source_set_id.clone(),
            )
        };
        let visited: BTreeSet<_> = documents.iter().map(|(key, ..)| key.clone()).collect();
        let (mut found, rest): (BTreeMap<_, _>, BTreeMap<_, _>) = found
            .into_iter()
            .partition(|(key, _)| visited.contains(key));
        let mut rest: Vec<_> = rest.into_iter().collect();
        rest.sort_by_cached_key(|(key, _)| order(key));
        let mut rest = rest.into_iter().peekable();
        know_identities(
            &self.db,
            &self.facts,
            documents
                .iter()
                .filter(|(key, ..)| key.language == "rust")
                .map(|&(_, vid, length, ..)| (vid, length)),
            IDENTITY_BATCH_BYTES,
            &tick,
        )?;
        let mut blob = None;
        for (key, vid, length, recorded, unread) in documents {
            tick()?;
            while let Some((other, blocker)) = rest.next_if(|(other, _)| order(other) < order(&key))
            {
                visit(&other, &blocker.document(&other, keep(&other)))?;
                tick()?;
            }
            let mut document_gaps = gaps.remove(&vid).unwrap_or_default();
            document_gaps.sort_unstable();
            let mut regions = read_regions(
                &self.db,
                &self.facts,
                &mut blob,
                vid,
                length,
                &key,
                recorded,
                &document_gaps,
                scope.as_ref(),
            )?;
            regions.unread = unread;
            if let Some(blocker) = found.remove(&key) {
                regions.any_at = min(regions.any_at, blocker.at);
                regions.module_at = blocker.module;
                regions.called_at = blocker.called;
            }
            visit(&key, &regions)?;
        }
        for (key, blocker) in rest {
            tick()?;
            visit(&key, &blocker.document(&key, keep(&key)))?;
        }
        Ok(())
    }
}

/// The reference gaps of revision `?1`, for the selected producers `?2` and, when not null,
/// only the documents in the JSON array `?3`. That list is read once: a subquery that names
/// an outer column would parse it again for every document (#1820).
const REFERENCE_GAPS: &str = "SELECT n.source_set_id,m.language,m.path,m.vid,v.byte_length,m.coverage_state,
                    m.coverage_diagnostic,f.available,
                    EXISTS(SELECT 1 FROM native_version_capability_gaps known WHERE known.vid=m.vid),
                    g.start_byte,g.end_byte,proof.start_byte IS NOT NULL
             FROM revision_documents m
             JOIN native_revisions n ON n.id=m.revision_id
             JOIN document_versions v ON v.vid=m.vid
             LEFT JOIN native_version_capability_families f ON f.vid=m.vid AND f.kind='reference'
             LEFT JOIN native_version_capability_gaps g ON g.vid=m.vid AND g.kind='reference'
             LEFT JOIN json_each(?2) producer ON producer.key=m.language
             LEFT JOIN semantic_coverage c ON c.revision_id=m.revision_id AND c.producer_id=producer.value
                AND c.language=m.language AND c.path=m.path AND c.requested=1 AND c.selected=1
                AND c.state IN ('complete','partial')
             LEFT JOIN semantic_payloads p ON p.payload_id=c.payload_id AND p.version_id=v.id
             LEFT JOIN semantic_reference_regions proof ON proof.payload_id=p.payload_id
                AND proof.start_byte=g.start_byte AND proof.end_byte=g.end_byte
                AND m.language<>'rust'
                AND NOT EXISTS (
                    SELECT 1 FROM semantic_projection_origins o
                    WHERE o.revision_id=c.revision_id AND o.producer_id=c.producer_id
                )
                AND NOT EXISTS (
                    SELECT 1 FROM semantic_coverage_freshness cf
                    WHERE cf.revision_id=c.revision_id AND cf.tuple_id=c.tuple_id AND cf.freshness<>'fresh'
                )
             WHERE m.revision_id=?1 AND m.coverage_selected=1
               AND (m.coverage_state IN ('partial','failed') OR f.available IS NOT 1 OR g.vid IS NOT NULL)
               AND (?3 IS NULL OR (n.source_set_id,m.language,m.path) IN
                   (SELECT value->>'sourceSetId',value->>'language',value->>'path'
                    FROM json_each(?3)))
             ORDER BY m.path,m.language,g.start_byte,g.end_byte";

impl EvidenceResponse {
    /// Probe the union of reference-relevant documents for the subjects actually retained
    /// by the display. A single subject uses exactly the same inventory and proof read.
    pub(super) fn mcp_reference_unmeasured(
        &self,
        selected: &ReadRevision,
        producers: &str,
        direction: crate::call_selection::GraphDirection,
        subjects: &[&crate::native_records::Declaration],
        scope: &super::mcp_read::McpReferenceScope<'_>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Unmeasured> {
        use crate::{call_selection::GraphDirection, native_records::DeclarationRole};
        let mut names = BTreeMap::<_, Vec<_>>::new();
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        for subject in subjects {
            check()?;
            match direction {
                GraphDirection::Callers => {
                    for name in subject
                        .lookup_key
                        .as_deref()
                        .into_iter()
                        .chain(scope.other_name)
                    {
                        // #2005: a use can be in either of JavaScript and TypeScript.
                        for language in
                            crate::semantic_records::language_group(&subject.document.language)
                        {
                            names
                                .entry((subject.document.source_set_id.as_str(), *language))
                                .or_default()
                                .push(Probe::Reference(name));
                        }
                    }
                }
                GraphDirection::Callees => {
                    if (!scope.include_tests
                        && subject.role == DeclarationRole::Test
                        && scope.test_root != Some(subject.syntax_id.as_str()))
                        || scope
                            .owners
                            .is_some_and(|owners| !owners.contains(&subject.syntax_id))
                    {
                        continue;
                    }
                    let mut start = subject.range.start;
                    let mut end = subject.range.end;
                    if let Some(range) = scope.range {
                        start = start.max(range.start);
                        end = end.min(range.end);
                    }
                    if start < end {
                        owners
                            .entry(subject.document.as_ref())
                            .or_default()
                            .push(Probe::Within(start, end));
                    }
                }
            }
        }
        let mut unmeasured = Unmeasured::default();
        if names.is_empty() && owners.is_empty() {
            return Ok(unmeasured);
        }
        let candidates = match direction {
            GraphDirection::Callers => scope.documents.map(|keys| keys.iter().collect::<Vec<_>>()),
            GraphDirection::Callees => Some(owners.keys().copied().collect()),
        };
        let candidates = candidates
            .map(|keys| serde_json::to_string(&keys))
            .transpose()?;
        let check = std::cell::RefCell::new(check);
        let tick = || {
            let mut check = check.borrow_mut();
            (*check)()
        };
        let searched = |key: &crate::native_records::DocumentKey| {
            names.contains_key(&(key.source_set_id.as_str(), key.language.as_str()))
                && scope.documents.is_none_or(|keys| keys.contains(key))
        };
        let include_scope = (direction == GraphDirection::Callers).then(|| {
            IncludeScope::new(
                &selected.key,
                &tick,
                Some(&searched as &dyn Fn(&crate::native_records::DocumentKey) -> bool),
            )
        });
        // #1802: every blocker of the revision counts for a Rust name, whatever is searched.
        let mut found = if names.keys().any(|(_, language)| *language == "rust") {
            rust_blockers(&self.db, &self.facts, selected, &tick)?
        } else {
            BTreeMap::new()
        };
        let mut statement = self.db.prepare_cached(REFERENCE_GAPS)?;
        let mut rows = statement.query(params![selected.key, producers, candidates])?;
        let mut next = rows.next()?;
        let mut blob = None;
        while let Some(first) = next {
            tick()?;
            let key = crate::native_records::DocumentKey {
                source_set_id: first.get(0)?,
                language: first.get(1)?,
                path: first.get(2)?,
            };
            let vid: i64 = first.get(3)?;
            let length = usize::try_from(first.get::<_, i64>(4)?)?;
            let state: String = first.get(5)?;
            let diagnostic: Option<String> = first.get(6)?;
            let available: Option<bool> = first.get(7)?;
            let has_inventory: bool = first.get(8)?;
            let recorded = available == Some(true)
                && (state == "complete"
                    || (has_inventory && recorded_only(&state, diagnostic.as_deref())));
            let probes = match direction {
                GraphDirection::Callers => {
                    names.get(&(key.source_set_id.as_str(), key.language.as_str()))
                }
                GraphDirection::Callees => owners.get(&key),
            };
            let mut gaps = Vec::new();
            while let Some(row) = next {
                if row.get::<_, i64>(3)? != vid {
                    break;
                }
                tick()?;
                // The published region row is the settlement seal, including Covered input,
                // scope, exclusions and authenticated inheritance. A tuple's state alone is
                // not a seal, and only that exact native gap is discharged by it. A Rust
                // seal discharges nothing (#1793): its settlement has no inventory of the
                // uses the producer never emitted, so the query never matches one.
                if recorded
                    && probes.is_some()
                    && !row.get::<_, bool>(11)?
                    && let Some(start) = row.get::<_, Option<i64>>(9)?
                {
                    gaps.push((start, row.get(10)?));
                }
                next = rows.next()?;
            }
            let Some(probes) = probes else { continue };
            let unread = unread(diagnostic.as_deref());
            let blocker = found.remove(&key);
            let regions = if recorded && gaps.is_empty() && !unread && blocker.is_none() {
                continue;
            } else {
                ranges(recorded, length, &gaps)?
            };
            let mut document = read_region_bytes(
                &self.db,
                &self.facts,
                &mut blob,
                vid,
                length,
                &key,
                recorded,
                regions,
                include_scope.as_ref(),
            )?;
            document.unread = unread;
            document.any_at = min(
                document.any_at,
                blocker.and_then(|blocker| min(blocker.at, blocker.module)),
            );
            self.mcp_probe_any(&document, probes, &mut unmeasured)?;
        }
        for (key, blocker) in found {
            tick()?;
            self.mcp_probe_any(&blocker.document(&key, false), &[ANY], &mut unmeasured)?;
        }
        Ok(unmeasured)
    }
}

/// Where the first path or import in a document's measured macros is, or where the tokenizer
/// stopped unsure in one (#1958).
fn first_macro_path(
    db: &rusqlite::Connection,
    vid: i64,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Option<usize>> {
    let mut ranges = db.prepare_cached(
        "SELECT start_byte,end_byte FROM native_version_macro_expansions WHERE vid=?1 ORDER BY ordinal",
    )?;
    let mut ranges = ranges.query([vid])?;
    let blob = db.blob_open(
        rusqlite::MAIN_DB,
        "document_versions",
        "source_bytes",
        vid,
        true,
    )?;
    while let Some(range) = ranges.next()? {
        check()?;
        let start = usize::try_from(range.get::<_, i64>(0)?)?;
        let end = usize::try_from(range.get::<_, i64>(1)?)?;
        ensure!(
            start < end && end <= blob.len(),
            SelectedIntegrity("store_unavailable: measured macro outside its document".into())
        );
        let mut text = vec![0; end - start];
        blob.read_at_exact(&mut text, start)?;
        if let Some(at) = macro_path(&text) {
            return Ok(Some(start + at));
        }
    }
    Ok(None)
}

/// Where the measured macro call `text` first names something by a path, at its `::`, or
/// holds a `use` or `extern crate`, or where the tokenizer stopped unsure. The macro's own
/// path counts too: no reference is read from it either. Strings and comments hold no path,
/// and `::<` alone (a turbofish) is none. A single name needs no gap: its declaration or the
/// `use` that brings it in is read outside the macro.
fn macro_path(text: &[u8]) -> Option<usize> {
    let mut lexer = Lexer::new(text);
    // The two tokens before this one, as punctuation: `:` and `:`, adjacent.
    let (mut colon, mut colons) = (None, None);
    // A `use` or `extern` just before this token.
    let mut keyword: Option<(usize, &[u8])> = None;
    for (start, end, lexeme) in lexer.by_ref() {
        if lexeme == Lexeme::Comment {
            continue;
        }
        let token = &text[start..end];
        match keyword.take() {
            // `use<'a>` only lists what an `impl Trait` captures.
            Some((at, b"use")) if token != b"<" => return Some(at),
            Some((at, b"extern")) if token == b"crate" => return Some(at),
            _ => {}
        }
        match lexeme {
            Lexeme::Punct if token == b":" => {
                colons = colon
                    .filter(|&(_, before)| before == start)
                    .map(|(at, _)| at);
                colon = Some((start, end));
                continue;
            }
            // `::name`, and `::{..}` and `::*` in an import.
            Lexeme::Punct if colons.is_some() && matches!(token, b"{" | b"*") => return colons,
            Lexeme::Word if colons.is_some() && !token[0].is_ascii_digit() => return colons,
            Lexeme::Word if matches!(token, b"use" | b"extern") => keyword = Some((start, token)),
            _ => {}
        }
        (colon, colons) = (None, None);
    }
    lexer.stopped
}

impl EvidenceResponse {
    /// #1688: which of `documents` have uncovered source that could hold a file-level
    /// reference: any region #1684's reference inventory leaves unproved, or the whole
    /// document when that inventory cannot be credited (a failed or otherwise partial tuple,
    /// an unread source, no reference inventory). A JavaScript or TypeScript document whose
    /// selected evidence has an `other` gap is one too: a use that Trellis has no place for,
    /// whose target nobody knows (#1979). While an edit's evidence is pending, that evidence is
    /// read at its basis, for a document whose text is unchanged since. In a document without such
    /// a region, a path or import in a measured macro is one (#1958): measurement reads calls
    /// there, but no structural reference is taken from it. No name or call test narrows it: under
    /// re-exports and aliases a reference need not spell its destination. Rows of documents
    /// outside `documents` are read and skipped, never probed; only a sampled document's
    /// leading bytes are read, for its line.
    pub(super) fn mcp_reference_scope_gaps(
        &self,
        selected: &ReadRevision,
        producers: &str,
        documents: &[crate::native_records::DocumentKey],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<ReferenceGaps> {
        let mut gaps = ReferenceGaps::default();
        if documents.is_empty() {
            return Ok(gaps);
        }
        let wanted: BTreeSet<(&str, &str, &str)> = documents
            .iter()
            .map(|key| {
                (
                    key.source_set_id.as_str(),
                    key.language.as_str(),
                    key.path.as_str(),
                )
            })
            .collect();
        let mut statement = self.db.prepare_cached(
            "SELECT n.source_set_id,m.language,m.path,m.vid,m.coverage_state,
                    m.coverage_diagnostic,f.available,
                    EXISTS(SELECT 1 FROM native_version_capability_gaps known WHERE known.vid=m.vid),
                    g.start_byte,proof.start_byte IS NOT NULL,
                    EXISTS(SELECT 1 FROM native_version_macro_expansions e WHERE e.vid=m.vid),
                    coalesce(rp.other,rt.other,0)>0
             FROM revision_documents m
             JOIN native_revisions n ON n.id=m.revision_id
             LEFT JOIN native_version_capability_families f ON f.vid=m.vid AND f.kind='reference'
             LEFT JOIN native_version_capability_gaps g ON g.vid=m.vid AND g.kind='reference'
             LEFT JOIN json_each(?2) producer ON producer.key=m.language
             LEFT JOIN semantic_coverage c ON c.revision_id=m.revision_id AND c.producer_id=producer.value
                AND c.language=m.language AND c.path=m.path AND c.requested=1 AND c.selected=1
                AND c.state IN ('complete','partial')
             LEFT JOIN document_versions v ON v.vid=m.vid
             LEFT JOIN semantic_payloads p ON p.payload_id=c.payload_id AND p.version_id=v.id
             LEFT JOIN semantic_reference_regions proof ON proof.payload_id=p.payload_id
                AND proof.start_byte=g.start_byte AND proof.end_byte=g.end_byte
                AND m.language<>'rust'
                AND NOT EXISTS (
                    SELECT 1 FROM semantic_projection_origins o
                    WHERE o.revision_id=c.revision_id AND o.producer_id=c.producer_id
                )
                AND NOT EXISTS (
                    SELECT 1 FROM semantic_coverage_freshness cf
                    WHERE cf.revision_id=c.revision_id AND cf.tuple_id=c.tuple_id AND cf.freshness<>'fresh'
                )
             LEFT JOIN semantic_projection_origins o ON o.revision_id=m.revision_id
                AND o.producer_id=producer.value
             LEFT JOIN semantic_coverage read ON m.language IN ('javascript','typescript')
                AND read.revision_id=coalesce(o.basis_pin,m.revision_id)
                AND read.producer_id=producer.value AND read.language=m.language
                AND read.path=m.path AND read.requested=1 AND read.selected=1
                AND read.state IN ('complete','partial')
                AND (o.basis_pin IS NULL OR EXISTS(SELECT 1 FROM revision_documents old
                    WHERE old.revision_id=o.basis_pin AND old.language=m.language
                      AND old.path=m.path AND old.vid=m.vid))
             LEFT JOIN semantic_coverage_reasons rp ON rp.payload_id=read.payload_id
             LEFT JOIN semantic_coverage_reasons rt ON rt.tuple_id=read.tuple_id
             WHERE m.revision_id=?1 AND m.coverage_selected=1
               AND (m.coverage_state IN ('partial','failed') OR f.available IS NOT 1 OR g.vid IS NOT NULL
                    OR coalesce(rp.other,rt.other,0)>0
                    OR EXISTS(SELECT 1 FROM native_version_macro_expansions e WHERE e.vid=m.vid))
             ORDER BY m.path,m.language,n.source_set_id,g.start_byte,g.end_byte",
        )?;
        let mut rows = statement.query(params![selected.key, producers])?;
        let mut next = rows.next()?;
        while let Some(first) = next {
            check()?;
            let key = crate::native_records::DocumentKey {
                source_set_id: first.get(0)?,
                language: first.get(1)?,
                path: first.get(2)?,
            };
            let vid: i64 = first.get(3)?;
            let state: String = first.get(4)?;
            let diagnostic: Option<String> = first.get(5)?;
            let available: Option<bool> = first.get(6)?;
            let has_inventory: bool = first.get(7)?;
            let recorded = available == Some(true)
                && (state == "complete"
                    || (has_inventory && recorded_only(&state, diagnostic.as_deref())));
            let measured_macros: bool = first.get(10)?;
            let unplaced_use: bool = first.get(11)?;
            let mut first_gap = None;
            while let Some(row) = next {
                if row.get::<_, i64>(3)? != vid {
                    break;
                }
                check()?;
                // Only the exact native gap a published region proves is discharged (#1684),
                // and never a Rust one (#1793): the query never matches a Rust seal.
                if recorded
                    && first_gap.is_none()
                    && !row.get::<_, bool>(9)?
                    && let Some(start) = row.get::<_, Option<i64>>(8)?
                {
                    first_gap = Some(usize::try_from(start)?);
                }
                next = rows.next()?;
            }
            if !wanted.contains(&(
                key.source_set_id.as_str(),
                key.language.as_str(),
                key.path.as_str(),
            )) {
                continue;
            }
            let unread = unread(diagnostic.as_deref());
            if first_gap.is_none() && measured_macros && !unread && recorded {
                first_gap = first_macro_path(&self.db, vid, check)?;
            }
            let (at, cause) = if !unread && recorded {
                match first_gap {
                    Some(at) => (at, "opaqueMacros"),
                    None if unplaced_use => (0, "other"),
                    None => continue,
                }
            } else {
                (
                    0,
                    reference_gap_cause(&state, diagnostic.as_deref(), available),
                )
            };
            gaps.documents += 1;
            *gaps.causes.entry(cause).or_default() += 1;
            if gaps.samples.len() < SAMPLES {
                let mut lines = 0;
                if at > 0 {
                    let blob = self.db.blob_open(
                        rusqlite::MAIN_DB,
                        "document_versions",
                        "source_bytes",
                        vid,
                        true,
                    )?;
                    let mut prefix = vec![0; at];
                    blob.read_at_exact(&mut prefix, 0)?;
                    lines = prefix.iter().filter(|&&byte| byte == b'\n').count();
                }
                gaps.samples.push(ReferenceGap {
                    path: key.path.clone(),
                    line: u64::try_from(lines)? + 1,
                    cause,
                });
            }
        }
        Ok(gaps)
    }
}

impl EvidenceResponse {
    /// #1674: whether the unmeasured source of `declaration`'s own document, inside its
    /// range, could hold a call (`calls`) or any fact of its record. `coverage` is the
    /// declaration's selected closure, which carries its document's native tuple.
    pub(crate) fn mcp_unmeasured_within(
        &self,
        selected: &ReadRevision,
        declaration: &crate::native_records::Declaration,
        coverage: &[crate::native_records::Coverage],
        calls: bool,
    ) -> Result<Unmeasured> {
        let key = &declaration.document;
        let mut unmeasured = Unmeasured::default();
        let Some(tuple) = coverage.iter().find(|row| {
            row.document_path == key.path
                && row.language == key.language
                && row.source_set_id == key.source_set_id
                && row.revision_id == *declaration.revision_id
        }) else {
            return Err(self.corrupt_evidence("store_unavailable: declaration coverage absent"));
        };
        let scope = v8_native_scope_for(&self.db, key, selected)?
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: declaration scope absent"))?;
        let range = &declaration.range;
        let probe = if calls {
            Probe::CallWithin(range.start, range.end)
        } else {
            Probe::Within(range.start, range.end)
        };
        self.mcp_probe_version(&scope.version_id, tuple, probe, &mut unmeasured)?;
        Ok(unmeasured)
    }
}

impl EvidenceResponse {
    /// #1674: the documents of the admitted head (in `files`, when given) whose unmeasured
    /// source could hold a declaration whose name contains `query`, as find matches it.
    pub fn mcp_find_unmeasured(
        &self,
        query: &str,
        files: Option<&BTreeSet<String>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Unmeasured> {
        let selected = self.selected(None)?;
        let keep = |key: &crate::native_records::DocumentKey| {
            files.is_none_or(|files| files.contains(&key.path))
        };
        // W2 also matches literal substrings of syntax IDs, which hidden declarations have
        // too but source never spells: an ID-shaped query could match any unmeasured
        // declaration, so every unmeasured region counts.
        let probe = if super::symbol_trigrams::can_match_an_id(query) {
            Probe::Within(0, usize::MAX)
        } else {
            Probe::Contains(query)
        };
        let mut unmeasured = Unmeasured::default();
        self.mcp_scope_each(&selected, &keep, false, None, check, &mut |_, document| {
            self.mcp_probe_unmeasured(document, probe, &mut unmeasured)
        })?;
        Ok(unmeasured)
    }
}

/// Add `document` once when any of `probes` could match, at the earliest such place.
pub(crate) fn probe_any(
    db: &Connection,
    document: &DocumentRegions,
    probes: &[Probe<'_>],
    unmeasured: &mut Unmeasured,
) -> Result<()> {
    let Some(at) = probes
        .iter()
        .filter_map(|probe| document.first(*probe))
        .min()
    else {
        return Ok(());
    };
    unmeasured.documents += 1;
    if unmeasured.samples.len() < SAMPLES {
        let blob = db.blob_open(
            rusqlite::MAIN_DB,
            "document_versions",
            "source_bytes",
            document.vid,
            true,
        )?;
        let mut prefix = vec![0; at];
        blob.read_at_exact(&mut prefix, 0)?;
        let lines = prefix.iter().filter(|&&byte| byte == b'\n').count();
        unmeasured.samples.push(UnmeasuredPlace {
            path: document.path.clone(),
            line: u64::try_from(lines)? + 1,
        });
    }
    Ok(())
}

/// #1687: the documents whose unmeasured source could hold a call inside one of
/// `declarations`, probed in their own ranges. A call graph's callee mode probes its expanded
/// nodes; a Sequence view probes the bodies it searched.
pub(crate) fn callee_gaps<'d>(
    db: &Connection,
    facts: &facts::Facts,
    selected: &ReadRevision,
    declarations: impl IntoIterator<Item = &'d crate::native_records::Declaration>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Unmeasured> {
    let mut by_document: BTreeMap<_, Vec<Probe<'_>>> = BTreeMap::new();
    for declaration in declarations {
        by_document
            .entry((*declaration.document).clone())
            .or_default()
            .push(Probe::CallWithin(
                declaration.range.start,
                declaration.range.end,
            ));
    }
    let mut unmeasured = Unmeasured::default();
    for (key, probes) in by_document {
        check()?;
        let scope = v8_native_scope_for(db, &key, selected)?.ok_or_else(|| {
            SelectedIntegrity("store_unavailable: graph node scope absent".into())
        })?;
        let coverage = read_native_coverage_v8(db, &scope)?;
        if let Some(document) = unmeasured_regions(db, facts, &scope.version_id, &coverage)? {
            probe_any(db, &document, &probes, &mut unmeasured)?;
        }
    }
    Ok(unmeasured)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_whole_identifiers_and_other_spellings_conservatively() {
        let name = Probe::Name("read_frame");
        assert_eq!(
            first_match(b"x(read_frame(a))", "rust", true, name),
            Some(2)
        );
        assert_eq!(first_match(b"r#read_frame()", "rust", true, name), Some(2));
        assert_eq!(
            first_match(b"read_frames() pre_read_frame", "rust", true, name),
            None
        );
        // Rust: an ASCII name without a `K` has no other spelling; a non-ASCII byte is text.
        assert_eq!(first_match("é \\n".as_bytes(), "rust", true, name), None);
        // NFC maps the Kelvin sign to `K`, so it could spell a name with one.
        let kelvin = "x \u{212A}()".as_bytes();
        assert_eq!(first_match(kelvin, "rust", true, Probe::Name("K")), Some(2));
        assert_eq!(
            first_match(kelvin, "rust", true, Probe::Contains("k")),
            Some(2)
        );
        assert_eq!(
            first_match(b"KK() Kx()", "rust", true, Probe::Name("K")),
            None
        );
        // #2080: in Java, JavaScript and TypeScript only a `\u` escape can be part of a name.
        let foo = [
            Probe::Name("foo"),
            Probe::Reference("foo"),
            Probe::Contains("FOO"),
        ];
        for (language, text, at) in [
            ("typescript", r"/^\/posts(\/my)?/", None),
            ("typescript", r"'a\nb\\' + `\t${x}\``", None),
            ("typescript", r"'f\x6fo' \U0066oo", None),
            ("java", r#"String s = "a\nb";"#, None),
            // A backslash at the end of the source starts no escape.
            ("javascript", r"x \", None),
            ("javascript", r"/\// + foo()", Some(7)),
            ("typescript", r"/\// + \u0066oo()", Some(7)),
            ("javascript", r"/\// + f\u{6f}o()", Some(8)),
            ("java", r"'\n' + \uuu0066oo()", Some(7)),
            // Java's escaped backslash is a `\u` escape itself.
            ("java", r"x \u005cu0066oo", Some(2)),
            // An unknown language could have any escape.
            ("other", r"x \/", Some(2)),
        ] {
            for probe in foo {
                let found = first_match(text.as_bytes(), language, false, probe);
                assert_eq!(found, at, "{language} {text} {probe:?}");
            }
        }
        // An escaped call to a non-ASCII name is all ASCII: the escape rule still applies.
        assert_eq!(
            first_match(b"x \\u00E9()", "javascript", false, Probe::Name("\u{e9}")),
            Some(2)
        );
        // A non-ASCII separator never hides a match: U+00A0 before a JavaScript call.
        assert_eq!(
            first_match(
                "return\u{a0}Target();".as_bytes(),
                "javascript",
                false,
                Probe::Name("Target")
            ),
            Some(8)
        );
        // JavaScript `\u` escapes and Python NFKC can spell it with other bytes.
        assert_eq!(
            first_match(b"x \\u0072ead_frame()", "javascript", false, name),
            Some(2)
        );
        assert_eq!(
            first_match("ｒead_frame()".as_bytes(), "python", false, name),
            Some(0)
        );
        assert_eq!(
            first_match("é".as_bytes(), "rust", true, Probe::Name("é")),
            Some(0)
        );
    }

    /// #1958: a path or an import is found in code alone, not in a string or a comment, and a
    /// single name or a turbofish is none. Text the tokenizer can't read is a gap.
    #[test]
    fn a_path_or_import_in_a_macro_is_found_in_code_alone() {
        for (text, path) in [
            ("vec![1, 2]", None),
            ("println!(\"x\")", None),
            ("vec![f]", None),
            ("println!(\"a::b {}\", x /* a::b */) // a::b", None),
            ("vec![xs.iter().collect::<Vec<u8>>()]", None),
            ("vec![S { a: 1 }]", None),
            ("vec![{ fn g<'a>() -> impl use<'a> Sized {} }]", None),
            ("vec![{ extern \"C\" fn g() {} }]", None),
            ("vec![r#use]", None),
            ("vec![\"use a\", 'u']", None),
            ("vec![crate::a::f]", Some("::a")),
            ("format!(\"{}\", a :: f())", Some(":: f")),
            ("vec![<T>::f()]", Some("::f")),
            ("vec![x.f::<a::T>()]", Some("::T")),
            ("assert_eq!(vec![a::r#f], [])", Some("::r#f")),
            // The macro's own path, and a nested macro's, even of the standard library: no
            // reference is read from them, so they count like any other path.
            ("tracing::info!(\"x\")", Some("::info")),
            ("format!(\"{:?}\", ::std::vec![1, 2])", Some("::std")),
            ("vec![{ use super::{f}; f }]", Some("use")),
            ("vec![{ use super::*; f }]", Some("use")),
            ("vec![{ use /* a */ dep; 1 }]", Some("use")),
            ("vec![{ extern crate dep; 1 }]", Some("extern")),
            ("vec![x\"a\"]", Some("x\"a")),
        ] {
            assert_eq!(
                macro_path(text.as_bytes()),
                path.map(|path| text.find(path).unwrap()),
                "{text}"
            );
        }
    }

    /// #1958: a stored range outside its document is typed corruption, found before anything
    /// of its size is allocated, and the deadline is checked for every range.
    #[test]
    fn measured_macro_ranges_are_checked_before_they_are_read() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE native_version_macro_expansions(vid,ordinal,start_byte,end_byte);
             CREATE TABLE document_versions(vid INTEGER PRIMARY KEY,source_bytes BLOB);
             INSERT INTO document_versions VALUES(1,CAST('vec![1]; vec![2]' AS BLOB));
             INSERT INTO native_version_macro_expansions VALUES(1,0,0,7),(1,1,9,16);",
        )
        .unwrap();
        let mut checks = 0;
        let found = first_macro_path(&db, 1, &mut || {
            checks += 1;
            Ok(())
        });
        assert_eq!((found.unwrap(), checks), (None, 2));
        let late = first_macro_path(&db, 1, &mut || anyhow::bail!("deadline_exceeded: test"));
        assert_eq!(late.unwrap_err().to_string(), "deadline_exceeded: test");
        db.execute(
            "UPDATE native_version_macro_expansions SET end_byte=?1 WHERE ordinal=1",
            [i64::MAX],
        )
        .unwrap();
        let error = first_macro_path(&db, 1, &mut || Ok(())).unwrap_err();
        assert!(error.is::<SelectedIntegrity>(), "{error}");
    }

    /// #1820: a list of searched documents is read once, not once for every document.
    #[test]
    fn a_document_list_is_read_once() {
        use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;
        let fixture = PublishedFixture::new(&[("src/a.rs", "fn A() {}\n")], &[]);
        let read = fixture.store.evidence_response().unwrap();
        let plan: Vec<String> = read
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {REFERENCE_GAPS}"))
            .unwrap()
            .query_map(params!["", "{}", "[]"], |row| row.get(3))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let lists: Vec<_> = plan.iter().filter(|step| step.contains("LIST")).collect();
        assert!(!lists.is_empty(), "{plan:?}");
        assert!(
            lists.iter().all(|step| !step.contains("CORRELATED")),
            "{plan:?}"
        );
    }

    /// #1820: the list selects the rows the earlier, per-document subquery did, in the same
    /// order, whatever the list holds.
    #[test]
    fn a_document_list_selects_the_same_gaps() {
        use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;
        const LIST: &str = "(n.source_set_id,m.language,m.path) IN
                   (SELECT value->>'sourceSetId',value->>'language',value->>'path'
                    FROM json_each(?3))";
        let earlier = REFERENCE_GAPS.replace(
            LIST,
            "(m.language,m.path) IN (SELECT value->>'language',value->>'path' FROM json_each(?3)
                WHERE value->>'sourceSetId'=n.source_set_id)",
        );
        assert_ne!(earlier, REFERENCE_GAPS);
        let fixture = PublishedFixture::new(
            &[
                ("src/a.rs", "fn A() { quiet!(1); quiet!(2); }\n"),
                ("src/b.rs", "fn B() { quiet!(3); }\n"),
                ("src/c.rs", "fn C() {}\n"),
            ],
            &[],
        );
        let read = fixture.store.evidence_response().unwrap();
        let (revision, source_set): (String, String) = read
            .db
            .query_row(
                "SELECT m.revision_id,n.source_set_id FROM revision_documents m
                 JOIN native_revisions n ON n.id=m.revision_id
                 ORDER BY n.published_index_revision DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let key = |set: &str, language: &str, path: &str| serde_json::json!({"sourceSetId":set,"language":language,"path":path});
        let [a, b, c] =
            ["src/a.rs", "src/b.rs", "src/c.rs"].map(|path| key(&source_set, "rust", path));
        let missing = key(&source_set, "rust", "src/missing.rs");
        let elsewhere = key("source-set:v1:other", "rust", "src/a.rs");
        let python = key(&source_set, "python", "src/a.rs");
        for (list, gaps) in [
            (None, 3),
            (Some(vec![]), 0),
            (Some(vec![&a]), 2),
            (Some(vec![&c]), 0),
            (Some(vec![&b, &b, &a, &b]), 3),
            (Some(vec![&missing]), 0),
            (Some(vec![&missing, &b]), 1),
            (Some(vec![&elsewhere, &python]), 0),
            (Some(vec![&a, &b, &c]), 3),
        ] {
            let list = list.map(|list| serde_json::to_string(&list).unwrap());
            let rows = |sql: &str| {
                read.db
                    .prepare(sql)
                    .unwrap()
                    .query_map(params![revision, "{}", list], |row| {
                        (0..12)
                            .map(|column| row.get::<_, rusqlite::types::Value>(column))
                            .collect::<rusqlite::Result<Vec<_>>>()
                    })
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            let found = rows(REFERENCE_GAPS);
            assert_eq!(found, rows(&earlier), "{list:?}");
            let measured = found
                .iter()
                .filter(|row| row[9] != rusqlite::types::Value::Null)
                .count();
            assert_eq!(measured, gaps, "{list:?}");
        }
    }

    /// #1820: a question that runs out of time leaves what it read to the next one.
    #[test]
    fn a_retry_continues_after_a_question_ran_out_of_time() {
        use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;
        let files: Vec<(String, String)> = (0..8)
            .map(|n| {
                (
                    format!("src/m{n}.rs"),
                    format!("fn F{n}() {{ other!({n}); }}\n"),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let fixture = PublishedFixture::new(&files, &[]);
        let target = fixture
            .native
            .declarations
            .iter()
            .find(|declaration| declaration.name.as_deref() == Some("F0"))
            .unwrap()
            .syntax_id
            .clone();
        let reads = || fixture.store.probe_memo.lock().unwrap().reads();
        // Ask, running out of time once `most` more texts have been read.
        let ask = |most: usize| {
            let start = reads();
            let read = fixture.store.evidence_response().unwrap();
            let answer = read.mcp_native_incoming(&target, None, None, None, &mut || {
                anyhow::ensure!(reads() - start < most, "deadline");
                Ok(())
            });
            (answer.is_ok(), reads() - start)
        };
        let (finished, all) = ask(usize::MAX);
        assert!(finished);
        assert!(all >= 8, "{all}");
        fixture
            .store
            .probe_memo
            .lock()
            .unwrap()
            .limit(facts::MEMO_BYTES);
        let (finished, first) = ask(3);
        assert!(!finished);
        assert!((3..all).contains(&first), "{first} of {all}");
        assert_eq!(ask(usize::MAX), (true, all - first));
        assert_eq!(ask(usize::MAX), (true, 0));
    }

    /// #2139: the listed documents' identities are known afterwards, in one batch or several,
    /// a second call reads nothing, and a document that was not listed stays unknown.
    #[test]
    fn identities_of_the_listed_documents_become_known() {
        use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;
        let files = [
            ("src/a.rs", "fn a() { other!(1); }\n"),
            (
                "src/b.rs",
                "macro_rules! println { () => {} }\nfn b() { println!(); }\n",
            ),
            ("src/c.rs", "fn c() { other!(3); }\n"),
            ("src/unlisted.rs", "fn d() { other!(4); }\n"),
        ];
        let fixture = PublishedFixture::new(&files, &[]);
        let read = fixture.store.evidence_response().unwrap();
        let version = |path: &str| -> (i64, usize) {
            read.db
                .query_row(
                    "SELECT vid,byte_length FROM document_versions WHERE path=?1",
                    [path],
                    |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as usize)),
                )
                .unwrap()
        };
        let listed = ["src/a.rs", "src/b.rs", "src/c.rs"].map(version);
        // One batch, two, and one for each document. The third check is before the third
        // document while nothing is computed, or after the first document's own batch.
        for (limit, kept) in [
            (IDENTITY_BATCH_BYTES, 0),
            (listed[0].1 + listed[1].1, 0),
            (1, 1),
        ] {
            let shared = Arc::new(Mutex::new(facts::Memo::new(facts::MEMO_BYTES)));
            let checks = std::cell::Cell::new(0);
            let know = |facts: &facts::Facts| {
                checks.set(0);
                let check = || {
                    checks.set(checks.get() + 1);
                    Ok(())
                };
                know_identities(&read.db, facts, listed.into_iter(), limit, &check).unwrap();
                shared.lock().unwrap().reads()
            };
            assert_eq!(know(&facts::Facts::new(shared.clone())), 3);
            // Before and after each document, and before the last batch.
            assert_eq!(checks.get(), 7);
            let next = facts::Facts::new(shared.clone());
            assert_eq!(know(&next), 3);
            for ((vid, _), (path, text)) in listed.into_iter().zip(files) {
                let hash = content_hash(&read.db, vid).unwrap();
                let known = next.identity(&hash, || panic!("{path}")).unwrap();
                assert_eq!(*known, Identity::of(text.as_bytes()), "{path}");
            }
            let unlisted = content_hash(&read.db, version("src/unlisted.rs").0).unwrap();
            assert!(!next.knows_identity(&unlisted));

            // Out of time at the third check: what was computed is kept.
            let shared = Arc::new(Mutex::new(facts::Memo::new(facts::MEMO_BYTES)));
            let checks = std::cell::Cell::new(0);
            let late = || {
                checks.set(checks.get() + 1);
                anyhow::ensure!(checks.get() < 3, "deadline");
                Ok(())
            };
            let first = facts::Facts::new(shared.clone());
            let ended = know_identities(&read.db, &first, listed.into_iter(), limit, &late);
            assert!(ended.is_err());
            assert_eq!(shared.lock().unwrap().reads(), kept);
            let next = facts::Facts::new(shared.clone());
            let hash = content_hash(&read.db, listed[0].0).unwrap();
            assert_eq!(next.knows_identity(&hash), kept == 1);
        }
    }

    /// The diagnostic this module keys recorded-only gaps on is the one native extraction
    /// writes for a document whose only gaps are opaque token trees.
    #[test]
    fn recorded_only_diagnostic_is_the_extractors() {
        use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;
        let fixture = PublishedFixture::new(&[("src/a.rs", "fn A() { quiet!(1); }\n")], &[]);
        let read = fixture.store.evidence_response().unwrap();
        let diagnostic: Option<String> = read
            .db
            .query_row(
                "SELECT coverage_diagnostic FROM revision_documents WHERE path='src/a.rs'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(diagnostic.as_deref(), Some(OPAQUE_ONLY_DIAGNOSTIC));
    }

    #[test]
    fn calls_need_a_parenthesis_only_in_opaque_rust_gaps() {
        let probe = Probe::CallWithin(0, 10);
        assert_eq!(first_match(b"#[test]", "rust", true, probe), None);
        assert_eq!(first_match(b"[a, f(1)]", "rust", true, probe), Some(5));
        assert_eq!(
            first_match(b"a tagged`x`", "javascript", false, probe),
            Some(0)
        );
        assert_eq!(
            first_match(b"oPen", "rust", true, Probe::Contains("OPEN")),
            Some(0)
        );
    }

    /// One opaque Rust region spanning `text`.
    fn opaque(text: &str) -> DocumentRegions {
        regions(&[(0, text)])
    }

    /// A Rust document's opaque regions, each at its start.
    fn regions(regions: &[(usize, &str)]) -> DocumentRegions {
        DocumentRegions {
            vid: 0,
            unread: false,
            path: "src/a.rs".into(),
            language: "rust".into(),
            rust_opaque: true,
            regions: rust_regions(
                regions
                    .iter()
                    .map(|(start, text)| (*start, text.as_bytes().to_vec()))
                    .collect(),
                "src/a.rs",
                &Identity::of(
                    regions
                        .iter()
                        .map(|(_, text)| *text)
                        .collect::<Vec<_>>()
                        .join("\n")
                        .as_bytes(),
                ),
            ),
            any_at: None,
            whole: None,
            searched: true,
            called_at: None,
            module_at: None,
        }
    }

    /// `Some(offset of needle in text)`, so expectations need no counting.
    fn at(text: &str, needle: &str) -> Option<usize> {
        Some(text.find(needle).unwrap())
    }

    /// #1795: each document's cause, as the classifier reads it, and its unverified `OUT_DIR`
    /// include apart from the cause. `Some` exactly when [`DocumentRegions::first`] matches.
    #[test]
    fn the_classifier_names_each_documents_cause() {
        use Cause::*;
        let shape = r#"let _ = include!(concat!(env!("OUT_DIR"), "/piece.inc"));"#;
        let cases: Vec<(String, Option<Cause>, bool)> = vec![
            (
                "let _ = relay!(\"read failed\");".into(),
                Some(MacroText),
                false,
            ),
            (
                "let _ = relay!(\"open_store\");".into(),
                Some(Literal),
                false,
            ),
            (
                "let _ = relay!(\"op\\x65n_store\");".into(),
                Some(Literal),
                false,
            ),
            ("relay! { open_store }".into(), Some(Name), false),
            (
                "relay! { use crate::store::open_store as open; }".into(),
                Some(Alias),
                false,
            ),
            ("invoke!(include)".into(), Some(Include), false),
            (
                "let _ = include!(concat!(\"a\", \"b\"));".into(),
                Some(Include),
                false,
            ),
            (
                "concat_idents!(open_, store)()".into(),
                Some(MacroText),
                false,
            ),
            (
                "paste! { [<open _store>]() }".into(),
                Some(MacroText),
                false,
            ),
            ("let _ = assert_eq!(1, 1);".into(), None, false),
            (shape.into(), Some(UnverifiedInclude), true),
            // #1788 C3: an item-level include could bind in its own document, so it is not
            // the proved built-in there.
            (
                r#"include!(concat!(env!("OUT_DIR"), "/piece.inc"));"#.into(),
                Some(Include),
                false,
            ),
            // Mixed: a literal wins the histogram, and the include is still disclosed.
            (
                format!("{shape} let _ = helper::relay!(\"open_store\");"),
                Some(Literal),
                true,
            ),
            // Mixed with a blocker: `include` wins, and the include is still disclosed.
            (
                format!("{shape} let _ = include!(concat!(\"a\", \"b\"));"),
                Some(Include),
                true,
            ),
        ];
        let mut cases = cases;
        // Not the shape: each is an `include`.
        for text in [
            r#"let _ = include!(concat!(env!("OUT_DIR"), "/../src/piece.inc"));"#,
            r#"let _ = include!(concat!(env!("OUT_DIR"), "/./piece.inc"));"#,
            r#"let _ = include!(concat!(env!("OUT_DIR"), "//piece.inc"));"#,
            r#"let _ = include!(concat!(env!("OUT_DIR"), "/pie\x63e.inc"));"#,
            r#"let _ = include!(helper::concat!(env!("OUT_DIR"), "/piece.inc"));"#,
            r#"let _ = include!(concat!(helper::env!("OUT_DIR"), "/piece.inc"));"#,
            r#"let _ = relay!(include!(concat!(env!("OUT_DIR"), "/piece.inc")));"#,
            r#"let _ = include!(concat!(env!("CARGO_MANIFEST_DIR"), "/piece.inc"));"#,
            "other!(x);\ninclude!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\"));",
        ] {
            cases.push((text.into(), Some(Include), false));
        }
        for (text, cause, unverified) in &cases {
            let document = opaque(text);
            let class = document.classify("open_store");
            assert_eq!(class.map(|class| class.cause), *cause, "{text}");
            assert_eq!(
                class.is_some_and(|class| class.unverified.is_some()),
                *unverified,
                "{text}"
            );
            assert_eq!(
                class.is_some(),
                document.first(Probe::Name("open_store")).is_some(),
                "{text}"
            );
        }
        // A shadowing `env!` proves no built-in shape.
        let shadowed = regions(&[
            (0, "macro_rules! env { ($s:literal) => { $s }; }"),
            (100, shape),
        ]);
        assert_eq!(
            shadowed.classify("open_store").map(|class| class.cause),
            Some(Include)
        );
        // An unread document is `unread`; a whole-document gap's spelling is `name`.
        let mut unread = opaque("let _ = 1;");
        unread.unread = true;
        assert_eq!(unread.classify("x").map(|class| class.cause), Some(Unread));
        let whole = DocumentRegions {
            vid: 0,
            unread: false,
            path: "src/a.rs".into(),
            language: "rust".into(),
            rust_opaque: false,
            regions: vec![Region {
                start: 0,
                bytes: b"// open_store\nfn c( {\n".to_vec(),
                masks: None,
            }],
            any_at: None,
            whole: None,
            searched: true,
            called_at: None,
            module_at: None,
        };
        let class = whole.classify("open_store").unwrap();
        assert_eq!((class.cause, class.region), (Name, "document"));
    }

    /// #1795, Prime's #1810 control: a `${concat(…)}` in a document the pinned grammar recovers
    /// from (so unmeasured whole) builds a name no text search finds. The classifier, the name
    /// probe and the reference probe all count it, as `macroText`.
    #[test]
    fn a_recovered_documents_metavariable_expression_holds_any_name() {
        // `capture_partial_files_tests` checks that the pinned grammar recovers on it.
        let text = "macro_rules! build { () => { crate::defs::${concat(open_, store)}() }; }\n";
        let whole = whole(text);
        let text_at = at(text, "${");
        let class = whole.classify("open_store").unwrap();
        assert_eq!((class.cause, class.region), (Cause::MacroText, "document"));
        assert_eq!(whole.first(Probe::Name("open_store")), text_at);
        assert_eq!(whole.first(Probe::Reference("open_store")), text_at);
        // A recorded region holding the same expression is `macroText` at it too.
        let region = opaque(text);
        assert_eq!(
            region
                .classify("open_store")
                .map(|class| (class.cause, class.at)),
            Some((Cause::MacroText, text.find("${").unwrap()))
        );
    }

    /// A Rust document unmeasured whole (parser recovery), as [`read_region_bytes`] reads it.
    fn whole(text: &str) -> DocumentRegions {
        DocumentRegions {
            vid: 0,
            unread: false,
            path: "src/a.rs".into(),
            language: "rust".into(),
            rust_opaque: false,
            regions: vec![Region {
                start: 0,
                bytes: text.as_bytes().to_vec(),
                masks: None,
            }],
            any_at: None,
            whole: Some(whole_region(
                text.as_bytes(),
                "src/a.rs",
                &Identity::of(text.as_bytes()),
            )),
            searched: true,
            called_at: None,
            module_at: None,
        }
    }

    /// #1795, Prime's second #1810 controls: a document read whole after parser recovery and
    /// the same bytes read as a recorded region get the same cause and the same independent
    /// `OUT_DIR` disclosure. The comment-separated `$ x` makes the pinned grammar recover.
    #[test]
    fn whole_and_recorded_scans_agree_on_cause_and_disclosure() {
        use Cause::*;
        let pass = "macro_rules! pass { ($x:tt) => { $ /*c*/ x }; }\n";
        for (body, cause, unverified) in [
            (
                "pub fn f() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\")); }\n",
                UnverifiedInclude,
                true,
            ),
            (
                "pub fn f() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\")); let _ = relay!(\"x\"); }\n",
                UnverifiedInclude,
                true,
            ),
            (
                "pub fn f() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\")); let _ = include!(\"x.rs\"); }\n",
                Include,
                true,
            ),
            (
                "pub fn g() { paste! { [<open _store>]() }; }\n",
                MacroText,
                false,
            ),
            (
                "pub fn g() { concat_idents!(open_, store)(); }\n",
                MacroText,
                false,
            ),
        ] {
            let text = format!("{pass}{body}");
            for document in [whole(&text), opaque(&text)] {
                let class = document.classify("open_store").unwrap();
                assert_eq!(
                    (class.cause, class.unverified.is_some()),
                    (cause, unverified),
                    "{text}"
                );
                assert!(document.first(Probe::Name("open_store")).is_some());
            }
        }
    }

    /// #1795, Prime's second #1810 control: only a literal that is not raw has escapes; Rust
    /// decodes none in `r"…"`, `r#"…"#`, `br"…"` or `br#"…"#`.
    #[test]
    fn raw_literals_are_read_verbatim() {
        for (literal, cause) in [
            (r#""op\x65n_store""#, Cause::Literal),
            (r#"b"op\x65n_store""#, Cause::Literal),
            (r#"r"op\x65n_store""#, Cause::MacroText),
            (r##"r#"op\x65n_store"#"##, Cause::MacroText),
            (r#"br"op\x65n_store""#, Cause::MacroText),
            (r##"br#"op\x65n_store"#"##, Cause::MacroText),
            (r##"r#"open_store"#"##, Cause::Literal),
        ] {
            let text = format!("let _ = relay!({literal});");
            assert_eq!(
                opaque(&text)
                    .classify("open_store")
                    .map(|class| class.cause),
                Some(cause),
                "{text}"
            );
        }
    }

    /// #1795, Prime's #1810 control: a spelling of the name in code is `name`, though a kept
    /// literal spells it earlier, as written or in another spelling (a Kelvin sign for `K`).
    #[test]
    fn a_code_spelling_wins_over_an_earlier_literal() {
        for text in [
            "let _ = relay!(\"\u{212A}elvin\", \u{212A}elvin());",
            "let _ = relay!(\"Kelvin\", \u{212A}elvin());",
            "let _ = relay!(\"\u{212A}elvin\", Kelvin());",
            "let _ = relay!(\"Kelvin\", Kelvin());",
        ] {
            let class = opaque(text).classify("Kelvin").unwrap();
            assert_eq!(class.cause, Cause::Name, "{text}");
            assert!(class.at > text.find('"').unwrap() + 1, "{text}");
        }
        // The literal alone is `literal`.
        assert_eq!(
            opaque("let _ = relay!(\"\u{212A}elvin\");")
                .classify("Kelvin")
                .map(|class| class.cause),
            Some(Cause::Literal)
        );
    }

    /// #1795: classifying a region is linear in its kept literals and name places, however
    /// many literals spell the name (Prime measured the earlier walk as quadratic).
    #[test]
    fn classification_is_linear_in_repeated_literals() {
        for count in [2_000, 8_000] {
            let text = format!(
                "let _ = relay!({}open_store);",
                "\"open_store\", ".repeat(count)
            );
            let document = opaque(&text);
            let mut steps = 0;
            let class = document.classify_counted("open_store", &mut steps).unwrap();
            assert_eq!(class.cause, Cause::Name);
            // One step per kept literal, and one for the code place.
            assert_eq!(steps, count + 1);
        }
    }

    /// #1795: the region a candidate is reported in, from the gap's leading tokens.
    #[test]
    fn a_regions_kind_is_read_from_its_leading_tokens() {
        assert_eq!(region_kind(b"#[cfg(x)]"), "attribute");
        assert_eq!(region_kind(b"macro_rules! m { () => {} }"), "macroRules");
        assert_eq!(region_kind(b"\"{open_store}\""), "format");
        assert_eq!(region_kind(b"relay!(x)"), "macro");
    }

    /// #1795: a cause blocks exactly when it keeps the answer `partial`, and removing a gap
    /// document never turns a `textual` set of causes `partial`.
    #[test]
    fn textual_is_monotone_in_its_gap_documents() {
        let causes = [
            Cause::Unread,
            Cause::Include,
            Cause::Alias,
            Cause::Name,
            Cause::Bounds,
            Cause::Literal,
            Cause::UnverifiedInclude,
            Cause::Included,
            Cause::MacroText,
        ];
        assert_eq!(
            causes.map(Cause::code),
            CAUSES,
            "the codes are in rank order"
        );
        let textual = |set: u32| {
            let mut textual = Textual::default();
            for (index, cause) in causes.iter().enumerate() {
                if set & (1 << index) != 0 {
                    textual.causes.insert(cause.code(), 1);
                }
            }
            textual.clear()
        };
        for cause in causes {
            let index = causes.iter().position(|c| *c == cause).unwrap();
            assert_eq!(textual(1 << index), !cause.blocks(), "{cause:?}");
        }
        for set in 0..(1_u32 << causes.len()) {
            for removed in 0..causes.len() {
                if textual(set) {
                    assert!(textual(set & !(1 << removed)), "{set:b} {removed}");
                }
            }
        }
    }

    /// #1795: the unverified `OUT_DIR` shape, exactly.
    #[test]
    fn only_the_plain_out_dir_shape_is_unverified_output() {
        let shape = |text: &str| out_dir_include(text.as_bytes(), 0);
        assert!(shape(r#"include!(concat!(env!("OUT_DIR"), "/piece.inc"))"#));
        assert!(shape(
            r#"include! { concat!( env!( "OUT_DIR" , ) , "/a/b.rs" , ) , }"#
        ));
        for text in [
            r#"include!(concat!(env!("OUT_DIR"), "piece.inc"))"#,
            r#"include!(concat!(env!("OUT_DIR"), "/a/../b.rs"))"#,
            r#"include!(concat!(env!("OUT_DIR"), "/a/"))"#,
            r#"include!(concat!(env!("OUT_DIR"), r"/a.rs"))"#,
            r#"include!(concat!(env!("OUT_DIR"), "/a.rs", "/b.rs"))"#,
            r#"include!(concat!(env!("OUT_DIRS"), "/a.rs"))"#,
            r#"include!(concat![env!("OUT_DIR"), "/a.rs"])"#,
            r#"include!("/a.rs")"#,
        ] {
            assert!(!shape(text), "{text}");
        }
    }

    /// #1802: tokens that could invoke `include!` with text this reader never captured make
    /// the region hold any name, though they spell neither the name nor a literal. An
    /// expression named `include` inside a proved list macro's tokens does not.
    #[test]
    fn include_capable_tokens_could_hold_any_name() {
        for (text, needle) in [
            // Prime's compiled control, both halves.
            ("invoke!(include)", "include"),
            (
                "macro_rules! invoke { ($m:ident) => { $m!(stringify!(piece)) }; }",
                "m!",
            ),
            ("facade::include!(stringify!(piece))", "facade"),
            (
                "macro_rules! fwd { () => { $crate::include!(\"p\") }; }",
                "include",
            ),
            ("relay! { r#include }", "r#include"),
        ] {
            assert_eq!(
                opaque(text).first(Probe::Name("target")),
                at(text, needle),
                "{text}"
            );
            assert_eq!(
                opaque(text).first(Probe::Reference("target")),
                at(text, needle),
                "{text}"
            );
        }
        for text in [
            "assert_eq!(include, 1)",
            "vec![include, 2]",
            "json!({\"include\": 1})",
            "#[cfg(include)]",
        ] {
            assert_eq!(opaque(text).first(Probe::Name("target")), None, "{text}");
        }
    }

    /// #1802 (Prime at `c6f9a370`): a metavariable in macro-name position is a signal however
    /// it is spelled: with comments between `$` and its name (line, block and nested block),
    /// and with a keyword as its name, which is never the `!` operator after `$`. Each
    /// definition is probed alone, so no invocation text can mask a miss.
    #[test]
    fn a_metavariable_macro_name_is_a_signal_in_every_spelling() {
        for (definition, needle) in [
            (
                "macro_rules! i { ($m:ident) => { $m!(stringify!(piece)) }; }",
                "m!(",
            ),
            (
                "macro_rules! i { ($m:ident) => { $ /* comment */ m!(stringify!(piece)) }; }",
                "m!(",
            ),
            (
                "macro_rules! i { ($m:ident) => { $ /* a /* nested */ b */ m ! (stringify!(piece)) }; }",
                "m ! (",
            ),
            (
                "macro_rules! i { ($m:ident) => { $ // comment\n m!(stringify!(piece)) }; }",
                "m!(",
            ),
            (
                "macro_rules! i { ($if:ident, $args:tt) => { $if ! $args }; }",
                "if ! $args",
            ),
            (
                "macro_rules! i { ($match:ident) => { $match!(stringify!(piece)) }; }",
                "match!(",
            ),
            (
                "macro_rules! i { ($loop:ident, $a:tt) => { $loop ! $a }; }",
                "loop ! $a",
            ),
            (
                "macro_rules! i { ($fn:ident) => { $ /* c */ fn![stringify!(piece)] }; }",
                "fn![",
            ),
            (
                "macro_rules! i { ($while:ident) => { $while!{ stringify!(piece) } }; }",
                "while!{",
            ),
        ] {
            assert_eq!(
                opaque(definition).first(Probe::Name("open_store")),
                at(definition, needle),
                "{definition}"
            );
            assert_eq!(
                opaque(definition).first(Probe::Reference("open_store")),
                at(definition, needle),
                "{definition}"
            );
        }
        // Prime at `5a3c197a`: a Unicode lifetime before the forwarder is a lifetime, so the
        // scan reads on to the forwarder, as it does after an ASCII one.
        for lifetime in ["a", "\u{3b1}"] {
            let text = format!(
                "pub fn helper<'{lifetime}>(_: &'{lifetime} ()) {{}}\nmacro_rules! i {{ ($m:ident) => {{ $ /* c */ m!(stringify!(piece)) }}; }}"
            );
            assert_eq!(
                opaque(&text).first(Probe::Name("open_store")),
                at(&text, "m!("),
                "{text}"
            );
        }
        // Past a token boundary the scan cannot read, the region holds any name.
        let text = "let _ = relay!(1); x\"y\"; let _ = 2;";
        assert_eq!(
            opaque(text).first(Probe::Name("open_store")),
            at(text, "x\"")
        );
        // A bare keyword before `!` stays the operator, and a comment alone keeps no `$`.
        for text in [
            "let _ = vec![if !x { 1 } else { 2 }];",
            "macro_rules! i { ($x:expr) => { if !$x { 1 } else { 2 } }; }",
            "macro_rules! i { ($x:expr) => { $x /* c */ + m!(1) }; }",
        ] {
            assert_eq!(
                opaque(text).first(Probe::Name("open_store")),
                None,
                "{text}"
            );
        }
    }

    /// #1802: a built-in `include!` inside another macro's tokens or a `macro_rules!` body
    /// resolves from wherever the macro is invoked, so its literal is never looked up; a direct
    /// one is.
    #[test]
    fn only_a_direct_include_is_looked_up() {
        let looked_up = |text: &str| {
            opaque(text)
                .regions
                .into_iter()
                .flat_map(|region| region.masks.unwrap().includes)
                .any(|(_, include)| matches!(include, Include::Path { .. }))
        };
        // #1788 C3: an `include!` in statement position could bind, so these are expressions.
        assert!(looked_up("let _ = include!(\"piece.rs\");"));
        assert!(looked_up("let _ = include!(\"../piece.rs\");"));
        for text in [
            "macro_rules! relay { () => { include!(\"piece.rs\") }; }",
            "let _ = vec![include!(\"piece.rs\")];",
            "let _ = relay! { include!(\"piece.rs\") };",
        ] {
            assert!(!looked_up(text), "{text}");
            assert!(
                opaque(text).first(Probe::Name("target")).is_some(),
                "{text}"
            );
        }
    }

    /// #1802: a rename of the built-in `include` lets another document invoke it with no
    /// literal and no `include` token of its own, so it is found wherever it is written,
    /// outside comments and literals.
    #[test]
    fn an_include_rename_is_found_where_it_is_written() {
        for (text, needle) in [
            ("pub use std::include as inc;\npub fn f() {}\n", "include"),
            ("use core::{line, include as i};", "include"),
            ("use std::r#include as inc;", "r#include"),
            ("use std::include /* why */ as inc;", "include"),
            ("relay! { use std::include as _; }", "include"),
        ] {
            assert_eq!(include_rename(text.as_bytes()), at(text, needle), "{text}");
        }
        for text in [
            "// use std::include as inc;\n",
            "const S: &str = \"include as inc\";",
            "use std::include;\nuse std::include_str as s;\n",
            "let include = 1; let x = include;",
        ] {
            assert_eq!(include_rename(text.as_bytes()), None, "{text}");
        }
        // Past a token boundary the scan cannot read, any `include` counts there.
        let text = "fn f() { x\"y\" }\nuse std::include;\n";
        assert_eq!(
            include_rename(text.as_bytes()),
            Some(text.find('{').unwrap() + 1)
        );
        assert_eq!(include_rename(b"fn f() { x\"y\" }\n"), None);
    }

    /// #1738: in a known macro, string literals (so format strings) and comments cannot hold a
    /// call. These are the issue's spurious gap samples.
    #[test]
    fn a_call_probe_skips_literals_and_comments_in_known_macros() {
        let call = |text: &str, name| opaque(text).first(Probe::Name(name));
        // A format string gap (tests/daemon/cli.rs:2855) is one literal region.
        let format = r#""{name}: prior selected source: {source_at}""#;
        assert_eq!(call(format, "source_at"), None);
        assert_eq!(call(format, "name"), None);
        assert_eq!(call(r#""driver: build scripts: {error}""#, "error"), None);
        let json = r#"json!({"displayName":"open_for_tests","kind":"function"})"#;
        assert_eq!(call(json, "open_for_tests"), None);
        assert_eq!(call(json, "displayName"), None);
        for text in [
            r#"include_str!("build/extractor_inputs.rs")"#,
            r#"env!("open_for_tests")"#,
            r##"println!(r#"open_for_tests()"#)"##,
            r#"std::println!(br"open_for_tests", b"open_for_tests", c"open_for_tests")"#,
            r#"assert_eq!(x, "escaped \" open_for_tests", 'o')"#,
            r#"tracing::info!(target: "open_for_tests", "{}", vec!["open_for_tests"])"#,
            r#"serde_json::json!(["open_for_tests"]) ::std::format!("open_for_tests")"#,
            r#"rusqlite::params!["open_for_tests"]"#,
            "other!(// open_for_tests()\n1)",
            "other!(/* outer /* open_for_tests() */ still open_for_tests() */ 1)",
            "/// open_for_tests()\nconst A: u8 = 1;",
            r#"#[doc = "open_for_tests"]"#,
            r#"#[serde(rename = "open")]"#,
        ] {
            assert_eq!(call(text, "open_for_tests"), None, "{text}");
        }
        // A Kelvin sign in a literal spells nothing.
        assert_eq!(call("format!(\"\u{212A}\")", "K"), None);
        let text = "format!(\"\u{212A}\", \u{212A}())";
        assert_eq!(call(text, "K"), at(text, "\u{212A}()"));
    }

    /// #1738: any other macro may emit any call, forward a literal to `include!` or
    /// concatenate it into an identifier: a string literal it holds could hold any name, and a
    /// listed name is known only unqualified and not shadowed, or qualified by its own crate.
    #[test]
    fn literals_in_other_or_shadowed_macros_could_hold_any_name() {
        let any = |text: &str| opaque(text).first(Probe::Name("unrelated"));
        for text in [
            r#"invoke!("target")"#,
            r#"crate::invoke![r"target"]"#,
            r#"invoke!(format!("target"))"#,
            r#"format!("{}", invoke!("target"))"#,
            r#"json!({"a": invoke!{"target"}})"#,
            r#"helper::json! { "piece.inc" }"#,
            r#"helper::params! { "piece.inc" }"#,
            r#"relay! { "code parts/piece.inc" }"#,
            r#"$crate::format!("x")"#,
        ] {
            assert!(any(text).is_some(), "{text}");
        }
        // A `macro_rules!` with a listed name anywhere in the document shadows it there.
        let shadowed = |definition| regions(&[(0, definition), (100, r#"json!("x")"#)]);
        assert_eq!(
            shadowed("macro_rules! json { ($s:literal) => { $s }; }")
                .first(Probe::Name("unrelated")),
            Some(106)
        );
        assert_eq!(
            shadowed("macro_rules! other { ($s:literal) => { $s }; }")
                .first(Probe::Name("unrelated")),
            None
        );
        // A shadowed format macro the document invokes makes a lone format string code too.
        let format = regions(&[
            (0, "macro_rules! r#format { ($s:literal) => { $s }; }"),
            (100, r#""{x}""#),
            (150, "format!(x)"),
        ]);
        assert_eq!(format.first(Probe::Name("unrelated")), Some(100));
        let format = regions(&[(0, "macro_rules! dbg2 { () => {}; }"), (100, r#""{x}""#)]);
        assert_eq!(format.first(Probe::Name("unrelated")), None);
    }

    /// #1738: a real call in an opaque token tree still matches, including after literals the
    /// scan must close correctly, and anything the scan cannot close stays code.
    #[test]
    fn a_call_probe_still_matches_calls_in_token_trees() {
        let call = |text: &str| opaque(text).first(Probe::Name("foo"));
        for text in [
            "vec![foo()]",
            "assert_eq!(foo(), 1)",
            r#"format!("{x}", foo())"#,
            // A character literal holding a quote opens no string; a lifetime opens none.
            r#"format!('"', foo())"#,
            r#"format!(b'"', '\'', '\u{22}', foo())"#,
            "format!(&'a x, foo(), \"y\")",
            "format!('label: loop { foo() })",
            // A raw string closes only at its own hashes; a raw identifier is code.
            r###"format!(r#"a"b"#, foo())"###,
            "format!(r#foo())",
        ] {
            assert_eq!(call(text), at(text, "foo"), "{text}");
        }
        // Unterminated: the rest stays code, and (#1802) the region holds any name from where
        // the scan stopped, since an include-capable construct could be in the unread rest.
        for text in [
            r#"format!("open foo()"#,
            "format!(/* foo()",
            r##"format!(r#"foo()"##,
        ] {
            assert_eq!(call(text), Some("format!(".len()), "{text}");
        }
        // Outgoing calls: a `(` outside skipped literals and comments, or any user macro,
        // which may emit a call with neither (`relay! { target }`).
        let within = |text: &str| opaque(text).first(Probe::CallWithin(0, text.len()));
        assert_eq!(within(r#"#[doc = "see f()"]"#), None);
        assert_eq!(within(r#""calls f() {x}""#), None);
        assert_eq!(within("json![/* f() */ 1]"), None);
        let text = r#"json!["(", f(1)]"#;
        assert_eq!(within(text), at(text, "(1)"));
        for text in [r#"other!["(", 1]"#, "other![x]", "relay! { target }"] {
            assert_eq!(within(text), Some(0), "{text}");
        }
        let text = r#"json![1, helper::json! { "x" }]"#;
        assert_eq!(within(text), at(text, "helper"));
        // Find and whole-record probes still read the region's own bytes.
        let text = r#"json!("open_for_tests")"#;
        assert_eq!(
            opaque(text).first(Probe::Contains("FOR_TESTS")),
            at(text, "for_tests")
        );
        assert_eq!(opaque(text).first(Probe::Within(0, 3)), Some(0));
    }

    /// #1738: a reference probe skips comments and literal text in known macros, but a format
    /// placeholder may capture a `const` or `static` by name (`{NAME}`, `{:NAME$}`), so it
    /// still matches there. A non-raw literal is judged by its decoded value.
    #[test]
    fn a_reference_probe_keeps_format_placeholders() {
        let reference = |text: &str, name| opaque(text).first(Probe::Reference(name));
        let format = r#""{name}: prior selected source: {source_at}""#;
        assert_eq!(reference(format, "source_at"), at(format, "{source_at"));
        assert_eq!(reference(format, "name"), at(format, "{name"));
        assert_eq!(reference(format, "prior"), None);
        let text = r#""{x:>WIDTH$.PREC$}""#;
        assert_eq!(reference(text, "WIDTH"), at(text, "{x"));
        assert_eq!(reference(text, "PREC"), at(text, "{x"));
        let text = r##"r#"{LIMIT}"#"##;
        assert_eq!(reference(text, "LIMIT"), at(text, "{LIMIT"));
        let text = r#"format!("{LIMIT", 1)"#;
        assert_eq!(reference(text, "LIMIT"), at(text, "{LIMIT"));
        // Escaped braces are text.
        assert_eq!(reference(r#""{{LIMIT}} {}""#, "LIMIT"), None);
        // A non-raw literal is judged by its decoded value, written from its text's start.
        assert_eq!(reference(r#""\u{7b}LIMIT}""#, "LIMIT"), Some(1));
        assert_eq!(reference(r#""\x7bLIMIT}""#, "LIMIT"), Some(1));
        assert_eq!(
            reference(r#""{\x4cIMIT} \u{7B}\u{7b}x}""#, "LIMIT"),
            Some(1)
        );
        assert_eq!(reference(r#""\x7b\x7bLIMIT}}""#, "LIMIT"), None);
        // A match inside a placeholder is reported at its `{`, whatever line continuations
        // come before or inside it.
        let text = "\"abc\\\n        {LIMIT} and \\\n {OTHER}\"";
        assert_eq!(reference(text, "LIMIT"), at(text, "{LIMIT"));
        assert_eq!(reference(text, "OTHER"), at(text, "{OTHER"));
        let text = "\"{:\\\n    \\\n    LIMIT$}\"";
        assert_eq!(reference(text, "LIMIT"), at(text, "{"));
        assert_eq!(reference(r#"r"\x7bLIMIT}""#, "LIMIT"), None);
        // An escape that does not decode keeps the literal's text.
        let text = r#""\q LIMIT""#;
        assert_eq!(reference(text, "LIMIT"), at(text, "LIMIT"));
        // Text, comments and character literals hold no reference.
        for text in [
            r#"include_str!("LIMIT.rs")"#,
            r#"json!({"displayName":"LIMIT"})"#,
            "other!(/* {LIMIT} */ 1)",
            "other!(// {LIMIT}\n1)",
        ] {
            assert_eq!(reference(text, "LIMIT"), None, "{text}");
        }
        let text = "other!(LIMIT)";
        assert_eq!(reference(text, "LIMIT"), at(text, "LIMIT"));
        let text = r#"other!("anything")"#;
        assert_eq!(reference(text, "LIMIT"), at(text, "\""));
    }

    /// #1738: the built-in `include!` compiles another file in place, so a region that invokes
    /// it could hold any call or reference, whatever its literal says. `include_str!` and
    /// `include_bytes!` bring in data; any other `include!` is a user macro.
    #[test]
    fn an_include_could_hold_any_site() {
        // #1788 C3: an `include!` in item or statement position could bind in its document,
        // which then proves no `include!`; here it is an expression.
        for text in [
            r#"let _ = include!("generated.inc")"#,
            r#"json![1, ::core::include!("generated.inc")]"#,
            r#"json![std :: include ! ("generated.inc")]"#,
            r#"json![r#include!("generated.inc")]"#,
            "json![/* c */ include /* c */ ! (\"generated.inc\")]",
        ] {
            let include = text.rfind("include").unwrap();
            let document = opaque(text);
            assert_eq!(
                document.first(Probe::Name("target")),
                Some(include),
                "{text}"
            );
            assert_eq!(
                document.first(Probe::Reference("target")),
                Some(include),
                "{text}"
            );
            assert_eq!(
                document.first(Probe::CallWithin(0, text.len())),
                Some(include),
                "{text}"
            );
            // Outside the declaration's range, it holds none of its calls.
            assert_eq!(
                document.first(Probe::CallWithin(0, include)),
                None,
                "{text}"
            );
        }
        for text in [
            r#"json!(include_str!("target.rs"), include_bytes!("target.rs"))"#,
            r#"json!("include!(\"target.rs\")") // include!("x")"#,
            r#"json!(included, "target.inc", include)"#,
        ] {
            assert_eq!(opaque(text).first(Probe::Name("target")), None, "{text}");
        }
        // A qualified or shadowed `include!` is a user macro: its literal could hold any name,
        // and (#1802) so could the macro itself, from its first token.
        let text = r#"helper::include!("generated.inc")"#;
        assert_eq!(opaque(text).first(Probe::Name("target")), Some(0));
        let shadowed = regions(&[
            (0, "macro_rules! include { ($f:literal) => {}; }"),
            (100, r#"include!("a.rs")"#),
        ]);
        assert_eq!(shadowed.first(Probe::Name("target")), Some(100));
    }

    /// #1738: an `include!` is looked up only when its whole argument is one plain literal
    /// whose path only descends from the including document's directory: rustc resolves `..`
    /// through the file system, where a symbolic link may lead elsewhere.
    #[test]
    fn an_include_resolves_only_a_plain_descending_literal() {
        let literal = |text: &str| {
            let code = text.as_bytes();
            include_literal(code, text.find("include").unwrap())
                .map(|(from, to)| code[from..to].to_vec())
        };
        assert_eq!(literal(r#"include!("a.rs")"#), Some(b"a.rs".to_vec()));
        assert_eq!(
            literal(r##"include! { r#"a.rs"# , }"##),
            Some(b"a.rs".to_vec())
        );
        assert_eq!(literal(r#"include ! [ "a.rs" ]"#), Some(b"a.rs".to_vec()));
        for text in [
            r#"include!(concat!(env!("OUT_DIR"), "/x.rs"))"#,
            r#"include!("a\x2frs")"#,
            r#"include!("a.rs" "b")"#,
            r#"include!("a.rs"]"#,
            r#"include!(PATH)"#,
            r#"include!("a.rs"#,
        ] {
            assert_eq!(literal(text), None, "{text}");
        }
        let path = |document, literal: &str| include_path(document, literal.as_bytes());
        let named = |path: &str, parent| Some((path.to_string(), parent));
        assert_eq!(
            path("build.rs", "build/extractor_inputs.rs"),
            named("build/extractor_inputs.rs", false)
        );
        assert_eq!(path("src/a.rs", "./b/c.rs"), named("src/b/c.rs", false));
        // #1802: leading `..` segments step out of the document's real directory, no higher
        // than the checkout root.
        assert_eq!(
            path("src/a.rs", "../build/extractor_inputs.rs"),
            named("build/extractor_inputs.rs", true)
        );
        assert_eq!(path("src/x/a.rs", "./../../b.rs"), named("b.rs", true));
        for literal in [
            "../../b.rs",
            "link/../piece.rs",
            "./b/../c.rs",
            "/etc/x.rs",
            "",
            "C:\\x.rs",
            "a\\b.rs",
        ] {
            assert_eq!(path("src/a.rs", literal), None, "{literal}");
        }
    }

    /// #1738: a user macro may forward any string literal it holds to `include!`, so that
    /// literal could hold any name; a character literal cannot name a file.
    #[test]
    fn a_string_literal_in_another_macro_could_hold_any_name() {
        for text in [
            r#"pass!("piece.inc")"#,
            r#"pass! { "gen/piece" }"#,
            r#"pass! { "code parts/piece.inc" }"#,
            r#"pass!("piece")"#,
        ] {
            let document = opaque(text);
            assert_eq!(
                document.first(Probe::Name("target")),
                at(text, "\""),
                "{text}"
            );
            assert_eq!(
                document.first(Probe::Reference("target")),
                at(text, "\""),
                "{text}"
            );
        }
        for text in [
            "pass!('c')",
            r#"json!("piece.inc")"#,
            r#"include_str!("piece.inc")"#,
        ] {
            assert_eq!(opaque(text).first(Probe::Name("target")), None, "{text}");
        }
    }

    /// #1738: the document's own `macro_rules!` stays a user macro: it may emit any call, from
    /// an identifier or with none in its arguments.
    #[test]
    fn a_documents_own_macro_stays_untrusted() {
        for (definition, call) in [
            (
                "macro_rules! relay { ($f:ident) => { $f() }; }",
                "relay! { target }",
            ),
            (
                "macro_rules! relay { ($x:literal) => { target() + $x }; }",
                "relay! { 1 }",
            ),
            (
                "macro_rules! check { ($c:expr, $($m:tt)+) => { if !$c { panic!($($m)+) } }; }",
                r#"check![x, "message"]"#,
            ),
        ] {
            let document = regions(&[(0, definition), (200, call)]);
            assert_eq!(
                document.first(Probe::CallWithin(200, 300)),
                Some(200),
                "{definition}"
            );
        }
    }

    /// #1738: a list name the document defines, imports from outside the known crates, or
    /// renames loses its place on the list there.
    #[test]
    fn a_document_that_defines_or_imports_a_list_name_does_not_trust_it() {
        let untrusted = |text: &str| {
            Identity::of(text.as_bytes())
                .untrusted
                .into_iter()
                .map(|name| String::from_utf8(name).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(untrusted("use crate::util::{json, Thing};"), ["json"]);
        assert_eq!(untrusted("macro_rules! vec { () => {}; }"), ["vec"]);
        assert_eq!(untrusted("macro_rules! include { () => {}; }"), ["include"]);
        assert_eq!(untrusted("use helpers::include;"), ["include"]);
        for text in [
            "use serde_json::json;",
            "use ::log::{info, warn};",
            "pub use tracing::{debug, error};",
            "use anyhow::{bail, Context};",
            "use rusqlite::{params, named_params};",
            "#[macro_use]\nextern crate log;",
            "use crate::util::Thing;",
            "macro_rules! relay { () => {}; }",
        ] {
            assert!(untrusted(text).is_empty(), "{text}");
        }
        assert_eq!(
            untrusted("#[macro_use]\nextern crate helpers;").len(),
            LITERAL_MACROS.len() + 1
        );
        // Rebinding a known crate's name, or renaming anything to a listed or crate name,
        // proves nothing in the document, qualified or not.
        for text in [
            "#[macro_use] mod macros;\nuse pass as json;\n",
            "use std::format as info;",
            "mod serde_json { pub(crate) use helper::relay as json; }",
            "use helper as serde_json;",
            "mod std { pub(crate) use helper::redirect as include; }",
            "mod core;",
            "use crate::shims::serde_json;",
            "extern crate helper as log;",
        ] {
            let identity = Identity::of(text.as_bytes());
            assert!(identity.poisoned && !identity.clean(), "{text}");
        }
        for text in [
            "use serde_json;",
            "mod model;",
            "let x = y as u8;",
            "use core::{mem, fmt::{self, Write as W}};",
            "use anyhow::{Context, Result, anyhow, bail};\nuse clap::Parser as _;",
            "",
        ] {
            assert!(Identity::of(text.as_bytes()).clean(), "{text}");
        }
        // Each leaf of a `use` tree is judged by its own root.
        assert!(Identity::of(b"use {core::mem, helper::serde_json};").poisoned);
        let grouped = Identity::of(b"use {core::mem, helper::json};");
        assert!(!grouped.poisoned && !grouped.clean());
        assert!(grouped.untrusted.contains(b"json".as_slice()));
        // An item this reader cannot read whole proves nothing.
        let long = format!("use helper::{{{}serde_json}};", "a, ".repeat(1500));
        assert!(Identity::of(long.as_bytes()).poisoned);
        assert!(Identity::of(b"use helper::{a b};").poisoned);
        assert!(Identity::of(b"#[macro_use]\nfn f() {}").poisoned);
        let leaf = |path: &[&str], alias: Option<&str>| UseLeaf {
            path: path
                .iter()
                .map(|segment| segment.as_bytes().to_vec())
                .collect(),
            alias: alias.map(|alias| alias.as_bytes().to_vec()),
        };
        assert_eq!(
            use_leaves(b" ::a::{b, c::{self, d as e}, r#f, *}"),
            Some(vec![
                leaf(&["a", "b"], None),
                leaf(&["a", "c"], None),
                leaf(&["a", "c", "d"], Some("e")),
                leaf(&["a", "f"], None),
                leaf(&["a", "*"], None),
            ])
        );
        for item in [b"a::".as_slice(), b"a::{b", b"a as", b"{a}}", b"a b"] {
            assert_eq!(use_leaves(item), None, "{item:?}");
        }
        let poisoned = regions(&[
            (0, "mod serde_json { }"),
            (100, r#"serde_json::json! { "target.inc" }"#),
            (200, r#"std::include!("target.rs")"#),
        ]);
        assert_eq!(
            poisoned.first(Probe::Name("unrelated")),
            Some(100 + r#"serde_json::json! { "#.len())
        );
        assert_eq!(poisoned.first(Probe::CallWithin(100, 150)), Some(100));
        assert_eq!(poisoned.first(Probe::CallWithin(200, 300)), Some(200));
        // Comments are not imports, and a module segment is not an imported item.
        assert!(
            untrusted("//! fails the use (#1) of `error`\nuse serde_json::{Value, json};")
                .is_empty()
        );
        assert!(untrusted("use crate::error::Error;").is_empty());
        // An imported function takes the name off the list, but a lone format string is
        // code only where the document invokes that name as a macro.
        let imported = Identity::of(b"use api_error::{ApiError, error};\nfn f() {}");
        assert!(imported.untrusted.contains(b"error".as_slice()));
        assert!(!imported.format_untrusted);
        assert!(Identity::of(b"use api_error::error;\nfn f() { error!(\"x\"); }").format_untrusted);
        // In such a document, the name is a user macro.
        let document = "use pass as json;\npub fn caller() { json! { \"target.inc\" } }";
        let gap = "json! { \"target.inc\" }";
        let start = document.find(gap).unwrap();
        let regions = DocumentRegions {
            vid: 0,
            unread: false,
            path: "src/lib.rs".into(),
            language: "rust".into(),
            rust_opaque: true,
            regions: rust_regions(
                vec![(start, gap.as_bytes().to_vec())],
                "src/lib.rs",
                &Identity::of(document.as_bytes()),
            ),
            any_at: None,
            whole: None,
            searched: true,
            called_at: None,
            module_at: None,
        };
        let literal = Some(start + gap.find('"').unwrap());
        assert_eq!(regions.first(Probe::Name("target")), literal);
        assert_eq!(regions.first(Probe::Name("other")), literal);
        assert_eq!(
            regions.first(Probe::CallWithin(0, document.len())),
            Some(start)
        );
    }

    /// #1738: `${concat(…)}` and `concat_idents!` build identifiers from literals, so a
    /// document whose regions use either keeps every literal as code, in all its regions.
    #[test]
    fn a_document_that_concatenates_identifiers_keeps_its_literals() {
        let invocation = r#"json!("target")"#;
        assert_eq!(opaque(invocation).first(Probe::Name("unrelated")), None);
        for definition in [
            "macro_rules! invoke { ($name:literal) => { ${concat(prefix_, $name)}() }; }",
            "macro_rules! invoke { ($name:ident) => { $ { concat ($name, _x) }() }; }",
            "json!(concat_idents!(a, b))",
        ] {
            let document = regions(&[(0, definition), (200, invocation)]);
            // #1795: the identifier-building region itself also holds any name, at its
            // builder (`macroText`), so it is the first place; the invocation's literal is kept
            // too.
            let builder = ["concat_idents", "${", "$ {"]
                .iter()
                .find_map(|builder| definition.find(builder));
            assert_eq!(
                document.first(Probe::Name("target")),
                builder,
                "{definition}"
            );
            assert_eq!(
                regions(&[(200, invocation)]).first(Probe::Name("target")),
                None,
                "{definition}"
            );
            assert!(
                document.regions[1]
                    .masks
                    .as_ref()
                    .unwrap()
                    .code_string
                    .is_some(),
                "{definition}"
            );
        }
        // Text that only mentions it does not count.
        let document = regions(&[
            (0, r#"json!("${concat(x)}", concat(1))"#),
            (200, invocation),
        ]);
        assert_eq!(document.first(Probe::Name("unrelated")), None);
    }

    /// #1738: wherever the scan cannot be sure of a token boundary it stops, and the rest of
    /// the region stays code. A format argument's name is always code: a bare `format!` may be
    /// a user macro that calls it.
    #[test]
    fn an_uncertain_token_boundary_leaves_the_rest_as_code() {
        let both = |text: &str, name| {
            let document = opaque(text);
            (
                document.first(Probe::Name(name)).is_some(),
                document.first(Probe::Reference(name)).is_some(),
            )
        };
        for text in [
            // A raw identifier directly before an escaped literal (valid Rust 2024).
            r#"json!(r#r"first\"inside" first_target(), "tail")"#,
            // Any other word directly before a quote, ASCII or not.
            r#"json!(x"first\"inside" first_target(), "tail")"#,
            "json!(\u{e9}\"first\\\"inside\" first_target(), \"tail\")",
            // A quote that is neither a character literal nor an ASCII lifetime.
            r#"json!(' "', first_target(), "tail")"#,
            "json!('\u{e9}x \"a\\\" first_target(), \"tail\")",
            r#"json!('\q', "a\" first_target(), "tail")"#,
        ] {
            assert_eq!(both(text, "first_target"), (true, true), "{text}");
        }
        // A long `\u{…}` escape with underscores is one character literal; the scan goes on.
        let text = r#"json!('\u{0_0_0_0_0_0_2_2}', "first_target", first_target())"#;
        assert_eq!(
            opaque(text).first(Probe::Name("first_target")),
            at(text, "first_target()")
        );
        assert_eq!(
            opaque(r#"json!('\u{0_0_2_2}', "first_target")"#).first(Probe::Name("first_target")),
            None
        );
        // A raw identifier and a raw lifetime are code, and the scan goes on after them.
        assert_eq!(
            opaque(r#"json!(r#match, 'r#a, "first_target")"#).first(Probe::Name("first_target")),
            None
        );
        assert_eq!(
            opaque("second_target").first(Probe::Name("second_target")),
            Some(0)
        );
    }

    /// #1793: a Rust gap's region seal earns no reference credit, however it was stored.
    /// rust-analyzer emits nothing for the implicit capture in `format_args!("{Present}")`,
    /// so settlement seals a literal that still holds a reference. It emits nothing for the
    /// unresolved `Present` in `keep!(Present)` either; in this capture the invocation's
    /// unrecovered `keep` name blocks that seal. The test then stores a seal for every
    /// reference gap of the document, as a settlement that recovered every name would, or an
    /// index published before #1793. Both regions, and the document, stay uncovered for the
    /// range, directional and file-level reads, and the row recovered from
    /// `keep!(crate::provider::Present)` is still returned.
    #[cfg(feature = "test-support")]
    #[test]
    fn rust_gap_seals_earn_no_reference_credit() {
        use crate::{
            call_selection::GraphDirection::{Callees, Callers},
            native_records::Range,
            store::mcp_read::{
                McpReferenceScope,
                producer_reference_tests::{ReferenceFixture, UNEMITTED_TEXT},
            },
        };
        const UNRESOLVED: &str = "keep!(Present)";
        const CAPTURE: &str = "\"{Present}\"";
        let fixture = ReferenceFixture::unemitted();
        let span = |needle: &str| {
            let start = UNEMITTED_TEXT.find(needle).unwrap();
            Range {
                start,
                end: start + needle.len(),
            }
        };
        let sealed = |pin, needle| {
            fixture
                .store
                .producer_reference_evidence_for_tests(pin, "rust-analyzer")
                .unwrap()
                .regions
                .iter()
                .any(|region| region.range == span(needle))
        };
        let uncovered = |pin, label: &str| {
            for needle in [UNRESOLVED, CAPTURE] {
                let range = span(needle);
                let within = fixture
                    .relation(
                        pin,
                        Callees,
                        &[&fixture.module],
                        &McpReferenceScope {
                            range: Some(&range),
                            ..Default::default()
                        },
                    )
                    .unmeasured;
                assert_eq!(within.documents, 1, "{label}: {needle}");
                let line = UNEMITTED_TEXT[..range.start].lines().count();
                assert_eq!(
                    within.samples,
                    [UnmeasuredPlace {
                        path: "src/lib.rs".into(),
                        line: u64::try_from(line).unwrap()
                    }],
                    "{label}: {needle}"
                );
            }
            // The admitted row stays visible while its document still counts.
            let incoming = fixture.relation(
                pin,
                Callers,
                &[&fixture.target],
                &McpReferenceScope::default(),
            );
            assert_eq!(incoming.unmeasured.documents, 1, "{label}");
            let [row] = incoming.groups[0].as_slice() else {
                panic!(
                    "{label}: expected the one emitted reference: {:?}",
                    incoming.groups
                );
            };
            let qualified = span("keep!(crate::provider::Present)");
            assert_eq!(
                &UNEMITTED_TEXT[row.fact.range.start..row.fact.range.end],
                "Present",
                "{label}"
            );
            assert!(
                qualified.start <= row.fact.range.start && row.fact.range.end <= qualified.end,
                "{label}"
            );
            let gaps = fixture
                .store
                .evidence_response()
                .unwrap()
                .architecture_reference_gaps(
                    pin,
                    &[(*fixture.target.document).clone()],
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(gaps.documents, 1, "{label}");
            assert_eq!(
                gaps.causes,
                BTreeMap::from([("opaqueMacros", 1)]),
                "{label}"
            );
        };

        assert!(sealed(fixture.pin, CAPTURE), "settlement seals the literal");
        assert!(
            !sealed(fixture.pin, UNRESOLVED),
            "the `keep` name blocks it"
        );
        uncovered(fixture.pin, "published");
        // The read, not the publication, withholds the credit, so any stored seal row, one
        // published before #1793 or one a delta carried forward, discharges nothing either.
        // Seal every reference gap of the document, so only the Rust guard in each read can
        // keep it uncovered: with credit, all three reads would count nothing.
        let capture = span(CAPTURE);
        fixture.edit(&format!(
            "INSERT INTO semantic_reference_regions
             SELECT r.payload_id,g.start_byte,g.end_byte,
                 json_set(r.body,'$.range.start',g.start_byte,'$.range.end',g.end_byte)
             FROM native_version_capability_gaps g
             JOIN document_versions v ON v.vid=g.vid AND v.path='src/lib.rs'
             JOIN semantic_reference_regions r ON r.start_byte={} AND r.end_byte={}
             WHERE g.kind='reference' AND NOT EXISTS (
                 SELECT 1 FROM semantic_reference_regions e
                 WHERE e.payload_id=r.payload_id AND e.start_byte=g.start_byte
                     AND e.end_byte=g.end_byte)",
            capture.start, capture.end,
        ));
        let db = Connection::open(fixture.store.index_db_path_for_tests()).unwrap();
        let unsealed: i64 = db
            .query_row(
                "SELECT count(*) FROM native_version_capability_gaps g
                 JOIN document_versions v ON v.vid=g.vid AND v.path='src/lib.rs'
                 WHERE g.kind='reference' AND NOT EXISTS (
                     SELECT 1 FROM semantic_reference_regions r
                     WHERE r.start_byte=g.start_byte AND r.end_byte=g.end_byte)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unsealed, 0, "every reference gap is sealed");
        assert!(sealed(fixture.pin, UNRESOLVED));
        uncovered(fixture.pin, "every gap sealed");

        // The withdrawal is Rust's alone: relabelled as another language, the same document's
        // seals discharge every region, for the range and the file-level reads alike.
        // The relabel leaves rows that name the old language; only the reads matter here.
        fixture.edit(
            "PRAGMA foreign_keys=OFF;
             UPDATE revision_documents SET language='python' WHERE path='src/lib.rs';
             UPDATE semantic_coverage SET language='python' WHERE path='src/lib.rs';
             UPDATE semantic_producer_languages SET language='python' WHERE language='rust';",
        );
        let python = crate::native_records::DocumentKey {
            language: "python".into(),
            ..(*fixture.module.document).clone()
        };
        let mut module = fixture.module.clone();
        module.document = std::sync::Arc::new(python.clone());
        for needle in [UNRESOLVED, CAPTURE] {
            let within = fixture.relation(
                fixture.pin,
                Callees,
                &[&module],
                &McpReferenceScope {
                    range: Some(&span(needle)),
                    ..Default::default()
                },
            );
            assert_eq!(within.unmeasured.documents, 0, "{needle}");
        }
        let gaps = fixture
            .store
            .evidence_response()
            .unwrap()
            .architecture_reference_gaps(fixture.pin, &[python], &mut || Ok(()))
            .unwrap();
        assert_eq!(gaps.documents, 0);
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn reference_coverage_uses_the_same_selected_regions_for_single_and_grouped_probes() {
        use crate::{
            call_selection::GraphDirection::{Callees, Callers},
            store::mcp_read::{McpReferenceScope, producer_reference_tests::ReferenceFixture},
        };
        let fixture = ReferenceFixture::split();
        let sources = BTreeSet::from([(*fixture.caller.document).clone()]);
        let scope = McpReferenceScope {
            documents: Some(&sources),
            ..Default::default()
        };
        let published = fixture
            .store
            .producer_reference_evidence_for_tests(fixture.pin, "rust-analyzer")
            .unwrap();
        // Settlement still seals the zero-use macro definition region, but a Rust seal earns
        // no reference credit (#1793): the selected pin counts what the native one does.
        let [covered] = published.regions.as_slice() else {
            panic!("expected only the zero-use macro definition region to be sealed");
        };
        let within = |pin, range| {
            fixture
                .relation(
                    pin,
                    Callees,
                    &[&fixture.module],
                    &McpReferenceScope {
                        range: Some(range),
                        ..Default::default()
                    },
                )
                .unmeasured
        };
        let counts = |pin, direction, subjects: &[&crate::native_records::Declaration]| {
            fixture
                .relation(pin, direction, subjects, &scope)
                .unmeasured
        };
        let expr = fixture.endpoint("expr");
        let absent = fixture.endpoint("absent");
        let before = counts(fixture.native_pin, Callers, &[&expr]);
        assert_eq!(before.documents, 1);
        assert_eq!(counts(fixture.native_pin, Callers, &[&absent]).documents, 0);
        assert_eq!(
            counts(fixture.native_pin, Callers, &[&absent, &expr]),
            before
        );
        assert_eq!(counts(fixture.pin, Callers, &[&expr]), before);
        assert_eq!(counts(fixture.pin, Callers, &[&absent, &expr]), before);
        assert_eq!(
            counts(fixture.native_pin, Callers, &[&fixture.target]).documents,
            1
        );
        assert_eq!(
            counts(fixture.pin, Callers, &[&fixture.target]).documents,
            1,
            "the recovered use shares its region with an independent skip"
        );
        assert_eq!(within(fixture.native_pin, &covered.range).documents, 1);
        assert_eq!(within(fixture.pin, &covered.range).documents, 1);

        // A reference-only region with no settlement seal. Its name could matter to
        // `caller` but not `target`, while the enclosing owner's outgoing probe has no
        // name or parenthesis requirement.
        let name = fixture.caller.name_range.as_ref().unwrap();
        fixture.edit(&format!(
            "INSERT INTO native_version_capability_gaps(vid,kind,ordinal,start_byte,end_byte,diagnostic)
             SELECT vid,'reference',1000,{},{},'synthetic unproved reference region'
             FROM document_versions WHERE path='src/lib.rs'",
            name.start, name.end,
        ));
        let target = counts(fixture.pin, Callers, &[&fixture.target]);
        let caller = counts(fixture.pin, Callers, &[&fixture.caller]);
        assert_eq!(
            target.documents, 1,
            "the invocation still has a reference-relevant skip"
        );
        assert_eq!(caller.documents, 1);
        let grouped = counts(fixture.pin, Callers, &[&fixture.target, &fixture.caller]);
        assert_eq!(grouped.documents, 1, "each document counts only once");
        assert_eq!(grouped.samples, caller.samples, "the earliest match wins");
        assert_eq!(within(fixture.pin, name).documents, 1);
        assert_eq!(within(fixture.pin, &covered.range).documents, 1);

        fixture.edit("UPDATE semantic_coverage_freshness SET freshness='possiblyStale'");
        assert_eq!(within(fixture.pin, &covered.range).documents, 1);
        assert_eq!(counts(fixture.pin, Callers, &[&expr]).documents, 1);
        assert_eq!(counts(fixture.pin, Callers, &[&absent, &expr]), before);
        assert_eq!(
            counts(fixture.pin, Callers, &[&fixture.target]).documents,
            1
        );
        assert_eq!(
            counts(fixture.pin, Callers, &[&fixture.target, &fixture.caller]).documents,
            1
        );

        // Removing just the reference family gaps does not remove the independent native
        // call inventory. Conversely, an unknown family falls back to the whole document.
        fixture.edit("DELETE FROM native_version_capability_gaps WHERE kind='reference'");
        assert_eq!(
            counts(fixture.pin, Callers, &[&fixture.target, &fixture.caller]).documents,
            0
        );
        fixture.edit("DELETE FROM native_version_capability_families WHERE kind='reference'");
        assert_eq!(
            counts(fixture.pin, Callers, &[&fixture.target]).documents,
            1
        );
        assert_eq!(
            counts(fixture.pin, Callees, &[&fixture.caller]).documents,
            1
        );
        assert_eq!(counts(fixture.pin, Callers, &[&absent]).documents, 0);
        // The unread diagnostic stands for absent bytes, not the spelling in the stored
        // placeholder. Even a name the available bytes did not contain may occur.
        fixture.edit(&format!(
            "UPDATE revision_documents SET coverage_diagnostic='{}' WHERE path='src/lib.rs'",
            crate::skipped_source::Skip::NotUtf8.diagnostic(),
        ));
        let unread = counts(fixture.pin, Callers, &[&absent]);
        assert_eq!(unread.documents, 1);
        assert_eq!(
            unread.samples,
            [UnmeasuredPlace {
                path: "src/lib.rs".into(),
                line: 1
            }]
        );
        assert_eq!(counts(fixture.pin, Callers, &[&absent, &expr]), unread);
        assert_eq!(within(fixture.pin, &covered.range), unread);
    }
}
