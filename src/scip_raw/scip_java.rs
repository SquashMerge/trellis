//! scip-java's source columns (#1754) and Lombok's synthesized definitions (#1753).
//!
//! scip-java 0.14.2 (`ScipVisitor.lineMapRange`) takes each range endpoint's column from
//! javac's `LineMap`, which expands a tab to the next multiple of 8, and then subtracts 7 for
//! each leading tab of the range's *start* line from both endpoints. A column is therefore
//! `javac column - 7 * leading tabs of the start line`, in UTF-16 code units otherwise. That
//! is the true UTF-16 column when both endpoints sit after only leading tabs of equally
//! indented lines, and wrong otherwise: an end on a deeper-indented continuation line runs
//! past its line. [`JavaColumns::decode`] inverts it exactly, so every scip-java range is
//! read in the UTF-16 columns its document declares.
//!
//! scip-java gives a Lombok-generated member a definition range it cannot find in the
//! source: it starts where Lombok placed the member (the end of its field or annotation)
//! and spans the member name's length from there, across line ends. When that runs past
//! the end of the source, [`JavaColumns::synthesized_overrun`] names it, so the decoder
//! skips that one occurrence instead of rejecting the artifact.
use super::{ScipCaptureError, cancelled, invalid};
use crate::model::CancelFlag;
use scip::types::{self, occurrence};
use std::collections::{BTreeSet, HashMap};

/// The producer whose columns and synthesized definitions this module reads.
pub(super) const PRODUCER: &str = "scip-java";
/// UTF-16 code units, the position encoding scip-java declares.
pub(super) const ENCODING: u8 = 2;
/// The annotation Lombok puts on every member it generates, as scip-java prints it in the
/// member's signature.
const LOMBOK_MARKER: &str = "@SuppressWarnings(\"all\")";
/// A signature that is only Lombok's marker, for a symbol already found marked.
pub(super) const MARKED: &str = LOMBOK_MARKER;
/// javac's tab stop (`Position.LineTabMapImpl`), and what scip-java subtracts per leading tab.
const TAB: i64 = 8;

/// One line's tabs: the UTF-16 column and javac column just before each tab.
struct Line {
    leading_tabs: i64,
    tabs: Vec<(i64, i64)>,
    width: i64,
}

/// One scip-java document's source lines, measured lazily, once each.
pub(super) struct JavaColumns<'t> {
    text: &'t str,
    starts: Vec<usize>,
    lines: HashMap<usize, Line>,
    /// Symbols that may be Lombok-generated: described with Lombok's marker in their
    /// signature and members of a type this document defines.
    candidates: BTreeSet<String>,
}

impl<'t> JavaColumns<'t> {
    pub(super) fn new(
        text: &'t str,
        candidates: BTreeSet<String>,
        flag: &CancelFlag,
    ) -> Result<Self, ScipCaptureError> {
        let mut starts = vec![0];
        for (chunk_index, chunk) in text.as_bytes().chunks(65536).enumerate() {
            cancelled(flag)?;
            starts.extend(
                chunk
                    .iter()
                    .enumerate()
                    .filter(|(_, byte)| **byte == b'\n')
                    .map(|(at, _)| chunk_index * 65536 + at + 1),
            );
        }
        Ok(Self {
            text,
            starts,
            lines: HashMap::new(),
            candidates,
        })
    }

    /// The line's measurements, or `None` beyond the source's last line.
    fn line(&mut self, line: i32) -> Option<&Line> {
        let index = usize::try_from(line).ok()?;
        let start = *self.starts.get(index)?;
        let text = self.text;
        let end = self
            .starts
            .get(index + 1)
            .map_or(text.len(), |next| next - 1);
        Some(self.lines.entry(index).or_insert_with(|| {
            let content = text[start..end]
                .strip_suffix('\r')
                .unwrap_or(&text[start..end]);
            let leading_tabs = content.bytes().take_while(|byte| *byte == b'\t').count() as i64;
            let (mut javac, mut utf16) = (0i64, 0i64);
            let mut tabs = Vec::new();
            for c in content.chars() {
                if c == '\t' {
                    tabs.push((utf16, javac));
                    javac = (javac / TAB + 1) * TAB;
                    utf16 += 1;
                } else {
                    javac += c.len_utf16() as i64;
                    utf16 += c.len_utf16() as i64;
                }
            }
            Line {
                leading_tabs,
                tabs,
                width: utf16,
            }
        }))
    }

    /// Rewrites every column of the occurrence's primary and enclosing ranges from scip-java's
    /// columns to UTF-16 columns. A column is signed: the start line's tab compensation can
    /// make a valid encoded column negative (a range ending on a shallower line), so it is
    /// decoded first and the recovered column checked after, by the position checks. A line
    /// beyond the source is left for those checks to reject; a column inside a tab's
    /// expansion rejects here.
    pub(super) fn decode(&mut self, o: &mut types::Occurrence) -> Result<(), ScipCaptureError> {
        match o.range.as_mut_slice() {
            [line, start, end] => {
                let line = *line;
                self.endpoints(line, [(line, start), (line, end)])?
            }
            [start_line, start, end_line, end] => {
                let (start_line, end_line) = (*start_line, *end_line);
                self.endpoints(start_line, [(start_line, start), (end_line, end)])?
            }
            _ => {}
        }
        match o.enclosing_range.as_mut_slice() {
            [line, start, end] => {
                let line = *line;
                self.endpoints(line, [(line, start), (line, end)])?
            }
            [start_line, start, end_line, end] => {
                let (start_line, end_line) = (*start_line, *end_line);
                self.endpoints(start_line, [(start_line, start), (end_line, end)])?
            }
            _ => {}
        }
        match &mut o.typed_range {
            Some(occurrence::Typed_range::SingleLineRange(types::SingleLineRange {
                line,
                start_character,
                end_character,
                ..
            })) => {
                let line = *line;
                self.endpoints(line, [(line, start_character), (line, end_character)])?
            }
            Some(occurrence::Typed_range::MultiLineRange(types::MultiLineRange {
                start_line,
                start_character,
                end_line,
                end_character,
                ..
            })) => {
                let (start_line, end_line) = (*start_line, *end_line);
                self.endpoints(
                    start_line,
                    [(start_line, start_character), (end_line, end_character)],
                )?
            }
            _ => {}
        }
        match &mut o.typed_enclosing_range {
            Some(occurrence::Typed_enclosing_range::SingleLineEnclosingRange(
                types::SingleLineRange {
                    line,
                    start_character,
                    end_character,
                    ..
                },
            )) => {
                let line = *line;
                self.endpoints(line, [(line, start_character), (line, end_character)])?
            }
            Some(occurrence::Typed_enclosing_range::MultiLineEnclosingRange(
                types::MultiLineRange {
                    start_line,
                    start_character,
                    end_line,
                    end_character,
                    ..
                },
            )) => {
                let (start_line, end_line) = (*start_line, *end_line);
                self.endpoints(
                    start_line,
                    [(start_line, start_character), (end_line, end_character)],
                )?
            }
            _ => {}
        }
        Ok(())
    }

    fn endpoints(
        &mut self,
        start_line: i32,
        endpoints: [(i32, &mut i32); 2],
    ) -> Result<(), ScipCaptureError> {
        let Some(shift) = self.line(start_line).map(|line| 7 * line.leading_tabs) else {
            return Ok(());
        };
        for (line, column) in endpoints {
            let Some(line) = self.line(line) else {
                continue;
            };
            let target = i64::from(*column) + shift;
            let decoded = utf16_column(&line.tabs, target)
                .ok_or_else(|| invalid("range column inside a tab"))?;
            *column = i32::try_from(decoded).map_err(|_| invalid("range components"))?;
        }
        Ok(())
    }

    /// Whether this decoded occurrence is a Lombok-generated member's definition whose
    /// synthesized range starts in the source and ends past it: past the end of its line, or
    /// beyond the last line. Every other range keeps every check.
    pub(super) fn synthesized_overrun(&mut self, o: &types::Occurrence) -> bool {
        if o.symbol_roles & 1 == 0 || !self.candidates.contains(&o.symbol) {
            return false;
        }
        let values = match (o.range.as_slice(), &o.typed_range) {
            ([line, start, end], None) => [*line, *start, *line, *end],
            ([start_line, start, end_line, end], None) => [*start_line, *start, *end_line, *end],
            ([], Some(occurrence::Typed_range::SingleLineRange(v))) => {
                [v.line, v.start_character, v.line, v.end_character]
            }
            ([], Some(occurrence::Typed_range::MultiLineRange(v))) => {
                [v.start_line, v.start_character, v.end_line, v.end_character]
            }
            _ => return false,
        };
        let [start_line, start, end_line, end] = values;
        if values.iter().any(|value| *value < 0) || (start_line, start) >= (end_line, end) {
            return false;
        }
        let starts_inside = self
            .line(start_line)
            .is_some_and(|line| i64::from(start) <= line.width);
        starts_inside
            && self
                .line(end_line)
                .is_none_or(|line| i64::from(end) > line.width)
    }
}

/// The UTF-16 column at javac column `target` of a line with these tabs, or `None` inside a
/// tab's expansion. Past the line's end the columns run on one to one, so an overrun stays one;
/// a negative `target` stays negative, for the position checks to reject.
fn utf16_column(tabs: &[(i64, i64)], target: i64) -> Option<i64> {
    let after = |javac: i64| (javac / TAB + 1) * TAB;
    let passed = tabs.partition_point(|(_, javac)| after(*javac) <= target);
    if tabs.get(passed).is_some_and(|(_, javac)| *javac < target) {
        return None;
    }
    Some(match passed.checked_sub(1).map(|at| tabs[at]) {
        None => target,
        Some((utf16, javac)) => utf16 + 1 + target - after(javac),
    })
}

/// The document's possibly Lombok-generated symbols: each described with Lombok's marker as
/// one line of its signature, and a member of a type this document defines.
pub(super) fn candidates<'a>(
    definitions: impl Iterator<Item = &'a str>,
    described: impl Iterator<Item = (&'a str, &'a str)>,
) -> BTreeSet<String> {
    let mut marked = described
        .filter(|(_, signature)| marked(signature))
        .map(|(symbol, _)| symbol)
        .peekable();
    if marked.peek().is_none() {
        return BTreeSet::new();
    }
    let types: BTreeSet<String> = definitions
        .filter_map(|symbol| {
            let parsed = scip::symbol::parse_symbol(symbol).ok()?;
            is_type(parsed.descriptors.last()?).then(|| scip::symbol::format_symbol(parsed))
        })
        .collect();
    marked
        .filter(|symbol| {
            scip::symbol::parse_symbol(symbol).is_ok_and(|mut parsed| {
                parsed.descriptors.pop().is_some()
                    && parsed.descriptors.last().is_some_and(is_type)
                    && types.contains(&scip::symbol::format_symbol(parsed))
            })
        })
        .map(str::to_owned)
        .collect()
}

fn is_type(descriptor: &types::Descriptor) -> bool {
    descriptor.suffix.enum_value() == Ok(types::descriptor::Suffix::Type)
}

/// The candidates of a parsed document.
pub(super) fn document_candidates(d: &types::Document) -> BTreeSet<String> {
    candidates(
        d.occurrences
            .iter()
            .filter(|o| o.symbol_roles & 1 != 0)
            .map(|o| o.symbol.as_str()),
        d.symbols.iter().map(|s| {
            (
                s.symbol.as_str(),
                s.signature_documentation
                    .as_ref()
                    .map_or("", |signature| signature.text.as_str()),
            )
        }),
    )
}

/// Opt-in (`TRELLIS_INDEX_DIAGNOSTICS=1`), best-effort: names the document whose synthesized
/// definitions were skipped, how many, and the first one's ordinal among the document's
/// occurrences as the artifact holds them. The request row never carries it (#445).
pub(super) fn report_skipped(language: &str, path: &str, skipped: usize, first: Option<usize>) {
    if let Some(first) = first
        && std::env::var("TRELLIS_INDEX_DIAGNOSTICS").as_deref() == Ok("1")
    {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "index-phase semantic_synthesized_range language={language} path={path:?} skipped={skipped} first_occurrence={first}"
        );
    }
}

/// Whether a type definition's symbol can own a Lombok-generated member: a global symbol whose
/// last descriptor is a type. A cheap textual filter, before [`candidates`] parses it.
pub(super) fn may_own(symbol: &str) -> bool {
    !symbol.starts_with("local ") && symbol.ends_with('#')
}

/// Whether a signature carries Lombok's marker line.
pub(super) fn marked(signature: &str) -> bool {
    signature.lines().any(|line| line == LOMBOK_MARKER)
}
