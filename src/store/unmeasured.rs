//! #1674: the source a selected native tuple left unmeasured, and whether it could hold a site
//! of one answer. Everything comes from the admitted snapshot: the tuple's coverage state and
//! diagnostic, its stored gap ranges, and the document's captured bytes. Nothing is
//! re-measured, and a document is read only when its tuple is partial or failed.
use super::*;

/// How many unmeasured places one answer names (`completeness.gaps`).
pub const SAMPLES: usize = 3;

/// The documents of an answer's scope whose unmeasured source could hold one of its sites.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unmeasured {
    pub documents: u64,
    /// The first [`SAMPLES`] of them, in the order they were added, each with the line of
    /// its first such place.
    pub samples: Vec<UnmeasuredPlace>,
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

/// #1688: every reference gap cause code, closed.
pub const REFERENCE_GAP_CAUSES: [&str; 11] = [
    "opaqueMacros",
    "syntaxError",
    "walkBounds",
    "parseBudget",
    "evidenceBudget",
    "oversized",
    "notUtf8",
    "nonRegular",
    "extractionFailed",
    "noReferenceInventory",
    "other",
];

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
    /// A declaration whose name contains this text, ignoring ASCII case (find).
    Contains(&'a str),
    /// Any call inside the byte range (outgoing calls, callee graphs).
    CallWithin(usize, usize),
    /// Anything inside the byte range (one declaration's own record).
    Within(usize, usize),
}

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
/// (NFKC folds many characters to ASCII); a backslash in Java, JavaScript and TypeScript
/// (`\u` escapes); in Rust (NFC) the Kelvin sign for a name with a `K`. `fold` also lets a
/// lowercase `k` count, for the case-insensitive find probe.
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
    let byte = text
        .iter()
        .position(|&byte| (non_ascii && byte >= 0x80) || (escape && byte == b'\\'));
    min(
        byte,
        kelvin.then(|| occurrences(text, KELVIN).next()).flatten(),
    )
}

/// The first offset in `text` where `probe` could match, conservatively.
fn first_match(text: &[u8], language: &str, rust_opaque: bool, probe: Probe<'_>) -> Option<usize> {
    match probe {
        Probe::Name(name) => {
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
        // A Rust call always has a `(`; an unmeasured region of another kind could hide any.
        Probe::CallWithin(..) if rust_opaque => text.iter().position(|&byte| byte == b'('),
        Probe::CallWithin(..) | Probe::Within(..) => (!text.is_empty()).then_some(0),
    }
}

/// Every offset where `needle` (not empty) starts in `text`: a scan for its first byte, then
/// a comparison only where that byte occurs.
fn occurrences<'t>(text: &'t [u8], needle: &'t [u8]) -> impl Iterator<Item = usize> + 't {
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
    /// Absolute start and bytes of each merged region.
    regions: Vec<(usize, Vec<u8>)>,
}

impl DocumentRegions {
    /// The first byte offset where `probe` could match, conservatively.
    fn first(&self, probe: Probe<'_>) -> Option<usize> {
        if self.unread {
            return Some(0);
        }
        self.regions.iter().find_map(|(start, bytes)| {
            let (from, to) = match probe {
                Probe::CallWithin(a, b) | Probe::Within(a, b) => {
                    (a.max(*start), b.min(start + bytes.len()))
                }
                Probe::Name(_) | Probe::Contains(_) => (*start, start + bytes.len()),
            };
            (from < to)
                .then(|| &bytes[from - start..to - start])
                .and_then(|text| first_match(text, &self.language, self.rust_opaque, probe))
                .map(|offset| from + offset)
        })
    }
}

impl EvidenceResponse {
    /// [`unmeasured_regions`] over this response's snapshot.
    pub(crate) fn mcp_unmeasured_regions(
        &self,
        version_id: &str,
        coverage: &crate::native_records::Coverage,
    ) -> Result<Option<DocumentRegions>> {
        unmeasured_regions(&self.db, version_id, coverage)
    }
}

/// The unmeasured source of the selected document version `version_id`, whose selected
/// native tuple is `coverage` (already read and checked by the caller), or `None` when it
/// measured everything. Only the regions' own bytes are read.
pub(crate) fn unmeasured_regions(
    db: &Connection,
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
    let mut blob = None;
    let mut regions = read_regions(
        db,
        &mut blob,
        vid,
        usize::try_from(length)?,
        &coverage.document_path,
        &coverage.language,
        recorded,
        &gaps,
    )?;
    regions.unread = unread(coverage.diagnostic.as_deref());
    Ok(Some(regions))
}

/// Read one document's regions through `blob`, reopened on its row: the regions' own bytes.
#[allow(clippy::too_many_arguments)]
fn read_regions<'b>(
    db: &'b Connection,
    blob: &mut Option<rusqlite::blob::Blob<'b>>,
    vid: i64,
    length: usize,
    path: &str,
    language: &str,
    recorded: bool,
    gaps: &[(i64, i64)],
) -> Result<DocumentRegions> {
    let ranges = ranges(recorded, length, gaps)?;
    read_region_bytes(db, blob, vid, length, path, language, recorded, ranges)
}

#[allow(clippy::too_many_arguments)]
fn read_region_bytes<'b>(
    db: &'b Connection,
    blob: &mut Option<rusqlite::blob::Blob<'b>>,
    vid: i64,
    length: usize,
    path: &str,
    language: &str,
    recorded: bool,
    ranges: Vec<(usize, usize)>,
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
    let regions = ranges
        .into_iter()
        .map(|(start, end)| {
            let mut bytes = vec![0; end - start];
            handle.read_at_exact(&mut bytes, start)?;
            Ok((start, bytes))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(DocumentRegions {
        vid,
        unread: false,
        path: path.to_owned(),
        language: language.to_owned(),
        rust_opaque: language == "rust" && recorded,
        regions,
    })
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
    /// document's source is held. `check` runs every [`CHECK_ROWS`] grouped rows and before
    /// each document, so the call's deadline bounds all of it.
    pub(crate) fn mcp_scope_each(
        &self,
        selected: &ReadRevision,
        keep: &dyn Fn(&crate::native_records::DocumentKey) -> bool,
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
        let mut blob = None;
        for (key, vid, length, recorded, unread) in documents {
            check()?;
            let mut document_gaps = gaps.remove(&vid).unwrap_or_default();
            document_gaps.sort_unstable();
            let mut regions = read_regions(
                &self.db,
                &mut blob,
                vid,
                length,
                &key.path,
                &key.language,
                recorded,
                &document_gaps,
            )?;
            regions.unread = unread;
            visit(&key, &regions)?;
        }
        Ok(())
    }
}

impl EvidenceResponse {
    /// Probe the union of reference-relevant documents for the subjects actually retained
    /// by the display. A single subject uses exactly the same inventory and proof read.
    pub(super) fn mcp_reference_unmeasured(
        &self,
        selected: &ReadRevision,
        producers: &str,
        direction: crate::graph_query::GraphDirection,
        subjects: &[&crate::native_records::Declaration],
        scope: &super::mcp_read::McpReferenceScope<'_>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Unmeasured> {
        use crate::{graph_query::GraphDirection, native_records::DeclarationRole};
        let mut names = BTreeMap::<_, Vec<_>>::new();
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        for subject in subjects {
            check()?;
            match direction {
                GraphDirection::Callers => {
                    if let Some(name) = subject.lookup_key.as_deref() {
                        names
                            .entry((
                                subject.document.source_set_id.as_str(),
                                subject.document.language.as_str(),
                            ))
                            .or_default()
                            .push(Probe::Name(name));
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
        let mut statement = self.db.prepare_cached(
            "SELECT n.source_set_id,m.language,m.path,m.vid,v.byte_length,m.coverage_state,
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
               AND (?3 IS NULL OR (m.language,m.path) IN
                   (SELECT value->>'language',value->>'path' FROM json_each(?3)
                    WHERE value->>'sourceSetId'=n.source_set_id))
             ORDER BY m.path,m.language,g.start_byte,g.end_byte",
        )?;
        let mut rows = statement.query(params![selected.key, producers, candidates])?;
        let mut next = rows.next()?;
        let mut blob = None;
        while let Some(first) = next {
            check()?;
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
                check()?;
                // The published region row is the settlement seal, including Covered input,
                // scope, exclusions and authenticated inheritance. A tuple's state alone is
                // not a seal, and only that exact native gap is discharged by it.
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
            let regions = if recorded && gaps.is_empty() && !unread {
                continue;
            } else {
                ranges(recorded, length, &gaps)?
            };
            let mut document = read_region_bytes(
                &self.db,
                &mut blob,
                vid,
                length,
                &key.path,
                &key.language,
                recorded,
                regions,
            )?;
            document.unread = unread;
            self.mcp_probe_any(&document, probes, &mut unmeasured)?;
        }
        Ok(unmeasured)
    }
}

impl EvidenceResponse {
    /// #1688: which of `documents` have uncovered source that could hold a file-level
    /// reference: any region #1684's reference inventory leaves unproved, or the whole
    /// document when that inventory cannot be credited (a failed or otherwise partial tuple,
    /// an unread source, no reference inventory). No name or call test narrows it: under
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
                    g.start_byte,proof.start_byte IS NOT NULL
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
            let mut first_gap = None;
            while let Some(row) = next {
                if row.get::<_, i64>(3)? != vid {
                    break;
                }
                check()?;
                // Only the exact native gap a published region proves is discharged (#1684).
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
            let (at, cause) = if !unread && recorded {
                match first_gap {
                    Some(at) => (at, "opaqueMacros"),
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
        self.mcp_scope_each(&selected, &keep, check, &mut |_, document| {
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
        if let Some(document) = unmeasured_regions(db, &scope.version_id, &coverage)? {
            probe_any(db, &document, &probes, &mut unmeasured)?;
        }
    }
    Ok(unmeasured)
}

impl EvidenceResponse {
    /// #1674: the documents whose unmeasured source could hold a site of a node the graph
    /// expanded: the nodes whose relation it searched below the requested depth (#1701), never
    /// a node at the depth bound, whose sites would lie past it, or one a deadline left
    /// unsearched. Callee mode probes each node's own range for a call; caller mode probes the
    /// node's searched scope (its source set and language) for a call spelled with its name.
    /// Each document counts once, however many nodes it could hold a site of.
    pub fn mcp_graph_unmeasured(
        &self,
        result: &crate::graph_query::GraphResult,
        pin: IndexPin,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Unmeasured> {
        use crate::graph_query::GraphDirection;
        let selected = self.selected(Some(pin))?;
        let searched: BTreeSet<&str> = result.expanded.iter().map(String::as_str).collect();
        let expanded = result
            .nodes
            .iter()
            .map(|node| &node.declaration)
            .filter(|declaration| searched.contains(declaration.syntax_id.as_str()));
        let mut unmeasured = Unmeasured::default();
        match result.request.direction {
            GraphDirection::Callees => {
                unmeasured = callee_gaps(&self.db, &selected, expanded, check)?;
            }
            GraphDirection::Callers => {
                let mut by_scope: BTreeMap<(String, String), Vec<Probe<'_>>> = BTreeMap::new();
                for declaration in expanded {
                    if let Some(name) = declaration.lookup_key.as_deref() {
                        by_scope
                            .entry((
                                declaration.document.source_set_id.clone(),
                                declaration.document.language.clone(),
                            ))
                            .or_default()
                            .push(Probe::Name(name));
                    }
                }
                // The graph admits callers only in the `app` filter's files (#851), so only
                // their unmeasured source could hide one.
                let app = result.request.app_paths.as_deref();
                let keep = |key: &crate::native_records::DocumentKey| {
                    by_scope.contains_key(&(key.source_set_id.clone(), key.language.clone()))
                        && app.is_none_or(|files| files.contains(&key.path))
                };
                self.mcp_scope_each(&selected, &keep, check, &mut |key, document| {
                    let probes = &by_scope[&(key.source_set_id.clone(), key.language.clone())];
                    self.mcp_probe_any(document, probes, &mut unmeasured)
                })?;
            }
        }
        Ok(unmeasured)
    }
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

    #[cfg(feature = "test-support")]
    #[test]
    fn reference_coverage_uses_the_same_selected_regions_for_single_and_grouped_probes() {
        use crate::{
            graph_query::GraphDirection::{Callees, Callers},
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
        let [covered] = published.regions.as_slice() else {
            panic!("expected only the zero-use macro definition region to be covered");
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
        assert_eq!(counts(fixture.pin, Callers, &[&expr]).documents, 0);
        assert_eq!(counts(fixture.pin, Callers, &[&absent, &expr]).documents, 0);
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
        assert_eq!(within(fixture.pin, &covered.range).documents, 0);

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
        assert_eq!(within(fixture.pin, &covered.range).documents, 0);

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
