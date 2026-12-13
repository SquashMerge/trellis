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

/// Whether a selected tuple's only unmeasured source is its recorded gap ranges: a `partial`
/// tuple whose diagnostic says its sole gaps are opaque Rust token trees. Parser recovery,
/// walk bounds, a kept file module and a failed tuple can leave unrecorded source unmeasured,
/// so they cover the whole document. An unselected or complete tuple has none in scope.
fn recorded_only(state: &str, diagnostic: Option<&str>) -> bool {
    state == "partial" && diagnostic == Some(crate::native_evidence::OPAQUE_ONLY_DIAGNOSTIC)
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

/// The scope documents read between two deadline checks.
const CHECK_EVERY: usize = 64;

fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// Whether a language decodes `\u` escapes in identifiers (Java before lexing; JavaScript
/// and TypeScript inside a measured identifier), so a backslash could spell any name.
fn escapes(language: &str) -> bool {
    matches!(language, "java" | "javascript" | "typescript")
}

/// The first offset in `text` where `probe` could match, conservatively.
fn first_match(text: &[u8], language: &str, rust_opaque: bool, probe: Probe<'_>) -> Option<usize> {
    // Another spelling of the name: an escape, or a non-ASCII byte when the name is not
    // ASCII or Python's NFKC folding could map one to it. Rust's NFC and the other
    // languages' code-point comparison give an ASCII name no non-ASCII spelling.
    let other_spelling = |ascii: bool| {
        let (folds, escapes) = (!ascii || language == "python", escapes(language));
        (folds || escapes).then(|| {
            text.iter()
                .position(|&byte| (byte >= 0x80 && folds) || (byte == b'\\' && escapes))
        })?
    };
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
            min(exact, other_spelling(name.is_ascii()))
        }
        Probe::Contains(query) => {
            let needle = query.as_bytes().to_ascii_lowercase();
            let folded = text.to_ascii_lowercase();
            let exact = if needle.is_empty() {
                Some(0)
            } else {
                occurrences(&folded, &needle).next()
            };
            min(exact, other_spelling(query.is_ascii()))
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
    path: String,
    language: String,
    rust_opaque: bool,
    /// Absolute start and bytes of each merged region.
    regions: Vec<(usize, Vec<u8>)>,
}

impl DocumentRegions {
    /// The first byte offset where `probe` could match, conservatively.
    fn first(&self, probe: Probe<'_>) -> Option<usize> {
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
    /// The unmeasured source of the selected document version `version_id`, whose selected
    /// native tuple is `coverage` (already read and checked by the caller), or `None` when it
    /// measured everything. Only the regions' own bytes are read.
    pub(crate) fn mcp_unmeasured_regions(
        &self,
        version_id: &str,
        coverage: &crate::native_records::Coverage,
    ) -> Result<Option<DocumentRegions>> {
        if !coverage.selected || coverage.state == "complete" {
            return Ok(None);
        }
        let (vid, length): (i64, i64) = self
            .db
            .prepare_cached("SELECT vid,byte_length FROM document_versions WHERE id=?1")?
            .query_row([version_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: unmeasured version absent"))?;
        let recorded = recorded_only(&coverage.state, coverage.diagnostic.as_deref());
        let gaps = if recorded {
            self.db
                .prepare_cached(
                    "SELECT start_byte,end_byte FROM native_version_capability_gaps WHERE vid=?1 AND kind='callee' ORDER BY start_byte,end_byte",
                )?
                .query_map([vid], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let mut blob = None;
        Ok(Some(self.read_regions(
            &mut blob,
            vid,
            usize::try_from(length)?,
            &coverage.document_path,
            &coverage.language,
            recorded,
            &gaps,
        )?))
    }

    /// Read one document's regions through `blob`, reopened on its row: the regions' own bytes.
    #[allow(clippy::too_many_arguments)]
    fn read_regions<'b>(
        &'b self,
        blob: &mut Option<rusqlite::blob::Blob<'b>>,
        vid: i64,
        length: usize,
        path: &str,
        language: &str,
        recorded: bool,
        gaps: &[(i64, i64)],
    ) -> Result<DocumentRegions> {
        let ranges = ranges(recorded, length, gaps)?;
        let handle = match blob {
            Some(handle) => {
                handle.reopen(vid)?;
                handle
            }
            None => blob.insert(self.db.blob_open(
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
            path: path.to_owned(),
            language: language.to_owned(),
            rust_opaque: language == "rust" && recorded,
            regions,
        })
    }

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

    /// Add `document` once when any of `probes` could match, at the earliest such place.
    pub(crate) fn mcp_probe_any(
        &self,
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
            let blob = self.db.blob_open(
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

    /// Every selected partial or failed document of the admitted head that `keep` accepts, in
    /// path order, with its unmeasured source. Two grouped reads find the documents and the
    /// recorded gaps of all of them; then each document's regions are read through one blob
    /// handle. `check` runs before the reads and every [`CHECK_EVERY`] documents, so the
    /// call's deadline bounds them.
    pub(crate) fn mcp_scope_regions(
        &self,
        selected: &ReadRevision,
        keep: &dyn Fn(&crate::native_records::DocumentKey) -> bool,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<(crate::native_records::DocumentKey, DocumentRegions)>> {
        check()?;
        type Row = (
            crate::native_records::DocumentKey,
            i64,
            i64,
            String,
            Option<String>,
        );
        let documents: Vec<Row> = self
            .db
            .prepare_cached(
                "SELECT s.id,m.language,m.path,m.vid,d.byte_length,m.coverage_state,m.coverage_diagnostic
                 FROM revision_documents m
                 JOIN native_revisions r ON r.id=m.revision_id
                 JOIN native_source_sets s ON s.id=r.source_set_id
                 JOIN document_versions d ON d.vid=m.vid AND d.language=m.language AND d.path=m.path
                 WHERE m.revision_id=?1 AND m.coverage_selected=1
                   AND m.coverage_state IN ('partial','failed')
                 ORDER BY m.path,m.language,s.id",
            )?
            .query_map([&selected.key], |r| {
                Ok((
                    crate::native_records::DocumentKey {
                        source_set_id: r.get(0)?,
                        language: r.get(1)?,
                        path: r.get(2)?,
                    },
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // Native extraction records the same gaps under every measurement family, so the
        // callee family's rows are all of them; they are sorted here, not by SQLite.
        let mut gaps: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
        let mut statement = self.db.prepare_cached(
            "SELECT g.vid,g.start_byte,g.end_byte FROM revision_documents m
             JOIN native_version_capability_gaps g ON g.vid=m.vid AND g.kind='callee'
             WHERE m.revision_id=?1 AND m.coverage_selected=1 AND m.coverage_state='partial'
               AND m.coverage_diagnostic=?2",
        )?;
        let mut rows = statement.query(params![
            selected.key,
            crate::native_evidence::OPAQUE_ONLY_DIAGNOSTIC
        ])?;
        while let Some(row) = rows.next()? {
            gaps.entry(row.get(0)?)
                .or_default()
                .push((row.get(1)?, row.get(2)?));
        }
        drop(rows);
        for ranges in gaps.values_mut() {
            ranges.sort_unstable();
        }
        let mut blob = None;
        let mut out = Vec::new();
        for (index, (key, vid, length, state, diagnostic)) in documents
            .into_iter()
            .filter(|(key, ..)| keep(key))
            .enumerate()
        {
            if index % CHECK_EVERY == CHECK_EVERY - 1 {
                check()?;
            }
            let recorded = recorded_only(&state, diagnostic.as_deref());
            let regions = self.read_regions(
                &mut blob,
                vid,
                usize::try_from(length)?,
                &key.path,
                &key.language,
                recorded,
                gaps.get(&vid).map_or(&[][..], Vec::as_slice),
            )?;
            out.push((key, regions));
        }
        Ok(out)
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
        let mut unmeasured = Unmeasured::default();
        for (_, document) in self.mcp_scope_regions(&selected, &keep, check)? {
            self.mcp_probe_unmeasured(&document, Probe::Contains(query), &mut unmeasured)?;
        }
        Ok(unmeasured)
    }
}

impl EvidenceResponse {
    /// #1674: the documents whose unmeasured source could hold a site of a node the graph
    /// expanded (every returned node but those cut at the requested depth). Callee mode
    /// probes each node's own range for a call; caller mode probes the node's searched scope
    /// (its source set and language) for a call spelled with its name. Each document counts
    /// once, however many nodes it could hold a site of.
    pub fn mcp_graph_unmeasured(
        &self,
        result: &crate::graph_query::GraphResult,
        pin: IndexPin,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Unmeasured> {
        use crate::graph_query::{FrontierReason, GraphDirection};
        let selected = self.selected(Some(pin))?;
        let unexpanded: BTreeSet<&str> = result
            .frontier
            .iter()
            .filter(|row| row.reason == FrontierReason::Depth)
            .map(|row| row.node_id.as_str())
            .collect();
        let expanded = result
            .nodes
            .iter()
            .map(|node| &node.declaration)
            .filter(|declaration| !unexpanded.contains(declaration.syntax_id.as_str()));
        let mut unmeasured = Unmeasured::default();
        match result.request.direction {
            GraphDirection::Callees => {
                let mut by_document: BTreeMap<_, Vec<Probe<'_>>> = BTreeMap::new();
                for declaration in expanded {
                    by_document
                        .entry((*declaration.document).clone())
                        .or_default()
                        .push(Probe::CallWithin(
                            declaration.range.start,
                            declaration.range.end,
                        ));
                }
                for (key, probes) in by_document {
                    check()?;
                    let scope =
                        v8_native_scope_for(&self.db, &key, &selected)?.ok_or_else(|| {
                            self.corrupt_evidence("store_unavailable: graph node scope absent")
                        })?;
                    let coverage = read_native_coverage_v8(&self.db, &scope)?;
                    if let Some(document) =
                        self.mcp_unmeasured_regions(&scope.version_id, &coverage)?
                    {
                        self.mcp_probe_any(&document, &probes, &mut unmeasured)?;
                    }
                }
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
                let keep = |key: &crate::native_records::DocumentKey| {
                    by_scope.contains_key(&(key.source_set_id.clone(), key.language.clone()))
                };
                for (key, document) in self.mcp_scope_regions(&selected, &keep, check)? {
                    check()?;
                    let probes = &by_scope[&(key.source_set_id.clone(), key.language.clone())];
                    self.mcp_probe_any(&document, probes, &mut unmeasured)?;
                }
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
        // Rust: no other spelling of an ASCII name; a non-ASCII byte is just text.
        assert_eq!(first_match("é \\n".as_bytes(), "rust", true, name), None);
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
}
