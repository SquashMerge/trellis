//! Page-local projection and frame fitting. Nothing here opens a read or loads configuration.
use super::{ASPECTS, NAME};
use crate::mcp::{architecture, projection, tools, wire};
use crate::store::mcp_read::{
    McpDeclarationWithLines, McpNativeIncoming, McpOutgoingWithLines, McpReferenceRelation, McpUses,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Where `meta` has the headers of the native call lists.
const NATIVE: &str = "/native/";

pub(super) fn labels() -> Value {
    json!({"warnings":[],"semanticStatus":[],"partial":false,
        "truncated":false,"truncationReason":null})
}

pub(super) fn meta() -> Value {
    json!({"labels":labels(),"native":null,"references":null,
        "rules":null,"endpoints":null,"source":null})
}

pub(super) fn tagged(tag: &str, row: Value) -> Value {
    json!({"type":tag,"row":row})
}

pub(super) fn header(payload: &Value, omitted: &[&str]) -> Value {
    Value::Object(
        payload
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| !omitted.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

pub(super) enum Rows {
    Values(Vec<Value>),
    Metrics {
        rows: Vec<Value>,
        offset: usize,
        total: usize,
    },
    Workspace {
        fixed: Vec<Value>,
        apps: Vec<Value>,
    },
    References(References),
    Structure(super::structure::Structure),
    Source(Option<crate::store::mcp_read::McpSourceLines>),
    Declarations {
        rows: Vec<Value>,
        declarations: Vec<McpDeclarationWithLines>,
        /// The index of each row's declaration. Membership and handler rows have none, nor do
        /// declarations that no page of this call can show (#2183).
        indices: Vec<Option<usize>>,
        scope: Option<[[u64; 5]; 5]>,
    },
    Incoming {
        /// #1972: the whole relation's, counted once for every projection of the section.
        tally: projection::completeness::Tally,
        facts: Box<McpNativeIncoming>,
        semantic: crate::store::McpSemantic,
        /// Compact rows only: the stable lookup keys of the requested window's callers, by
        /// syntax ID (#1671).
        keys: BTreeMap<String, String>,
        references: McpReferenceRelation,
        /// #1966, #2116: the target's uses that its callers by name leave out; `None` for a
        /// closure.
        uses: Option<Box<McpUses>>,
    },
    Outgoing {
        /// As for `Incoming`, after an endpoint's handler has narrowed the calls.
        tally: projection::completeness::Tally,
        facts: Box<McpOutgoingWithLines>,
        semantic: crate::store::McpSemantic,
        references: McpReferenceRelation,
    },
    Check {
        rows: CheckRows,
        payload: Value,
        arguments: serde_json::Map<String, Value>,
        /// An explained rule instance (#1705), whose rows keep the explain sample.
        explained: bool,
        /// #1903: an explained instance summed by declaration, whose rows are all on every
        /// page: the pages count its groups.
        groups: Option<RuleGroups>,
    },
}

/// The order of a call list: the native calls, with the producer calls after the first `proven`
/// of them (#1972), and then the producer references (#1690).
pub(super) struct Stream {
    proven: usize,
    native: usize,
    calls: usize,
    references: usize,
}

impl Stream {
    pub fn new(proven: usize, native: usize, relation: &McpReferenceRelation) -> Self {
        let first = |counts: &[usize]| counts.first().copied().unwrap_or(0);
        let calls = first(&relation.call_totals);
        Self {
            proven,
            native,
            calls,
            references: first(&relation.totals) - calls,
        }
    }

    pub fn len(&self) -> usize {
        self.native + self.calls + self.references
    }

    /// The native calls among the list's rows in `range`.
    pub fn native(&self, range: &std::ops::Range<usize>) -> std::ops::Range<usize> {
        let before = |row: usize| {
            row.min(self.proven)
                + row
                    .saturating_sub(self.proven + self.calls)
                    .min(self.native - self.proven)
        };
        before(range.start)..before(range.end)
    }

    /// The producer rows among them, counted from the first producer call.
    fn producer(&self, range: &std::ops::Range<usize>) -> std::ops::Range<usize> {
        let before = |row: usize| {
            row.saturating_sub(self.proven).min(self.calls)
                + row
                    .saturating_sub(self.native + self.calls)
                    .min(self.references)
        };
        before(range.start)..before(range.end)
    }
}

/// A `references` section's rows: outgoing, then incoming. Both detail modes count positions in
/// the full list. A compact section leaves out the module and package rows that the incoming
/// ones start with, and steps over their positions (#1957).
pub(super) struct References {
    rows: Vec<Value>,
    /// The positions of the rows left out.
    left_out: std::ops::Range<usize>,
    /// The index of each importing file's last row, in a compact section.
    files: Vec<usize>,
    /// The position the call asked for.
    requested: usize,
    /// For the owner lookup keys of the rows a page shows (#2183).
    documents: crate::references::DisplayDocuments,
}

impl References {
    /// `header` is a compact section's incoming header, which counts what is left out.
    pub fn new(
        mut rows: Vec<Value>,
        mut incoming: Vec<Value>,
        requested: usize,
        header: Option<&mut Value>,
        documents: crate::references::DisplayDocuments,
    ) -> Self {
        let start = rows.len();
        let mut list = Self {
            rows: Vec::new(),
            left_out: start..start,
            files: Vec::new(),
            requested,
            documents,
        };
        if let Some(header) = header {
            let mut counts = serde_json::Map::new();
            let supports = incoming.iter().map_while(|row| match row["type"].as_str() {
                Some("reference_module") => Some("modules"),
                Some("reference_external_package") => Some("externalPackages"),
                _ => None,
            });
            for field in supports {
                let count = counts.get(field).and_then(Value::as_u64).unwrap_or(0);
                counts.insert(field.to_owned(), json!(count + 1));
                list.left_out.end += 1;
            }
            incoming.drain(..list.left_out.len());
            let mut last = BTreeMap::new();
            for (index, row) in incoming.iter().enumerate() {
                if let Some(path) = row["row"]["value"]["source"]["path"].as_str() {
                    last.insert(path, start + index);
                }
            }
            list.files = last.into_values().collect();
            header["fullDetailOnly"] = Value::Object(counts);
        }
        rows.append(&mut incoming);
        list.rows = rows;
        list
    }

    /// The index of the first row at or after the requested position.
    pub fn start(&self) -> usize {
        let std::ops::Range { start, end } = self.left_out;
        if self.requested < end {
            self.requested.min(start)
        } else {
            self.requested - (end - start)
        }
    }

    /// The position a page that ends before the row at `index` goes on from. Before the first
    /// row after the ones left out, that is where those start: full detail still has them.
    fn position(&self, index: usize) -> usize {
        if index <= self.left_out.start {
            index
        } else {
            index + self.left_out.len()
        }
    }

    /// The length of the full list.
    fn total(&self) -> usize {
        self.rows.len() + self.left_out.len()
    }
}

/// The groups of an explained instance (#1903): `total` of them, read from `offset` on.
pub(super) struct RuleGroups {
    pub offset: usize,
    pub total: usize,
}

/// A rules section's rows: governance, then configured dependencies, then observed users
/// and checker rows. Dependencies stay compact tuples, and checker rows keep their field
/// tags without an Explore wrapper. Only a page's rows become tagged JSON.
pub(super) struct CheckRows {
    pub rows: Vec<Value>,
    pub checker: Vec<(&'static str, Value)>,
    /// The index in `rows` the dependency rows come before.
    pub at: usize,
    pub dependencies: Vec<crate::architecture_read::ArchitectureDependency>,
    /// `{identity,name}` for each layer ordinal.
    pub layers: Vec<Value>,
    pub configuration: Option<Value>,
}

impl CheckRows {
    pub fn len(&self) -> usize {
        self.rows.len() + self.dependencies.len() + self.checker.len()
    }

    pub fn tag(&self, index: usize) -> &str {
        if let Some(offset) = index.checked_sub(self.rows.len() + self.dependencies.len()) {
            return Self::check_tag(self.checker[offset].0);
        }
        match index.checked_sub(self.at) {
            Some(offset) if offset < self.dependencies.len() => "configured_dependency",
            _ => self.rows[self.raw(index)]["type"]
                .as_str()
                .unwrap_or_default(),
        }
    }

    fn check_tag(field: &str) -> &'static str {
        match field {
            "instances" => "rule_instance",
            "testOnly" => "rule_test_only",
            "unassigned" => "rule_unassigned",
            _ => "rule_external_package",
        }
    }

    fn raw(&self, index: usize) -> usize {
        if index < self.at {
            index
        } else {
            index - self.dependencies.len()
        }
    }

    pub fn row(&self, index: usize) -> Value {
        if let Some(offset) = index.checked_sub(self.rows.len() + self.dependencies.len()) {
            let (field, row) = &self.checker[offset];
            return tagged(Self::check_tag(field), row.clone());
        }
        match index.checked_sub(self.at) {
            Some(offset) if offset < self.dependencies.len() => {
                let dependency = &self.dependencies[offset];
                let app = |ordinal: Option<usize>| {
                    ordinal.map(
                        |ordinal| json!({"ordinal":ordinal,"configuration":self.configuration}),
                    )
                };
                tagged(
                    "configured_dependency",
                    json!({"source":self.layers[dependency.source],
                        "destination":self.layers[dependency.destination],
                        "sourceApp":app(dependency.source_app),
                        "destinationApp":app(dependency.destination_app)}),
                )
            }
            _ => self.rows[self.raw(index)].clone(),
        }
    }
}

impl Rows {
    fn len(&self) -> usize {
        match self {
            Self::Metrics { total, .. } => *total,
            Self::Workspace { apps, .. } => apps.len(),
            Self::Values(rows) | Self::Declarations { rows, .. } => rows.len(),
            Self::References(list) => list.rows.len(),
            Self::Check {
                groups: Some(groups),
                ..
            } => groups.total,
            Self::Check { rows, .. } => rows.len(),
            Self::Structure(structure) => structure.len(),
            Self::Source(source) => source.as_ref().map_or(0, |source| source.total_lines()),
            Self::Incoming {
                facts,
                references,
                uses,
                ..
            } => {
                facts.relation.calls.len()
                    + reference_total(references)
                    + uses.as_ref().map_or(0, |uses| uses.total)
            }
            Self::Outgoing {
                facts, references, ..
            } => facts.calls.len() + reference_total(references),
        }
    }
}

/// #1856, #1863: why a section, or one of its relations, had no file to read or search.
pub(super) struct NoFile {
    /// Where the `meta` has the relation's completeness; `None` for the section itself.
    pub pointer: Option<&'static str>,
    /// Its code in a compact answer (#1852). A full one says `noFileSelected`, with `message`.
    pub code: &'static str,
    pub message: String,
}

pub(super) struct Section {
    pub aspect: &'static str,
    pub rows: Rows,
    pub meta: Value,
    pub compact: bool,
    pub offset: usize,
    pub limit: usize,
    pub architecture: bool,
    /// #1856, #1863: what had no file to read or search.
    pub no_file: Vec<NoFile>,
    /// Whether the call named an `expectedBasis` (#1700).
    pub pinned: bool,
}

pub(super) fn structural_labels(semantic: bool) -> Value {
    let envelope = architecture::envelope_with(&Value::Null, Value::Null, semantic);
    let mut labels = header(
        &envelope,
        &["schemaVersion", "requestId", "evidenceBasis", "data"],
    );
    labels["semanticStatus"] = json!([]);
    labels
}

/// #1688: a references section's labels: each direction's own, from its header's
/// completeness, combined under the section rules.
fn reference_labels(meta: &Value, semantic: bool) -> Result<Value> {
    let mut combined: Option<Value> = None;
    for direction in ["out", "in"] {
        let header = &meta["references"][direction];
        if header.get("completeness").is_none() {
            continue;
        }
        let envelope = architecture::envelope_with(&Value::Null, header.clone(), semantic);
        let mut labels = header_labels(&envelope);
        labels["semanticStatus"] = json!([]);
        combined = Some(match combined {
            Some(first) => label_union(&first, &labels)?,
            None => labels,
        });
    }
    Ok(combined.unwrap_or_else(|| structural_labels(semantic)))
}

/// #1790: a page's first row of each completeness-bearing relation carries `list`, inside its
/// tagged `row` so that `rows.map(x => x.row)` keeps it:
/// - the first call row, native (`incoming_call`, `outgoing_call`) or producer
///   (`producerCalls`, #1690), scoped to the native call relation; producer reference rows
///   carry none, and structural endpoint callers have no summary;
/// - the first reference row of each `view`, from that view's header (the row names its view);
/// - the first `observed_user` row, from the `users` header;
/// - the first `reference_group` row, from the `out` header (#1783): every group sums that one
///   relation.
fn mark_rows(rows: &mut [Value], meta: &Value) {
    use projection::completeness::{NATIVE_CALLS, list_marker, mark_first};
    for direction in ["incoming", "outgoing"] {
        let completeness = &meta["native"][direction]["completeness"];
        let scope = completeness["scope"].as_str().unwrap_or(NATIVE_CALLS);
        if let Some(marker) = list_marker(completeness, Some(scope)) {
            let tag = if direction == "incoming" {
                "incoming_call"
            } else {
                "outgoing_call"
            };
            mark_first(
                rows.iter_mut()
                    .filter(|row| row["type"] == tag || row["type"] == "producerCalls")
                    .map(|row| &mut row["row"]),
                |_| true,
                &marker,
            );
        }
    }
    for view in ["out", "in"] {
        if let Some(marker) = list_marker(&meta["references"][view]["completeness"], None) {
            mark_first(
                rows.iter_mut()
                    .filter(|row| {
                        row["type"]
                            .as_str()
                            .is_some_and(|tag| tag.starts_with("reference_"))
                    })
                    .map(|row| &mut row["row"]),
                |row| row["view"] == view,
                &marker,
            );
        }
    }
    for (header, tag) in [("users", "observed_user"), ("out", "reference_group")] {
        if let Some(marker) = list_marker(&meta["references"][header]["completeness"], None) {
            mark_first(
                rows.iter_mut()
                    .filter(|row| row["type"] == tag)
                    .map(|row| &mut row["row"]),
                |_| true,
                &marker,
            );
        }
    }
}

fn header_labels(envelope: &Value) -> Value {
    header(
        envelope,
        &["schemaVersion", "requestId", "evidenceBasis", "data"],
    )
}

fn native_meta(data: &Value, incoming: bool) -> Value {
    let mut direction = if incoming {
        json!({"match":data["match"],"scopeCoverage":data["scopeCoverage"],
            "bindingMatches":data["bindingMatches"]})
    } else {
        json!({})
    };
    // #1674: the section's completeness summary sits with its direction's metadata.
    direction["completeness"] = data["completeness"].clone();
    if incoming {
        for optional in ["boundElsewhereOmitted", "pointsElsewhereOmitted"] {
            if let Some(value) = data.get(optional) {
                direction[optional] = value.clone();
            }
        }
    }
    json!({"kind":"calls","root":{"document":null,"symbolId":data["symbolId"],
        "displayKey":data["displayKey"],"stableLookupKey":data["stableLookupKey"]},
        "documents":data["documents"],"coverage":data["coverage"],
        "provenance":data["provenance"],"semanticBases":data["semanticBases"],
        "semanticDocuments":data["semanticDocuments"],
        "incoming":if incoming {direction.clone()}else{Value::Null},
        "outgoing":if incoming {Value::Null}else{direction}})
}

/// #1690: the section's whole reference segment, counted on every read.
fn reference_total(relation: &McpReferenceRelation) -> usize {
    relation.totals.first().copied().unwrap_or(0)
}

fn append_references(
    rows: &mut Vec<Value>,
    meta: &mut Value,
    range: &std::ops::Range<usize>,
    stream: &Stream,
    references: &McpReferenceRelation,
    compact: bool,
) -> Result<()> {
    // #1690: the read holds only the page's window of the segment, from `offset`.
    let window = references.groups.first().map_or(&[][..], Vec::as_slice);
    let requested = stream.producer(range);
    let requested = requested.start.saturating_sub(references.offset)
        ..requested.end.saturating_sub(references.offset);
    let listed = if requested.is_empty() {
        &[][..]
    } else {
        window
            .get(requested)
            .context("store_unavailable: reference rows outside the read window")?
    };
    let mut page = projection::ReferencePage::default();
    for reference in listed {
        page.push(reference, None).map_err(anyhow::Error::msg)?;
    }
    // The producer calls come after the proven native calls, the producer references last.
    let at = stream.proven.saturating_sub(stream.native(range).start);
    let at = at.min(rows.len());
    rows.splice(
        at..at,
        page.calls
            .items
            .into_iter()
            .map(|row| tagged("producerCalls", row)),
    );
    rows.extend(
        page.references
            .items
            .into_iter()
            .map(|row| tagged("references", row)),
    );
    projection::mark_candidate_calls(
        meta.pointer_mut("/native/incoming/completeness"),
        &references.candidate_calls,
    );
    meta["referenceCoverage"] =
        projection::completeness::reference_coverage(references.unmeasured.documents);
    // A compact producer call carries no proof ID, so its proof is left out with it.
    let mut provenance = page.references.provenance;
    if !compact {
        provenance.extend(page.calls.provenance);
    }
    meta["referenceProvenance"] = json!(provenance.into_values().collect::<Vec<_>>());
    Ok(())
}

/// #1966: what the uses by the type checker never include, and what a label means.
const USES_NOTE: &str = "Places the type checker resolved to this declaration that the calls above leave out. One it did not resolve is not listed. maybeCall: the place may be a call that no evidence marks as one";
/// #2046: [`USES_NOTE`] for a list with a use by evidence that isn't current.
const OLDER_USES_NOTE: &str = "Uses left out of the call list. A possibly stale use named this syntax ID in the selected evidence; the ID may now name a different declaration. Unresolved uses are not listed. maybeCall: the place may be a call that no evidence marks as one";
/// #1966: what [`USES_NOTE`] adds when no use is listed because there are too many.
const TOO_MANY_USES_NOTE: &str =
    "There are too many to list or count here: ask with narrower paths";

/// #2088: what `staleEvidence` says when a use can't be listed.
const USES_LEFT_OUT: &str = "A searched file had a use of this declaration that can't be listed, because the file's evidence is no longer usable. It may be gone.";

/// #1966: the page's uses that the calls by name leave out, after the native calls and the producer
/// rows (`before`), and their header beside the calls' completeness, which never counts them.
fn append_uses(
    rows: &mut Vec<Value>,
    meta: &mut Value,
    range: &std::ops::Range<usize>,
    before: usize,
    target: &crate::native_records::Declaration,
    uses: &McpUses,
) -> Result<()> {
    let start = range.start.max(before) - before;
    let end = range.end.max(before) - before;
    if start < end {
        let listed = start
            .checked_sub(uses.offset)
            .zip(end.checked_sub(uses.offset))
            .and_then(|(start, end)| uses.rows.get(start..end))
            .context("store_unavailable: uses outside the read window")?;
        // #2116: the label says which body runs, so nothing else than these has it.
        let everywhere = matches!(&*target.kind, "function" | "method" | "constructor")
            && !uses.only_declared
            && crate::semantic_import::runs_one_body(target, uses.container.as_ref());
        let [own, other] = uses.constant;
        let one_body = |found: &crate::store::mcp_read::McpUse| {
            let constant = if found.document == *target.document {
                own
            } else {
                other
            };
            (everywhere || constant) && !found.twin
        };
        rows.extend(
            listed
                .iter()
                .map(|found| tagged("use", projection::use_row(found, one_body(found)))),
        );
        // #2046: the calls' own warnings are only about the calls.
        if listed.iter().any(|found| !found.fresh) {
            warn_stale(meta, projection::POSSIBLY_STALE)?;
        }
    }
    if uses.left_out {
        warn_stale(meta, USES_LEFT_OUT)?;
    }
    let mut header = json!({"limits":["unresolvedUses"],"note":USES_NOTE});
    if uses.too_many {
        header["notListed"] = json!("tooMany");
        header["note"] = json!(format!("{USES_NOTE}. {TOO_MANY_USES_NOTE}"));
    } else {
        header["total"] = json!(uses.total);
    }
    if uses.older > 0 {
        header["notFresh"] = json!(uses.older);
        header["note"] = json!(OLDER_USES_NOTE);
    }
    if uses.unchecked_files > 0 {
        header["filesNotChecked"] = json!(uses.unchecked_files);
    }
    meta["native"]["incoming"]["uses"] = header;
    Ok(())
}

fn warn_stale(meta: &mut Value, message: &str) -> Result<()> {
    let stale =
        json!({"warnings":[{"code":"staleEvidence","message":message,"provenanceId":null}]});
    meta["labels"] = label_union(&meta["labels"], &stale)?;
    Ok(())
}

impl Section {
    /// #1966: how many of the section's rows, its last ones, the calls by name leave out.
    fn uses(&self) -> usize {
        match &self.rows {
            Rows::Incoming {
                uses: Some(uses), ..
            } => uses.total,
            _ => 0,
        }
    }

    pub fn total(&self) -> usize {
        self.rows.len()
    }

    fn next(&self, range: &std::ops::Range<usize>) -> Option<usize> {
        (range.end < self.total()).then_some(range.end)
    }

    /// #1783: a call page's place in the section's stream.
    fn place(&self, range: &std::ops::Range<usize>) -> projection::completeness::SectionPage {
        projection::completeness::SectionPage {
            offset: range.start,
            // #1966: the calls by name end where the other uses start.
            next: self
                .next(range)
                .filter(|next| *next < self.total() - self.uses()),
            pinned: self.pinned,
            observed: !self.meta["endpoints"].is_null(),
            no_file: self
                .no_file
                .iter()
                .filter_map(|none| none.pointer)
                .any(|pointer| pointer.starts_with(NATIVE)),
        }
    }

    fn project(
        &self,
        count: usize,
        tiers: &projection::Tiers,
        hints: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Value> {
        self.project_range(self.offset..self.offset + count, tiers, hints, check)
    }

    fn project_range(
        &self,
        range: std::ops::Range<usize>,
        tiers: &projection::Tiers,
        mut hints: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Value> {
        ensure!(
            range.end <= self.total(),
            "range_too_large: explore section offset"
        );
        let mut meta = self.meta.clone();
        let mut rows = match &self.rows {
            Rows::Metrics { rows, offset, .. } => {
                rows[range.start - offset..range.end - offset].to_vec()
            }
            Rows::Workspace { fixed, apps } => fixed
                .iter()
                .cloned()
                .chain(apps[range.clone()].iter().cloned())
                .collect(),
            Rows::Values(rows) => rows[range.clone()].to_vec(),
            Rows::References(list) => {
                let mut rows = list.rows[range.clone()].to_vec();
                for edge in rows
                    .iter_mut()
                    .filter_map(|row| row.pointer_mut("/row/value"))
                {
                    list.documents.add_lookup_keys(edge, check)?;
                }
                let semantic = rows.iter().any(|row| {
                    matches!(
                        row["type"].as_str(),
                        Some("reference_production" | "reference_test")
                    ) && row["row"]["value"]["semanticSites"]
                        .as_u64()
                        .is_some_and(|count| count > 0)
                });
                meta["labels"] = reference_labels(&meta, semantic)?;
                rows
            }
            Rows::Structure(structure) => {
                let (rows, packages) = structure.page(range.clone(), self.compact);
                meta["structure"]["externalPackages"] = json!(packages);
                rows
            }
            Rows::Source(source) => {
                if let Some(source) = source {
                    range
                        .clone()
                        .map(|index| {
                            source.line(index).map(|line| {
                                tagged("source_line", projection::native::source_value(&line))
                            })
                        })
                        .collect::<Result<Vec<_>>>()?
                } else {
                    Vec::new()
                }
            }
            Rows::Declarations {
                rows,
                declarations,
                indices,
                scope,
            } => {
                ensure!(
                    rows[range.clone()]
                        .iter()
                        .zip(&indices[range.clone()])
                        .all(|(row, index)| row["type"] != "declaration" || index.is_some()),
                    "store_unavailable: explore declaration outside the page"
                );
                let selected: Vec<_> = indices[range.clone()]
                    .iter()
                    .filter_map(|index| index.map(|index| &declarations[index]))
                    .collect();
                let projected =
                    projection::native::declaration_rows(&selected, tiers, scope.as_ref())
                        .map_err(anyhow::Error::msg)?;
                if meta["endpoints"].is_null() || !meta["native"].is_null() {
                    meta["native"] = json!({"kind":"declaration",
                        "documents":projected.data["documents"],"coverage":projected.data["coverage"],
                        "provenance":projected.data["provenance"]});
                }
                meta["labels"] = label_union(&meta["labels"], &projected.labels)?;
                let mut values = projected.data["declarations"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter();
                rows[range.clone()]
                    .iter()
                    .zip(&indices[range.clone()])
                    .map(|(row, index)| {
                        if index.is_some() {
                            tagged(
                                "declaration",
                                json!({"document":row["row"]["document"],
                            "value":values.next().expect("one projected value per declaration")}),
                            )
                        } else {
                            row.clone()
                        }
                    })
                    .collect()
            }
            Rows::Incoming {
                tally,
                facts,
                semantic,
                keys,
                references,
                uses,
            } => {
                let stream =
                    Stream::new(tally.bound as usize, facts.relation.calls.len(), references);
                let window = stream.native(&range);
                let projected = projection::native::incoming_rows(
                    &facts.relation,
                    semantic,
                    tiers,
                    projection::native::RetainedRows {
                        range: window.clone(),
                        producer_calls: references.call_totals.iter().sum::<usize>() as u64,
                        section: Some((self.place(&range), *tally)),
                    },
                )
                .map_err(anyhow::Error::msg)?;
                meta["native"] = native_meta(&projected.data, true);
                meta["native"]["root"]["document"] =
                    json!(facts.relation.selected.selected.declaration.document);
                meta["labels"] = label_union(&meta["labels"], &projected.labels)?;
                let mut rows = projected.data["callers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned()
                    .map(|mut row| {
                        if self.compact {
                            // The caller's stable key, or its syntax ID without one: either
                            // is an Explore symbol target (#1671). It replaces the display
                            // key, so a compact row stays no larger than before.
                            let owner = row["ownerSyntaxId"].as_str().unwrap_or_default();
                            let key = json!(keys.get(owner).map_or(owner, String::as_str));
                            if let Some(fields) = row.as_object_mut() {
                                fields.remove("callerDisplayKey");
                                fields.insert("callerLookupKey".to_owned(), key);
                            }
                        }
                        tagged("incoming_call", row)
                    })
                    .collect();
                let before = stream.len();
                append_references(
                    &mut rows,
                    &mut meta,
                    &(range.start.min(before)..range.end.min(before)),
                    &stream,
                    references,
                    self.compact,
                )?;
                if let Some(uses) = uses {
                    append_uses(
                        &mut rows,
                        &mut meta,
                        &range,
                        before,
                        &facts.relation.selected.selected.declaration,
                        uses,
                    )?;
                }
                rows
            }
            Rows::Outgoing {
                tally,
                facts,
                semantic,
                references,
            } => {
                let calls = facts.calls.len();
                let stream = Stream::new(calls, calls, references);
                let window = stream.native(&range);
                let shown: Vec<_> = facts.calls[window.clone()]
                    .iter()
                    .map(|call| {
                        let shown = hints.min(call.selected.candidates.len());
                        hints -= shown;
                        shown
                    })
                    .collect();
                let projected = projection::native::outgoing_rows(
                    facts,
                    semantic,
                    tiers,
                    projection::native::RetainedRows {
                        range: window,
                        producer_calls: references.call_totals.iter().sum::<usize>() as u64,
                        section: Some((self.place(&range), *tally)),
                    },
                    &shown,
                )
                .map_err(anyhow::Error::msg)?;
                meta["native"] = native_meta(&projected.data, false);
                meta["native"]["root"]["document"] =
                    json!(facts.owner.selected.declaration.document);
                meta["labels"] = label_union(&meta["labels"], &projected.labels)?;
                let mut rows = projected.data["calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned()
                    .map(|row| tagged("outgoing_call", row))
                    .collect();
                append_references(
                    &mut rows,
                    &mut meta,
                    &range,
                    &stream,
                    references,
                    self.compact,
                )?;
                rows
            }
            Rows::Check {
                rows,
                payload,
                arguments,
                explained,
                groups,
            } => {
                // Only the page's rows become JSON.
                let rows = match groups {
                    None => range.clone().map(|index| rows.row(index)).collect(),
                    Some(groups) => {
                        let mut rows: Vec<_> =
                            (0..rows.len()).map(|index| rows.row(index)).collect();
                        for row in &mut rows {
                            if matches!(
                                row["type"].as_str(),
                                Some("rule_instance" | "rule_test_only")
                            ) {
                                cut_groups(&mut row["row"], groups.offset, &range)?;
                            }
                        }
                        rows
                    }
                };
                check_page(rows, payload, arguments, *explained, &mut meta)?
            }
        };
        // #1856: a relation without a file to search proves nothing, whatever its counts say.
        for none in &self.no_file {
            // #1972: a call list has it among its reasons.
            if none
                .pointer
                .is_some_and(|pointer| pointer.starts_with(NATIVE))
            {
                continue;
            }
            let message = json!(none.message);
            let mut warning = architecture::no_file_warning(&message);
            // #1852: a compact warning has no message, so its code says which it is.
            if self.compact {
                warning["code"] = json!(none.code);
            }
            if let Some(pointer) = none.pointer {
                let completeness = meta
                    .pointer_mut(pointer)
                    .context("store_unavailable: explore completeness absent")?;
                completeness["status"] = json!("partial");
                completeness["note"] = message;
                // Nothing was listed, so nothing is cut: not even a closure's callers (#1855).
                if let Some(truncated) = completeness.get_mut("truncated") {
                    *truncated = json!(false);
                }
                // A compact header has no note either: its `limits` say it.
                if self.compact {
                    match completeness["limits"].as_array_mut() {
                        Some(limits) => limits.push(json!(none.code)),
                        None => completeness["limits"] = json!([none.code]),
                    }
                }
            }
            let mut none = labels();
            none["partial"] = json!(true);
            none["warnings"] = json!([warning]);
            meta["labels"] = label_union(&meta["labels"], &none)?;
        }
        let next = self.next(&range);
        if let Rows::Workspace { apps, .. } = &self.rows
            && meta["workspace"]["apps"]["state"] == "ready"
        {
            // #1941: rows after this page are said to be left out, not only paged.
            let count = |rows: &[Value]| rows.iter().filter(|row| row["type"] == "app").count();
            meta["workspace"]["apps"]["total"] = json!(count(apps));
            meta["workspace"]["apps"]["omitted"] = json!(count(&apps[range.end..]));
            if next.is_some() {
                meta["labels"]["truncated"] = json!(true);
                // A page of fewer rows than asked for ended at its size.
                let reason = if range.len() < self.limit {
                    "response_bytes"
                } else {
                    "limit"
                };
                meta["labels"]["truncationReason"] = json!(reason);
            }
        }
        let mut files_cut = false;
        if let Rows::References(list) = &self.rows
            && self.compact
        {
            let omitted = list.files.iter().filter(|last| **last >= range.end).count();
            meta["references"]["in"]["files"] = json!({"total":list.files.len(),"omitted":omitted});
            files_cut = omitted > 0;
        }
        if next.is_some() && !matches!(self.rows, Rows::Workspace { .. }) && !self.architecture {
            meta["labels"]["partial"] = json!(true);
            meta["labels"]["truncated"] = json!(true);
            meta["labels"]["truncationReason"] = json!("limit");
        }
        if self.architecture
            && let Some(proofs) = architecture::reference_provenance(&mut rows, self.compact)?
        {
            meta["referenceProvenance"] = proofs;
        }
        if self.compact {
            super::compact::page(&mut rows, &mut meta)?;
        }
        // #1790: after compaction, so `meta.defaults` never holds a marker. Every fit projects
        // through here, so it measures the marked rows.
        mark_rows(&mut rows, &meta);
        let mut page = json!({"offset":range.start,"nextOffset":next,"total":self.total()});
        if let Rows::References(list) = &self.rows {
            page = json!({"offset":if range.start == self.offset {
                    list.requested
                } else {
                    list.position(range.start)
                },
                "nextOffset":next.map(|next| list.position(next)),
                "total":list.total()});
        }
        let mut section = json!({"aspect":self.aspect,"rows":rows,"meta":meta,"page":page});
        // #1852: last, so that every fit measures the short form.
        if self.compact {
            super::short::section(&mut section);
        }
        // #1957: after the warning codes, which take a cut as the reason for `partial`. Here
        // `partial` is only about evidence, and keeps its own code.
        if files_cut {
            section["meta"]["labels"]["truncated"] = json!(true);
            section["meta"]["labels"]["truncationReason"] = json!("response_bytes");
        }
        Ok(section)
    }

    fn allows(&self, count: usize) -> bool {
        self.allows_from(self.offset, count)
    }

    /// Whether a page of this section starting at `start` may take a row after its first
    /// `count`; `allows` is the page at the section's own offset.
    fn allows_from(&self, start: usize, count: usize) -> bool {
        if start + count >= self.total() {
            return false;
        }
        if let Rows::Check {
            groups: Some(_), ..
        } = self.rows
        {
            count < self.limit.min(crate::rules::GROUP_LIMIT)
        } else if self.aspect == "rules" {
            let Rows::Check { rows, .. } = &self.rows else {
                return true;
            };
            let instance = |index| matches!(rows.tag(index), "rule_instance" | "rule_test_only");
            let instances = (start..start + count)
                .filter(|index| instance(*index))
                .count();
            !instance(start + count) || instances < self.limit
        } else if self.aspect == "references" {
            true
        } else {
            count
                < self.limit.min(if self.aspect == "source" {
                    200
                } else {
                    usize::MAX
                })
        }
    }

    /// Whether a page of this section starting at `start` with `count` rows and one more can be
    /// too large for a section of its own.
    // Only these sections have a size of their own. The rows of another were read for the
    // requested window alone, so a trial could ask for one that wasn't (#1966).
    fn has_own_size(&self, start: usize, count: usize) -> bool {
        self.allows_from(start, count)
            && (self.aspect == "source" || (self.architecture && count > 0))
    }

    /// Whether `page` is larger than a section may be.
    fn over_own_size(&self, page: &Value) -> Result<bool> {
        if self.aspect == "source" {
            let bytes: usize = page["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| row["row"]["text"].as_str().unwrap_or_default().len())
                .sum();
            return Ok(bytes > 16384);
        }
        Ok(serde_json::to_vec(page)?.len() > architecture::PAGE_BYTES)
    }

    fn budget_omission(&self, page: &mut Value, next: usize) -> Value {
        // #1744: `partial` of the workspace's apps is only about coverage.
        // #1972: a compact call list says how it stands in its status.
        let calls = matches!(self.rows, Rows::Incoming { .. } | Rows::Outgoing { .. });
        if !(calls && self.compact) && !matches!(self.rows, Rows::Workspace { .. }) {
            page["meta"]["labels"]["partial"] = json!(true);
        }
        page["meta"]["labels"]["truncated"] = json!(true);
        page["meta"]["labels"]["truncationReason"] = json!("response_bytes");
        let offset = match &self.rows {
            Rows::References(list) => list.position(next),
            _ => next,
        };
        json!({"aspect":self.aspect,"reason":"over_budget","offset":offset,
            "count":self.total()-next})
    }
}

/// The pages of one section that fitting an answer tries. A page depends only on its range and
/// hints, and fitting one section asks for the same pages of the others again, so the last ones
/// are kept (#2183).
///
/// That bounds their number, not their bytes: each is a page that fits, or one with at most 65
/// rows more that was too large.
struct Trials<'a> {
    section: &'a Section,
    tiers: &'a projection::Tiers,
    kept: std::collections::VecDeque<Trial>,
}

#[cfg(test)]
thread_local! {
    /// The pages projected to fit answers on this thread.
    static PROJECTED: std::cell::RefCell<Vec<(&'static str, std::ops::Range<usize>, usize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

struct Trial {
    range: std::ops::Range<usize>,
    hints: usize,
    page: Value,
    /// Set once asked for.
    over_own_size: Option<bool>,
}

impl<'a> Trials<'a> {
    /// The page that fits, the one that is tried, and the size trial of each.
    const KEPT: usize = 4;

    fn new(section: &'a Section, tiers: &'a projection::Tiers) -> Self {
        Self {
            section,
            tiers,
            kept: Default::default(),
        }
    }

    fn trial(
        &mut self,
        range: std::ops::Range<usize>,
        hints: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<&mut Trial> {
        let kept = self
            .kept
            .iter()
            .position(|trial| trial.range == range && trial.hints == hints);
        let trial = match kept.and_then(|index| self.kept.remove(index)) {
            Some(trial) => trial,
            None => {
                #[cfg(test)]
                PROJECTED.with_borrow_mut(|all| {
                    all.push((self.section.aspect, range.clone(), hints));
                });
                Trial {
                    page: self
                        .section
                        .project_range(range.clone(), self.tiers, hints, check)?,
                    range,
                    hints,
                    over_own_size: None,
                }
            }
        };
        self.kept.truncate(Self::KEPT - 1);
        self.kept.push_front(trial);
        Ok(&mut self.kept[0])
    }

    /// The section's page of `count` rows.
    fn page(
        &mut self,
        count: usize,
        hints: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Value> {
        let start = self.section.offset;
        Ok(self.trial(start..start + count, hints, check)?.page.clone())
    }

    /// Whether the section's page of `count` rows ends there because one more makes it larger
    /// than a section may be.
    fn page_limited(
        &mut self,
        count: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.page_limited_from(self.section.offset, count, check)
    }

    /// `page_limited` for a page of this section starting at `start`.
    fn page_limited_from(
        &mut self,
        start: usize,
        count: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        let section = self.section;
        if !section.has_own_size(start, count) {
            return Ok(false);
        }
        let trial = self.trial(start..start + count + 1, 0, check)?;
        if let Some(over) = trial.over_own_size {
            return Ok(over);
        }
        let over = section.over_own_size(&trial.page)?;
        trial.over_own_size = Some(over);
        Ok(over)
    }
}

/// A rules section's page: checker rows with the page's own bases, hints and labels.
fn check_page(
    rows: Vec<Value>,
    payload: &Value,
    arguments: &serde_json::Map<String, Value>,
    explained: bool,
    meta: &mut Value,
) -> Result<Vec<Value>> {
    let fields = |tag: &str| match tag {
        "rule_instance" => Some("instances"),
        "rule_test_only" => Some("testOnly"),
        "rule_unassigned" => Some("unassigned"),
        "rule_external_package" => Some("externalPackages"),
        _ => None,
    };
    let retained: Vec<_> = rows
        .iter()
        .filter_map(|row| fields(row["type"].as_str()?).map(|field| (field, row["row"].clone())))
        .collect();
    let mut projected = if explained {
        architecture::retained_explain(payload, &retained)
    } else {
        architecture::retained_check(payload, &retained)
    };
    architecture::next_call_context(&mut projected, arguments);
    meta["rules"]["semanticBases"] = projected["semanticBases"].clone();
    let semantic = architecture::retained_semantic_evidence(&retained)
        || rows.iter().any(|row| {
            row["type"] == "observed_user"
                && row["row"]["value"]["semanticSites"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
        });
    meta["labels"] = label_union(&meta["labels"], &structural_labels(semantic))?;
    let mut positions = BTreeMap::<&str, usize>::new();
    Ok(rows
        .iter()
        .map(|row| {
            if let Some(field) = row["type"].as_str().and_then(fields) {
                let position = positions.entry(field).or_default();
                let value = projected[field][*position].clone();
                *position += 1;
                tagged(row["type"].as_str().expect("closed row tag"), value)
            } else {
                row.clone()
            }
        })
        .collect())
}

/// #1903: a grouped instance's `declarationGroups`, cut from the groups read from the
/// section's offset on to the page's `range` of them. Its counts follow the cut.
fn cut_groups(row: &mut Value, read_from: usize, range: &std::ops::Range<usize>) -> Result<()> {
    let summary = &mut row["declarationGroups"];
    let number = |value: &Value| {
        value
            .as_u64()
            .context("store_unavailable: rule group count absent")
    };
    let total = number(&summary["totalGroups"])? as usize;
    let references = number(&summary["referenceCount"])?;
    let groups = summary["groups"]
        .as_array_mut()
        .context("store_unavailable: rule groups absent")?;
    groups.truncate(range.end - read_from);
    groups.drain(..(range.start - read_from).min(groups.len()));
    let listed = groups.len();
    let mut shown = 0;
    for group in groups.iter() {
        shown += number(&group["referenceCount"])?;
    }
    summary["offset"] = json!(range.start);
    summary["nextOffset"] = json!((range.end < total).then_some(range.end));
    summary["omittedGroups"] = json!(total - listed);
    summary["omittedReferences"] = json!(references - shown);
    Ok(())
}

pub(super) fn label_union(first: &Value, second: &Value) -> Result<Value> {
    merge_labels(&[
        json!({"meta":{"labels":first}}),
        json!({"meta":{"labels":second}}),
    ])
}

fn merge_labels(sections: &[Value]) -> Result<Value> {
    let mut combined = labels();
    let mut warnings: BTreeMap<(usize, Option<String>), (Value, Vec<String>)> = BTreeMap::new();
    let mut statuses: BTreeMap<String, Value> = BTreeMap::new();
    for section in sections {
        let label = &section["meta"]["labels"];
        for warning in label["warnings"].as_array().into_iter().flatten() {
            let rank = super::short::CODES
                .iter()
                .position(|code| Some(*code) == warning["code"].as_str())
                .ok_or_else(|| anyhow::anyhow!("store_unavailable: invalid explore warning"))?;
            let key = (rank, warning["provenanceId"].as_str().map(str::to_owned));
            let message = warning["message"].as_str().unwrap_or_default().to_owned();
            if let Some((previous, messages)) = warnings.get_mut(&key) {
                if !messages.contains(&message) {
                    messages.push(message);
                    previous["message"] = json!(messages.join("; "));
                }
                // #1852: a compact warning's count sums its sections' counts.
                if let (Some(first), Some(second)) =
                    (previous["count"].as_u64(), warning["count"].as_u64())
                {
                    previous["count"] = json!(first + second);
                }
            } else {
                warnings.insert(key, (warning.clone(), vec![message]));
            }
        }
        for status in label["semanticStatus"].as_array().into_iter().flatten() {
            let language = status["language"].as_str().unwrap_or_default().to_owned();
            if let Some(old) = statuses.insert(language, status.clone()) {
                ensure!(
                    old == *status,
                    "store_unavailable: conflicting explore semantic status"
                );
            }
        }
        for field in ["partial", "truncated"] {
            if label[field] == true {
                combined[field] = json!(true);
            }
        }
        let priority = |value: &Value| match value.as_str() {
            Some("response_bytes") => 3,
            Some("limit") => 2,
            Some("callee_text") => 1,
            _ => 0,
        };
        if priority(&label["truncationReason"]) > priority(&combined["truncationReason"]) {
            combined["truncationReason"] = label["truncationReason"].clone();
        }
    }
    combined["warnings"] = warnings.into_values().map(|(warning, _)| warning).collect();
    combined["semanticStatus"] = crate::semantic_records::LANGUAGE_ORDER
        .iter()
        .filter_map(|language| statuses.remove(*language))
        .collect();
    Ok(combined)
}

/// How a call selects one of an ambiguity answer's endpoint candidates (#1783).
const SELECT_ENDPOINT: &str = "To select an endpoint, repeat the call with kind \"endpoint\", instance set to its identity, and expectedBasis set to this answer's basis";

/// The response frame a `detail:"full"` answer stays under (#1699): below the 51,200-byte
/// tool-output cap of a code-mode host. Rows past it are cut as at the wire bound, with the
/// section's `nextOffset` and an `over_budget` omission. Compact answers keep the wire bound.
pub(super) const FULL_FRAME_BYTES: usize = 49_152;

/// The answer text a compact page grows to for a `--text-results` client (#1852). Such a client
/// may cut a tool result it shows inline at 10,240 bytes; the rest leaves room for what the
/// client writes around it.
pub(in crate::mcp) const TEXT_PAGE_BYTES: usize = 9_728;

/// #2046: a warning of the whole answer. It isn't one of a section's codes, so it explains no
/// section's `partial`.
const EDITS_NOT_INDEXED: (&str, &str) = (
    "editsNotIndexed",
    "The index this answer read may not reflect files on disk. Trellis had not finished checking \
     them when it started the read.",
);

pub(super) struct Frame<'a> {
    pub id: &'a Value,
    pub root: &'a std::path::Path,
    pub sampled: bool,
    /// #2046: a check of the files on disk was still due before the read.
    pub edits_not_indexed: bool,
    pub pin: crate::model::IndexPin,
    pub modern: bool,
    pub tiers: &'a projection::Tiers,
    /// `detail:"compact"`, bounded by the wire; full detail is bounded by `FULL_FRAME_BYTES`.
    pub compact: bool,
    /// The client's relay shows the model the answer's text (#1825): a compact page stops
    /// growing at `TEXT_PAGE_BYTES`.
    pub text_results: bool,
}

impl Frame<'_> {
    fn envelope(&self, data: Value, sections: &[Value]) -> Result<Value> {
        let mut envelope = merge_labels(sections)?;
        envelope["schemaVersion"] = json!(1);
        envelope["requestId"] = self.id.clone();
        envelope["workspace"] = json!(self.root);
        envelope["catchingUp"] = json!(self.sampled);
        envelope["basis"] = json!({"indexGeneration":self.pin.index_generation.to_string(),
            "indexRevision":self.pin.index_revision});
        envelope["data"] = data;
        if self.edits_not_indexed
            && let Some(warnings) = envelope["warnings"].as_array_mut()
        {
            let (code, message) = EDITS_NOT_INDEXED;
            warnings.push(if self.compact {
                json!({"code":code})
            } else {
                json!({"code":code,"message":message,"provenanceId":null})
            });
        }
        if self.compact {
            super::short::finish(&mut envelope);
        }
        Ok(envelope)
    }

    /// Whether a page that `fits` may also hold its last added row, one of `rows`: a compact
    /// page of a text client stays within its target, but always takes one row (#1852).
    fn grows(&self, envelope: &Value, rows: usize) -> bool {
        self.fits(envelope)
            && (!self.text_results
                || !self.compact
                || rows <= 1
                || serde_json::to_vec(envelope).is_ok_and(|text| text.len() <= TEXT_PAGE_BYTES))
    }

    fn fits(&self, envelope: &Value) -> bool {
        let result = tools::result(NAME, envelope.clone(), self.modern);
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":self.id,"result":result})).is_ok_and(
            |bytes| {
                bytes.len()
                    < if self.compact {
                        wire::RESPONSE_BYTES
                    } else {
                        FULL_FRAME_BYTES
                    }
            },
        )
    }

    pub fn candidates(&self, candidates: &[Value], offset: usize, limit: usize) -> Result<Value> {
        ensure!(
            offset <= candidates.len(),
            "range_too_large: candidate offset"
        );
        let mut count = 0;
        let build = |count| -> Result<Value> {
            let mut listed = candidates[offset..offset + count].to_vec();
            // #1783: routes can share one literal, so the page says how to select one.
            if let Some(route) = listed.iter_mut().find(|row| row["kind"] == "endpoint") {
                route["note"] = json!(SELECT_ENDPOINT);
            }
            let mut envelope=self.envelope(json!({"resolved":null,
                "candidates":listed,"sections":[],"omitted":[],
                "page":{"offset":offset,"nextOffset":(offset+count<candidates.len()).then_some(offset+count),
                    "total":candidates.len()}}),&[])?;
            if offset + count < candidates.len() {
                envelope["partial"] = json!(true);
                envelope["truncated"] = json!(true);
                envelope["truncationReason"] = json!(if count < limit {
                    "response_bytes"
                } else {
                    "limit"
                });
            }
            Ok(envelope)
        };
        while count < limit && offset + count < candidates.len() {
            if !self.grows(&build(count + 1)?, count + 1) {
                break;
            }
            count += 1;
        }
        ensure!(
            count > 0 || offset == candidates.len(),
            "range_too_large: candidate exceeds frame"
        );
        let envelope = build(count)?;
        ensure!(self.fits(&envelope), "range_too_large: candidate frame");
        Ok(envelope)
    }

    pub fn sections(
        &self,
        resolved: &Value,
        sections: &[Section],
        omitted: &[Value],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Value> {
        for section in sections {
            ensure!(
                section.offset <= section.total(),
                "range_too_large: section offset"
            );
            if matches!(section.rows, Rows::Workspace { .. }) {
                ensure!(
                    serde_json::to_vec(&section.project(0, self.tiers, 0, check)?)?.len()
                        <= architecture::PAGE_BYTES,
                    "range_too_large: workspace fixed rows exceed section"
                );
            }
        }
        let mut counts = vec![0; sections.len()];
        let mut hints = vec![0; sections.len()];
        let mut trials: Vec<_> = sections
            .iter()
            .map(|section| Trials::new(section, self.tiers))
            .collect();
        let build = |trials: &mut [Trials<'_>],
                     counts: &[usize],
                     blocked: &[bool],
                     hints: &[usize],
                     check: &mut dyn FnMut() -> Result<()>|
         -> Result<Value> {
            let mut projected = Vec::new();
            let mut omissions = omitted.to_vec();
            for (index, section) in sections.iter().enumerate() {
                let mut page = trials[index].page(counts[index], hints[index], check)?;
                if blocked[index]
                    || (section.allows(counts[index])
                        && !trials[index].page_limited(counts[index], check)?)
                {
                    omissions
                        .push(section.budget_omission(&mut page, section.offset + counts[index]));
                }
                projected.push(page);
            }
            omissions.sort_by_key(|omission| {
                ASPECTS
                    .iter()
                    .position(|aspect| Some(*aspect) == omission["aspect"].as_str())
                    .unwrap_or(ASPECTS.len())
            });
            self.envelope(
                json!({"resolved":resolved,"candidates":[],"sections":projected,
                "omitted":omissions,"page":{"offset":0,"nextOffset":null,"total":sections.len()}}),
                &projected,
            )
        };
        let mut blocked = vec![false; sections.len()];
        ensure!(
            self.fits(&build(&mut trials, &counts, &blocked, &hints, check)?),
            "range_too_large: section descriptors exceed frame"
        );
        // #1852: short rows make long pages, and each trial projects the whole page again, so a
        // round adds `step` rows to each section: twice as many after a round that fits, half
        // after one that doesn't. The sections grow together, and a page ends only at a single
        // row that doesn't fit.
        // Full detail grows a row at a time, so its pages stay as they were.
        let most = if self.compact {
            64 / sections.len().max(1)
        } else {
            1
        };
        let mut step = 1;
        loop {
            let (mut advanced, mut cut) = (false, false);
            for (index, section) in sections.iter().enumerate() {
                check()?;
                if blocked[index] {
                    continue;
                }
                let rows = (0..step)
                    .take_while(|more| section.allows(counts[index] + more))
                    .count();
                if rows == 0 {
                    continue;
                }
                if trials[index].page_limited(counts[index] + rows - 1, check)? {
                    cut |= rows > 1;
                    continue;
                }
                counts[index] += rows;
                if self.grows(
                    &build(&mut trials, &counts, &blocked, &hints, check)?,
                    counts.iter().sum(),
                ) {
                    advanced = true;
                    continue;
                }
                counts[index] -= rows;
                if rows > 1 {
                    cut = true;
                    continue;
                }
                // Test the blocked row as its own one-aspect continuation would page it, with
                // the same page-local closure. When that page may take another row, by the
                // page's own `allows` and `page_limited` from the row's offset, the next row
                // is cut by bytes, so the page carries the byte-cut labels and the
                // `over_budget` omission (#1699): a probe without them can pass where the page
                // can't. Otherwise the page ends at its limit and carries neither.
                let offset = section.offset + counts[index];
                let next = offset + 1;
                let continues = section.allows_from(offset, 1)
                    && !trials[index].page_limited_from(offset, 1, check)?;
                let mut row = section.project_range(offset..next, self.tiers, 0, check)?;
                let omitted_aspect = |aspect| {
                    if aspect != section.aspect {
                        Some(json!({"aspect":aspect,"reason":"not_requested"}))
                    } else if continues {
                        Some(section.budget_omission(&mut row, next))
                    } else {
                        None
                    }
                };
                let alone_omitted: Vec<_> =
                    ASPECTS.iter().copied().filter_map(omitted_aspect).collect();
                let envelope = self.envelope(
                    json!({"resolved":resolved,"candidates":[],"sections":[row],
                    "omitted":alone_omitted,"page":{"offset":0,"nextOffset":null,"total":1}}),
                    std::slice::from_ref(&row),
                )?;
                ensure!(
                    self.fits(&envelope),
                    "range_too_large: required explore row exceeds frame"
                );
                blocked[index] = true;
            }
            if cut {
                step /= 2;
            } else if advanced {
                step = (step * 2).min(most);
            } else {
                break;
            }
        }
        // A one-section page always advances (#1699): a section cut by bytes before its first
        // row would answer with its own offset as `nextOffset`, and following it repeats the
        // call. That row is refused instead. A section of a larger page may still be cut
        // there, because its one-section continuation then advances or refuses.
        ensure!(
            !(sections.len() == 1 && blocked[0] && counts[0] == 0),
            "range_too_large: required explore row exceeds frame"
        );
        for (index, section) in sections.iter().enumerate() {
            let Rows::Outgoing { facts, .. } = &section.rows else {
                continue;
            };
            let range = section.offset..section.offset + counts[index];
            let maximum: usize = facts.calls
                [range.start.min(facts.calls.len())..range.end.min(facts.calls.len())]
                .iter()
                .map(|call| call.selected.candidates.len())
                .sum();
            while hints[index] < maximum {
                check()?;
                hints[index] += 1;
                let trial = build(&mut trials, &counts, &blocked, &hints, check)?;
                let result = tools::result(NAME, trial.clone(), self.modern);
                let bytes =
                    serde_json::to_vec(&json!({"jsonrpc":"2.0","id":self.id,"result":result}))?
                        .len()
                        + 1;
                // A hint is optional, so it never exceeds a text page, whatever its rows.
                if bytes > architecture::PAGE_BYTES || !self.grows(&trial, usize::MAX) {
                    hints[index] -= 1;
                    break;
                }
            }
        }
        let envelope = build(&mut trials, &counts, &blocked, &hints, check)?;
        ensure!(self.fits(&envelope), "range_too_large: explore frame");
        Ok(envelope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;

    #[test]
    fn check_rows_tags_only_the_projected_window_after_composite_rows() {
        let governance = tagged("governance", json!({"rule":"layering"}));
        let user = tagged("observed_user", json!({"value":{"semanticSites":0}}));
        let source = json!({"identity":{"ordinal":0},"name":"source"});
        let destination = json!({"identity":{"ordinal":1},"name":"destination"});
        let mut payload = json!({
            "instances":[{"status":"unknown","rule":"layering"}],
            "testOnly":[{"status":"conforms","rule":"layering"}],
            "unassigned":[{"path":"src/unassigned.rs"}],
            "externalPackages":[{"name":"external"}]
        });
        let rows = CheckRows {
            rows: vec![governance.clone(), user.clone()],
            checker: architecture::take_check_rows(&mut payload),
            at: 1,
            dependencies: vec![crate::architecture_read::ArchitectureDependency {
                source: 0,
                destination: 1,
                source_app: Some(2),
                destination_app: None,
            }],
            layers: vec![source.clone(), destination.clone()],
            configuration: None,
        };
        assert_eq!(rows.len(), 7);
        assert_eq!(rows.row(0), governance);
        let window: Vec<_> = (1..5).map(|index| rows.row(index)).collect();
        assert_eq!(
            window,
            [
                tagged(
                    "configured_dependency",
                    json!({"source":source,"destination":destination,
                        "sourceApp":{"ordinal":2,"configuration":null},"destinationApp":null}),
                ),
                user,
                tagged("rule_instance", rows.checker[0].1.clone()),
                tagged("rule_test_only", rows.checker[1].1.clone()),
            ]
        );
        let tags: Vec<_> = (0..rows.len()).map(|index| rows.tag(index)).collect();
        assert_eq!(
            tags,
            [
                "governance",
                "configured_dependency",
                "observed_user",
                "rule_instance",
                "rule_test_only",
                "rule_unassigned",
                "rule_external_package"
            ]
        );
        assert!(
            rows.checker
                .iter()
                .all(|(_, row)| row.get("type").is_none())
        );
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn explore_rejects_a_reference_page_when_the_first_proof_cannot_fit() {
        reference_frame_cases(false);
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn explore_measures_an_isolated_reference_with_its_continuation() {
        reference_frame_cases(true);
    }

    #[test]
    #[cfg(feature = "test-support")]
    fn explore_measures_the_last_native_row_with_its_reference_continuation() {
        use crate::graph_query::GraphDirection::Callees;
        use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

        let fixture = ReferenceFixture::new();
        let read = fixture.store.evidence_response().unwrap();
        let mut check = || Ok(());
        let facts = read
            .mcp_native_outgoing(
                &fixture.caller.syntax_id,
                Some(fixture.pin),
                None,
                &std::time::Instant::now,
                std::time::Instant::now() + crate::testing::HANG_BACKSTOP,
                &mut check,
            )
            .unwrap()
            .unwrap();
        let offset = facts
            .calls
            .len()
            .checked_sub(1)
            .expect("native control call");
        let relation = fixture.relation(
            fixture.pin,
            Callees,
            &[&fixture.caller],
            &Default::default(),
        );
        let frame = Frame {
            id: &json!(1),
            root: std::path::Path::new("/workspace"),
            sampled: false,
            edits_not_indexed: false,
            pin: fixture.pin,
            modern: true,
            tiers: &Default::default(),
            compact: true,
            text_results: false,
        };
        let omitted: Vec<_> = ASPECTS
            .iter()
            .filter(|&&aspect| aspect != "callees")
            .map(|aspect| json!({"aspect":aspect,"reason":"not_requested"}))
            .collect();
        for compact in [false, true] {
            let semantic = read
                .mcp_native_call_semantics(
                    None,
                    &fixture.caller.document,
                    facts.calls.iter().map(|row| &row.selected.call),
                    std::iter::empty(),
                    &mut check,
                )
                .unwrap();
            let mut section = Section {
                aspect: "callees",
                rows: Rows::Outgoing {
                    tally: projection::tally_callees(facts.calls.len(), &semantic),
                    facts: Box::new(facts.clone()),
                    semantic,
                    references: relation.clone(),
                },
                meta: meta(),
                compact,
                offset,
                limit: 1,
                architecture: false,
                no_file: Vec::new(),
                pinned: true,
            };
            let resolved = |padding: usize| {
                json!({"kind":"symbol","path":fixture.caller.document.path,
                "displayKey":"x".repeat(padding)})
            };
            let page = section.project(1, frame.tiers, 0, &mut || Ok(())).unwrap();
            assert_eq!(page["rows"][0]["type"], "outgoing_call");
            assert_eq!(page["page"]["nextOffset"], offset + 1);
            assert_eq!(page["page"]["total"], offset + 2);
            let first = frame
                .envelope(
                    json!({"resolved":resolved(0),"candidates":[],"sections":[page],
                        "omitted":omitted,"page":{"offset":0,"nextOffset":null,"total":1}}),
                    &[page],
                )
                .unwrap();
            let bytes = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":frame.id,
                "result":tools::result(NAME,first,frame.modern)}))
            .unwrap()
            .len();
            let resolved = resolved(wire::RESPONSE_BYTES - 1 - bytes);
            // At limit one the continuation carries no byte omission and fits.
            assert!(
                frame
                    .sections(
                        &resolved,
                        std::slice::from_ref(&section),
                        &omitted,
                        &mut check
                    )
                    .is_ok()
            );
            section.limit = 2;
            let error = match frame.sections(&resolved, &[section], &omitted, &mut check) {
                Err(error) => error,
                Ok(answer) => panic!(
                    "expected a bounded refusal, got page {}",
                    answer["data"]["sections"][0]["page"]
                ),
            };
            assert_eq!(
                error.to_string(),
                "range_too_large: required explore row exceeds frame"
            );
        }
    }

    #[cfg(feature = "test-support")]
    fn reference_frame_cases(near_cap: bool) {
        use crate::graph_query::GraphDirection::Callees;
        use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

        let fixture = ReferenceFixture::new();
        let read = fixture.store.evidence_response().unwrap();
        let mut check = || Ok(());
        let facts = read
            .mcp_native_outgoing(
                &fixture.caller.syntax_id,
                Some(fixture.pin),
                None,
                &std::time::Instant::now,
                std::time::Instant::now() + crate::testing::HANG_BACKSTOP,
                &mut check,
            )
            .unwrap()
            .unwrap();
        let references = fixture.relation(
            fixture.pin,
            Callees,
            &[&fixture.caller],
            &Default::default(),
        );
        let offset = facts.calls.len();
        let frame = Frame {
            id: &json!(1),
            root: std::path::Path::new("/workspace"),
            sampled: false,
            edits_not_indexed: false,
            pin: fixture.pin,
            modern: true,
            tiers: &Default::default(),
            compact: true,
            text_results: false,
        };
        let resolved = json!({"kind":"symbol","path":fixture.caller.document.path});
        // A compact row carries no proof (#1852), so only a full one outgrows the frame by it.
        let compact = false;
        let semantic = read
            .mcp_native_call_semantics(
                None,
                &fixture.caller.document,
                facts.calls.iter().map(|row| &row.selected.call),
                std::iter::empty(),
                &mut check,
            )
            .unwrap();
        let mut section = Section {
            aspect: "callees",
            rows: Rows::Outgoing {
                tally: projection::tally_callees(facts.calls.len(), &semantic),
                facts: Box::new(facts.clone()),
                semantic,
                references: references.clone(),
            },
            meta: meta(),
            compact,
            offset,
            limit: if near_cap { 2 } else { 1 },
            architecture: false,
            no_file: Vec::new(),
            pinned: true,
        };
        let padding = |section: &mut Section, bytes| {
            let Rows::Outgoing { references, .. } = &mut section.rows else {
                unreachable!()
            };
            let dependencies = &mut references.groups[0][0]
                .provenance
                .basis
                .as_mut()
                .unwrap()
                .lookup_dependencies;
            dependencies.last_mut().unwrap().clear();
            dependencies
                .last_mut()
                .unwrap()
                .push_str(&"x".repeat(bytes));
        };
        let Rows::Outgoing { references, .. } = &mut section.rows else {
            unreachable!()
        };
        if near_cap {
            let mut second = references.groups[0][0].clone();
            second.provenance.id.push_str("-second");
            second.fact.provenance_id.push_str("-second");
            references.groups[0].push(second);
            references.totals[0] += 1;
        }
        references.groups[0][0]
            .provenance
            .basis
            .as_mut()
            .unwrap()
            .lookup_dependencies
            .push(String::new());
        let not_requested: Vec<_> = ASPECTS
            .iter()
            .filter(|aspect| **aspect != "callees")
            .map(|aspect| json!({"aspect":aspect,"reason":"not_requested"}))
            .collect();
        let first_without_omission = |section: &Section| {
            let row = section.project(1, frame.tiers, 0, &mut || Ok(())).unwrap();
            frame
                .envelope(
                    json!({"resolved":resolved,"candidates":[],"sections":[row],
                    "omitted":not_requested,"page":{"offset":0,"nextOffset":null,"total":1}}),
                    &[row],
                )
                .unwrap()
        };
        let bytes_without_padding = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":frame.id,
                "result":tools::result(NAME,first_without_omission(&section),frame.modern)}))
        .unwrap()
        .len();
        padding(
            &mut section,
            if near_cap {
                wire::RESPONSE_BYTES - 1 - bytes_without_padding
            } else {
                wire::RESPONSE_BYTES
            },
        );
        if near_cap {
            let alone = first_without_omission(&section);
            assert!(frame.fits(&alone));
            assert_eq!(
                alone["data"]["sections"][0]["page"]["nextOffset"],
                offset + 1
            );
        }
        let error = frame
            .sections(
                &resolved,
                std::slice::from_ref(&section),
                &not_requested,
                &mut check,
            )
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "range_too_large: required explore row exceeds frame"
        );
        if near_cap {
            // Make the isolated continuation pageable, but leave insufficient space
            // beside a requested source descriptor in a composite response.
            padding(
                &mut section,
                wire::RESPONSE_BYTES - bytes_without_padding - 150,
            );
            let isolated = frame
                .sections(
                    &resolved,
                    std::slice::from_ref(&section),
                    &not_requested,
                    &mut check,
                )
                .unwrap();
            assert_eq!(
                isolated["data"]["sections"][0]["page"]["nextOffset"],
                offset + 1
            );
            let source = Section {
                aspect: "source",
                rows: Rows::Values(vec![]),
                meta: json!({"labels":labels(),"source":{"descriptor":"x".repeat(500)}}),
                compact,
                offset: 0,
                limit: 2,
                architecture: false,
                no_file: Vec::new(),
                pinned: true,
            };
            let envelope = frame
                .sections(&resolved, &[section, source], &[], &mut check)
                .unwrap();
            assert_eq!(envelope["data"]["sections"][0]["rows"], json!([]));
            assert_eq!(
                envelope["data"]["sections"][0]["page"]["nextOffset"],
                offset
            );
            assert_eq!(envelope["data"]["omitted"][0]["reason"], "over_budget");
        }
    }

    /// #1638: a callers page whose name matches all point elsewhere is empty, yet its
    /// `meta.native.incoming` says how many were left out, in `pointsElsewhereOmitted` and
    /// `bindingMatches.pointsElsewhere` (the #1584 four-zero rule's exception).
    #[test]
    fn explore_all_points_elsewhere_callers_page_is_empty_and_counted() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("defs/other.rs", "fn Target() {}\n"),
                ("src/b_else.rs", "fn B() { Target(); }\n"),
                ("src/d_else.rs", "fn D() { Target(); }\n"),
            ],
            &[
                (
                    "src/b_else.rs",
                    "external:rust-analyzer cargo std 1.0.0 Target().",
                ),
                (
                    "src/d_else.rs",
                    "external:rust-analyzer cargo std 1.0.0 Target().",
                ),
            ],
        );
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let facts = read
            .mcp_native_incoming(&root.syntax_id, Some(fixture.pin), None, None, &mut || {
                Ok(())
            })
            .unwrap()
            .unwrap();
        assert!(facts.relation.calls.is_empty());
        let semantic = read
            .mcp_native_call_semantics(
                None,
                &root.document,
                std::iter::empty(),
                std::iter::empty(),
                &mut || Ok(()),
            )
            .unwrap();
        let section = Section {
            aspect: "callers",
            rows: Rows::Incoming {
                tally: projection::tally_callers(&facts.relation, &semantic),
                facts: Box::new(facts),
                semantic,
                keys: BTreeMap::new(),
                references: McpReferenceRelation {
                    groups: Vec::new(),
                    totals: Vec::new(),
                    call_totals: Vec::new(),
                    candidate_calls: Default::default(),
                    offset: 0,
                    unmeasured: Default::default(),
                },
                uses: None,
            },
            meta: meta(),
            compact: false,
            offset: 0,
            limit: 6,
            architecture: false,
            no_file: Vec::new(),
            pinned: true,
        };
        let page = section
            .project(0, &Default::default(), 0, &mut || Ok(()))
            .unwrap();
        assert_eq!(page["rows"], json!([]), "{page}");
        let incoming = &page["meta"]["native"]["incoming"];
        assert_eq!(incoming["pointsElsewhereOmitted"], 2, "{page}");
        assert!(incoming.get("boundElsewhereOmitted").is_none(), "{page}");
        assert_eq!(
            incoming["bindingMatches"],
            json!({"boundHere":0,"pointsHere":0,"pointsElsewhere":2,"noTarget":0}),
            "{page}"
        );
        assert_eq!(page["meta"]["native"]["documents"], json!([]), "{page}");
    }

    /// #1972: a page tries many row counts to fit its size, and none of them counts the whole
    /// list again.
    #[test]
    fn a_page_counts_its_whole_call_list_once() {
        const CALLS: usize = 40;
        let source = format!(
            "fn Target() {{}}\nfn Caller() {{ {}}}\n",
            "Target(); ".repeat(CALLS)
        );
        let fixture = PublishedFixture::new(&[("src/a.rs", &source)], &[]);
        let read = fixture.store.evidence_response().unwrap();
        let references = || McpReferenceRelation {
            groups: Vec::new(),
            totals: Vec::new(),
            call_totals: Vec::new(),
            candidate_calls: Default::default(),
            offset: 0,
            unmeasured: Default::default(),
        };
        let target = &fixture.declaration("src/a.rs", "Target").syntax_id;
        let mut facts = read
            .mcp_native_incoming(target, Some(fixture.pin), None, None, &mut || Ok(()))
            .unwrap()
            .unwrap();
        let semantic = read
            .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
            .unwrap();
        projection::take_tallied_for_tests();
        let callers = Rows::Incoming {
            tally: projection::tally_callers(&facts.relation, &semantic),
            facts: Box::new(facts),
            semantic,
            keys: BTreeMap::new(),
            references: references(),
            uses: None,
        };
        let caller = fixture.declaration("src/a.rs", "Caller");
        let facts = read
            .mcp_native_outgoing(
                &caller.syntax_id,
                Some(fixture.pin),
                None,
                &std::time::Instant::now,
                std::time::Instant::now() + crate::testing::HANG_BACKSTOP,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        let semantic = read
            .mcp_native_call_semantics(
                None,
                &caller.document,
                facts.calls.iter().map(|row| &row.selected.call),
                std::iter::empty(),
                &mut || Ok(()),
            )
            .unwrap();
        let callees = Rows::Outgoing {
            tally: projection::tally_callees(facts.calls.len(), &semantic),
            facts: Box::new(facts),
            semantic,
            references: references(),
        };
        assert_eq!(projection::take_tallied_for_tests(), 2 * CALLS);
        for (aspect, rows) in [("callers", callers), ("callees", callees)] {
            let mut section = Section {
                aspect,
                rows,
                meta: meta(),
                compact: false,
                offset: 0,
                limit: CALLS,
                architecture: false,
                no_file: Vec::new(),
                pinned: true,
            };
            let count = &mut || Ok(());
            for (compact, limit) in [(false, 5), (false, CALLS), (true, CALLS)] {
                (section.compact, section.limit) = (compact, limit);
                let frame = Frame {
                    id: &json!(1),
                    root: std::path::Path::new("/workspace"),
                    sampled: false,
                    edits_not_indexed: false,
                    pin: fixture.pin,
                    modern: true,
                    tiers: &Default::default(),
                    compact,
                    text_results: false,
                };
                let resolved = json!({"kind":"symbol","path":"src/a.rs"});
                let sections = std::slice::from_ref(&section);
                let answer = frame.sections(&resolved, sections, &[], count).unwrap();
                let rows = &answer["data"]["sections"][0]["rows"];
                assert!(rows.as_array().unwrap().len() > 1, "{answer}");
                assert_eq!(projection::take_tallied_for_tests(), 0, "{aspect} {limit}");
            }
        }
    }

    /// #2183: a kept page is the one a fresh projection gives, at any offset and for each number
    /// of hints.
    #[test]
    fn a_kept_page_is_the_one_projected_afresh() {
        let fixture = PublishedFixture::new(
            &[
                (
                    "src/a.rs",
                    "fn Caller() { Target(); Target(); Target(); Target(); }\n",
                ),
                ("src/b.rs", "fn Target() {}\n"),
                ("src/c.rs", "fn Target() {}\n"),
            ],
            &[],
        );
        let read = fixture.store.evidence_response().unwrap();
        let caller = fixture.declaration("src/a.rs", "Caller");
        let facts = read
            .mcp_native_outgoing(
                &caller.syntax_id,
                Some(fixture.pin),
                None,
                &std::time::Instant::now,
                std::time::Instant::now() + crate::testing::HANG_BACKSTOP,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        let semantic = read
            .mcp_native_call_semantics(
                None,
                &caller.document,
                facts.calls.iter().map(|row| &row.selected.call),
                std::iter::empty(),
                &mut || Ok(()),
            )
            .unwrap();
        let section = Section {
            aspect: "callees",
            rows: Rows::Outgoing {
                tally: projection::tally_callees(facts.calls.len(), &semantic),
                facts: Box::new(facts),
                semantic,
                references: McpReferenceRelation {
                    groups: Vec::new(),
                    totals: Vec::new(),
                    call_totals: Vec::new(),
                    candidate_calls: Default::default(),
                    offset: 0,
                    unmeasured: Default::default(),
                },
            },
            meta: meta(),
            compact: false,
            offset: 1,
            limit: 2,
            architecture: false,
            no_file: Vec::new(),
            pinned: true,
        };
        let tiers = projection::Tiers::default();
        let check = &mut || Ok(());
        let mut trials = Trials::new(&section, &tiers);
        let fresh: Vec<_> = (0..3)
            .map(|hints| section.project(2, &tiers, hints, check).unwrap())
            .collect();
        assert!(fresh[0] != fresh[1] && fresh[1] != fresh[2], "{fresh:?}");
        PROJECTED.take();
        for _ in 0..2 {
            for (hints, fresh) in fresh.iter().enumerate() {
                assert_eq!(trials.page(2, hints, check).unwrap(), *fresh);
            }
        }
        assert_eq!(PROJECTED.take().len(), 3);
    }

    /// #1972: pages of any size show each row of a call list once and in one order, with the
    /// producer calls between the proven native calls and the others. Pages of one row show the
    /// order; a longer page takes its native and producer rows apart, so those are compared as sets.
    #[test]
    fn a_call_list_pages_in_one_order_across_its_groups() {
        for (proven, native, calls) in [(2, 5, 3), (0, 3, 2), (3, 3, 2), (2, 4, 0)] {
            let stream = super::Stream {
                proven,
                native,
                calls,
                references: 2,
            };
            let mut expected: Vec<_> = (0..proven).map(|row| ("native", row)).collect();
            expected.extend((0..calls).map(|row| ("producer", row)));
            expected.extend((proven..native).map(|row| ("native", row)));
            expected.extend((calls..calls + 2).map(|row| ("producer", row)));
            assert_eq!(stream.len(), expected.len());
            for limit in 1..=stream.len() {
                for start in 0..stream.len() {
                    let page = start..(start + limit).min(stream.len());
                    let mut rows: Vec<_> =
                        stream.native(&page).map(|row| ("native", row)).collect();
                    rows.extend(stream.producer(&page).map(|row| ("producer", row)));
                    let mut listed = expected[page.clone()].to_vec();
                    rows.sort_unstable();
                    listed.sort_unstable();
                    assert_eq!(rows, listed, "{proven} {native} {calls} {page:?}");
                }
            }
        }
    }

    /// #1783 (owner answer 6): a caller that points elsewhere is left out only when its fresh
    /// binding proves its one other target. Every other name match is listed once. The
    /// expected relation is written out here, not read from the standalone tool. #1972: the callers
    /// proven here come first and the ones that may go elsewhere last, and every page counts them
    /// all; one read without `expectedBasis` says so.
    #[test]
    fn explore_callers_omit_only_proven_elsewhere_and_every_page_counts_them_all() {
        let sources = [
            ("a_here", "defs/target.rs", Some("boundHere")),
            ("b_fresh_elsewhere", "defs/other.rs", None),
            (
                "c_external",
                "external:rust-analyzer cargo std 1.0.0 Target().",
                None,
            ),
            (
                "d_dispatch",
                "dispatch:defs/other.rs",
                Some("pointsElsewhere"),
            ),
            (
                "e_ambiguous",
                "ambiguous:defs/target.rs|defs/other.rs",
                Some("noTarget"),
            ),
            ("f_unbound", "", Some("noTarget")),
            (
                "g_dispatch_here",
                "dispatch:defs/target.rs",
                Some("pointsHere"),
            ),
            (
                "h_stale_elsewhere",
                "defs/other.rs",
                Some("pointsElsewhere"),
            ),
            (
                "i_stale_external",
                "external:rust-analyzer cargo std 1.0.0 Target().",
                Some("pointsElsewhere"),
            ),
            (
                "j_possibly_external",
                "external:rust-analyzer cargo std 1.0.0 Target().",
                Some("pointsElsewhere"),
            ),
        ];
        let paths: Vec<_> = sources
            .iter()
            .map(|(name, ..)| format!("src/{name}.rs"))
            .collect();
        let mut files = vec![
            ("defs/target.rs", "fn Target() {}\n"),
            ("defs/other.rs", "fn Target() {}\n"),
        ];
        files.extend(
            paths
                .iter()
                .map(|path| (path.as_str(), "fn Caller() { Target(); }\n")),
        );
        let targets: Vec<_> = paths
            .iter()
            .zip(&sources)
            .filter(|(_, (_, target, _))| !target.is_empty())
            .map(|(path, (_, target, _))| (path.as_str(), *target))
            .collect();
        let fixture = PublishedFixture::new(&files, &targets);
        // A binding that is not fresh proves nothing, whatever it names.
        fixture.set_freshness("src/h_stale_elsewhere.rs", "stale");
        fixture.set_freshness("src/i_stale_external.rs", "stale");
        fixture.set_freshness("src/j_possibly_external.rs", "possiblyStale");
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let producer = Some(crate::store::mcp_read::explore_semantic_tests::PRODUCER);
        let order = [0, 6, 4, 5, 7, 8, 9, 3];
        let expected = order.map(|index: usize| {
            let (_, _, tag) = sources[index];
            (paths[index].clone(), tag.unwrap().to_owned())
        });
        let project = |offset: usize, limit: usize, pinned: bool| {
            let mut facts = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    producer,
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            let semantic = read
                .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
                .unwrap();
            let total = facts.relation.calls.len();
            assert_eq!(total, expected.len());
            let section = Section {
                aspect: "callers",
                rows: Rows::Incoming {
                    tally: projection::tally_callers(&facts.relation, &semantic),
                    facts: Box::new(facts),
                    semantic,
                    keys: BTreeMap::new(),
                    references: McpReferenceRelation {
                        groups: Vec::new(),
                        totals: Vec::new(),
                        call_totals: Vec::new(),
                        candidate_calls: Default::default(),
                        offset: 0,
                        unmeasured: Default::default(),
                    },
                    uses: None,
                },
                meta: meta(),
                compact: false,
                offset,
                limit,
                architecture: false,
                no_file: Vec::new(),
                pinned,
            };
            section
                .project(
                    limit.min(total - offset),
                    &Default::default(),
                    0,
                    &mut || Ok(()),
                )
                .unwrap()
        };
        let whole = project(0, 50, false);
        let listed: Vec<_> = whole["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let row = &row["row"];
                let documents = &whole["meta"]["native"]["documents"];
                let path = row["path"].as_str().map_or_else(
                    || {
                        documents[row["doc"].as_u64().unwrap() as usize]["document"]["path"]
                            .as_str()
                            .unwrap()
                            .to_owned()
                    },
                    str::to_owned,
                );
                (path, row["bindingMatch"].as_str().unwrap().to_owned())
            })
            .collect();
        assert_eq!(listed, expected, "{whole}");
        let incoming = &whole["meta"]["native"]["incoming"];
        assert_eq!(incoming["boundElsewhereOmitted"], 1, "{whole}");
        assert_eq!(incoming["pointsElsewhereOmitted"], 1, "{whole}");
        let completeness = &incoming["completeness"];
        assert_eq!(completeness["boundSites"], 1, "{whole}");
        assert_eq!(completeness["unprovenSites"], 7, "{whole}");
        // #1946: they are split by binding, and the callers left out as proven are in no count.
        // A stale binding is only `stale`, whatever its row points at.
        assert_eq!(
            completeness["unprovenBindings"],
            json!({"pointsHere":1,"pointsElsewhere":1,"noTarget":2,"stale":3}),
            "{whole}"
        );
        assert_eq!(completeness["status"], "listed", "{whole}");
        assert_eq!(completeness["reasons"], json!(["unprovenSites"]), "{whole}");
        for (offset, limit) in [(0, 2), (1, 2), (3, 50), (8, 1)] {
            for pinned in [true, false] {
                let page = project(offset, limit, pinned);
                let incoming = &page["meta"]["native"]["incoming"];
                for field in ["boundElsewhereOmitted", "pointsElsewhereOmitted"] {
                    assert_eq!(incoming[field], 1, "{page}");
                }
                let page = &incoming["completeness"];
                for field in ["boundSites", "unprovenSites", "unprovenBindings"] {
                    assert_eq!(page[field], completeness[field], "{offset} {field}: {page}");
                }
                let unchecked = offset > 0 && !pinned;
                assert_eq!(page["status"], if unchecked { "gaps" } else { "listed" });
                assert_eq!(
                    page["reasons"],
                    if unchecked {
                        json!(["basisNotPinned", "unprovenSites"])
                    } else {
                        json!(["unprovenSites"])
                    }
                );
                assert_eq!(
                    page["note"].as_str().unwrap().contains("expectedBasis"),
                    unchecked,
                    "{page}"
                );
            }
        }
    }

    /// #1972: a callers page that holds less than the relation still says how all of it stands,
    /// and its summary says which offset continues it. #1790: each page's first native call
    /// carries that status.
    #[test]
    fn explore_callers_page_summary_names_the_next_offset() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a.rs", "fn A() { Target(); }\n"),
                ("src/b.rs", "fn B() { Target(); }\n"),
            ],
            &[
                ("src/a.rs", "defs/target.rs"),
                ("src/b.rs", "defs/target.rs"),
            ],
        );
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let producer = Some(crate::store::mcp_read::explore_semantic_tests::PRODUCER);
        for (offset, more) in [(0, "; more rows: page with offset 1."), (1, "the name.")] {
            let mut facts = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    producer,
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            let semantic = read
                .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
                .unwrap();
            assert_eq!(facts.relation.calls.len(), 2);
            let section = Section {
                aspect: "callers",
                rows: Rows::Incoming {
                    tally: projection::tally_callers(&facts.relation, &semantic),
                    facts: Box::new(facts),
                    semantic,
                    keys: BTreeMap::new(),
                    references: McpReferenceRelation {
                        groups: Vec::new(),
                        totals: Vec::new(),
                        call_totals: Vec::new(),
                        candidate_calls: Default::default(),
                        offset: 0,
                        unmeasured: Default::default(),
                    },
                    uses: None,
                },
                meta: meta(),
                compact: false,
                offset,
                limit: 1,
                architecture: false,
                no_file: Vec::new(),
                pinned: true,
            };
            let page = section
                .project(1, &Default::default(), 0, &mut || Ok(()))
                .unwrap();
            let completeness = &page["meta"]["native"]["incoming"]["completeness"];
            assert_eq!(completeness["status"], "complete", "{page}");
            assert_eq!(completeness["reasons"], json!([]), "{page}");
            assert_eq!(completeness["truncated"], offset == 0, "{page}");
            let note = completeness["note"].as_str().unwrap();
            assert!(
                note.starts_with("All 2 retained native name matches are bound here"),
                "{page}"
            );
            assert!(note.ends_with(more), "{page}");
            assert_eq!(page["meta"]["labels"]["partial"], offset == 0, "{page}");
            // #1790: the page's one native call carries the section's status, scoped to its
            // native calls; the page is a cursor only.
            assert_eq!(
                page["rows"][0]["row"]["list"],
                json!({"scope":"nativeCalls","status":"complete",
                    "gapDocuments":completeness["gapDocuments"]}),
                "{page}"
            );
            assert_eq!(
                page["page"],
                json!({"offset":offset,"nextOffset":(offset == 0).then_some(1),"total":2}),
                "{page}"
            );
        }
    }

    /// #1966: with too many uses, the calls still page as they do without any, and each page's
    /// header says why no use is listed.
    #[test]
    fn explore_callers_page_the_calls_when_there_are_too_many_uses() {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a.rs", "fn A() { Target(); }\n"),
                ("src/b.rs", "fn B() { Target(); }\n"),
            ],
            &[
                ("src/a.rs", "defs/target.rs"),
                ("src/b.rs", "defs/target.rs"),
            ],
        );
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let producer = Some(crate::store::mcp_read::explore_semantic_tests::PRODUCER);
        for (compact, offset) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
            let mut facts = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    producer,
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            let semantic = read
                .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
                .unwrap();
            let callers = facts.relation.calls.iter().map(|call| &call.caller);
            let keys = read.mcp_stable_lookup_keys(callers, fixture.pin).unwrap();
            let section = Section {
                aspect: "callers",
                rows: Rows::Incoming {
                    tally: projection::tally_callers(&facts.relation, &semantic),
                    facts: Box::new(facts),
                    semantic,
                    keys,
                    references: McpReferenceRelation {
                        groups: Vec::new(),
                        totals: Vec::new(),
                        call_totals: Vec::new(),
                        candidate_calls: Default::default(),
                        offset: 0,
                        unmeasured: Default::default(),
                    },
                    uses: Some(Box::new(McpUses {
                        too_many: true,
                        unchecked_files: 1,
                        ..Default::default()
                    })),
                },
                meta: meta(),
                compact,
                offset,
                limit: 1,
                architecture: false,
                no_file: Vec::new(),
                pinned: true,
            };
            let page = section
                .project(1, &Default::default(), 0, &mut || Ok(()))
                .unwrap();
            assert_eq!(page["rows"].as_array().unwrap().len(), 1, "{page}");
            assert_eq!(
                page["page"],
                json!({"offset":offset,"nextOffset":(offset == 0).then_some(1),"total":2}),
                "{page}"
            );
            let mut header =
                json!({"notListed":"tooMany","filesNotChecked":1,"limits":["unresolvedUses"]});
            if compact {
                assert_eq!(page["meta"]["uses"], header, "{page}");
            } else {
                header["note"] = json!(format!("{USES_NOTE}. {TOO_MANY_USES_NOTE}"));
                assert_eq!(page["meta"]["native"]["incoming"]["uses"], header, "{page}");
            }
        }
    }

    /// #1795 P1: an Explore `callers` section carries the incoming answer's status and its reasons
    /// in its header and on its first native call, in both detail modes.
    #[test]
    fn explore_callers_carry_their_status_in_both_details() {
        let fixture = PublishedFixture::new(
            &[
                (
                    "src/lib.rs",
                    "pub fn open_store() {}\npub fn caller() { open_store(); }\n",
                ),
                (
                    "src/a.rs",
                    "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
                ),
            ],
            &[],
        );
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("src/lib.rs", "open_store");
        let producer = Some(crate::store::mcp_read::explore_semantic_tests::PRODUCER);
        for compact in [false, true] {
            let facts = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    producer,
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            let semantic = read
                .mcp_native_call_semantics(
                    producer,
                    &root.document,
                    facts.relation.calls.iter().map(|call| &call.call),
                    std::iter::empty(),
                    &mut || Ok(()),
                )
                .unwrap();
            let section = Section {
                aspect: "callers",
                rows: Rows::Incoming {
                    tally: projection::tally_callers(&facts.relation, &semantic),
                    facts: Box::new(facts),
                    semantic,
                    keys: BTreeMap::new(),
                    references: McpReferenceRelation {
                        groups: Vec::new(),
                        totals: Vec::new(),
                        call_totals: Vec::new(),
                        candidate_calls: Default::default(),
                        offset: 0,
                        unmeasured: Default::default(),
                    },
                    uses: None,
                },
                meta: meta(),
                compact,
                offset: 0,
                limit: 10,
                architecture: false,
                no_file: Vec::new(),
                pinned: true,
            };
            let page = section
                .project(1, &Default::default(), 0, &mut || Ok(()))
                .unwrap();
            let completeness = if compact {
                &page["meta"]["completeness"]
            } else {
                &page["meta"]["native"]["incoming"]["completeness"]
            };
            assert_eq!(completeness["scope"], "nativeCalls", "{page}");
            assert_eq!(completeness["status"], "listed", "{page}");
            assert_eq!(
                completeness["reasons"],
                json!(["unprovenSites", "macroText"]),
                "{page}"
            );
            assert_eq!(completeness["unprovenSites"], 1, "{page}");
            assert_eq!(completeness["macroText"], 1, "{page}");
            if compact {
                // The reasons say it, so no warning and no flag repeats it.
                assert_eq!(page["meta"]["labels"]["warnings"], json!([]), "{page}");
            } else {
                assert_eq!(
                    completeness["causes"],
                    json!([{"cause":"macroText","count":1}]),
                    "{page}"
                );
            }
            assert_eq!(page["meta"]["labels"]["partial"], !compact, "{page}");
            assert_eq!(
                page["rows"][0]["row"]["list"],
                json!({"scope":"nativeCalls","status":"listed","gapDocuments":1}),
                "{page}"
            );
        }
    }

    /// #1972: a page whose `paths` left no file to search says so beside its other reasons.
    #[test]
    fn explore_callers_without_a_file_say_so() {
        let fixture = PublishedFixture::new(
            &[(
                "src/lib.rs",
                "pub fn target() {}\npub fn caller() { target(); }\n",
            )],
            &[],
        );
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("src/lib.rs", "target");
        let producer = Some(crate::store::mcp_read::explore_semantic_tests::PRODUCER);
        for (no_file, reasons) in [
            (
                vec![NoFile {
                    pointer: Some("/native/incoming/completeness"),
                    code: "noFileSelected",
                    message: "No file.".to_owned(),
                }],
                json!(["basisNotPinned", "noFileSelected", "unprovenSites"]),
            ),
            (Vec::new(), json!(["basisNotPinned", "unprovenSites"])),
        ] {
            let facts = read
                .mcp_native_incoming(
                    &root.syntax_id,
                    Some(fixture.pin),
                    producer,
                    None,
                    &mut || Ok(()),
                )
                .unwrap()
                .unwrap();
            let semantic = read
                .mcp_native_call_semantics(
                    producer,
                    &root.document,
                    facts.relation.calls.iter().map(|call| &call.call),
                    std::iter::empty(),
                    &mut || Ok(()),
                )
                .unwrap();
            let section = Section {
                aspect: "callers",
                rows: Rows::Incoming {
                    tally: projection::tally_callers(&facts.relation, &semantic),
                    facts: Box::new(facts),
                    semantic,
                    keys: BTreeMap::new(),
                    references: McpReferenceRelation {
                        groups: Vec::new(),
                        totals: Vec::new(),
                        call_totals: Vec::new(),
                        candidate_calls: Default::default(),
                        offset: 0,
                        unmeasured: Default::default(),
                    },
                    uses: None,
                },
                meta: meta(),
                compact: true,
                offset: 1,
                limit: 10,
                architecture: false,
                no_file,
                pinned: false,
            };
            assert_eq!(section.total(), 1);
            let page = section
                .project(0, &Default::default(), 0, &mut || Ok(()))
                .unwrap();
            assert_eq!(page["meta"]["completeness"]["status"], "gaps", "{page}");
            assert_eq!(page["meta"]["completeness"]["reasons"], reasons, "{page}");
            assert_eq!(page["meta"]["labels"]["warnings"], json!([]), "{page}");
        }
    }

    /// #1790: a page marks the first row of each completeness-bearing relation, inside its
    /// `row`, and nothing else: the first native call (never a producer reference, whose
    /// coverage is not the native status), the first row of each reference view from that
    /// view's own header, and the first observed user. No marker carries a cursor.
    #[test]
    fn list_marks_the_first_row_of_each_relation() {
        let summary = |status: &str, gaps: u64| {
            json!({"status":status,"truncated":false,"boundSites":1,"unprovenSites":0,
                "gapDocuments":gaps,"gaps":[],"limits":[],"note":"Partial."})
        };
        let unmarked = |rows: &[Value], marked: &[usize]| {
            for (index, row) in rows.iter().enumerate() {
                if !marked.contains(&index) {
                    assert!(row["row"].get("list").is_none(), "{index}: {row}");
                }
            }
        };
        // A callers page: native calls, then producer references (#1690's one stream).
        let calls = json!({"native":{"incoming":{"completeness":summary("partial",27)},
            "outgoing":null},"references":null});
        let mut rows = vec![
            tagged("incoming_call", json!({"path":"a.rs","line":1})),
            tagged("incoming_call", json!({"path":"b.rs","line":2})),
            tagged("references", json!({"path":"c.rs","line":3})),
        ];
        mark_rows(&mut rows, &calls);
        assert_eq!(
            rows[0]["row"]["list"],
            json!({"scope":"nativeCalls","status":"partial","gapDocuments":27})
        );
        unmarked(&rows, &[0]);
        // A page that starts in the producer segment lists no native call to mark.
        let mut rows = vec![tagged("references", json!({"path":"c.rs","line":3}))];
        mark_rows(&mut rows, &calls);
        unmarked(&rows, &[]);
        // A callees page marks its first outgoing call from the outgoing summary.
        let callees = json!({"native":{"incoming":null,
            "outgoing":{"completeness":summary("complete",0)}},"references":null});
        let mut rows = vec![
            tagged("outgoing_call", json!({"line":1})),
            tagged("outgoing_call", json!({"line":2})),
        ];
        mark_rows(&mut rows, &callees);
        assert_eq!(
            rows[0]["row"]["list"],
            json!({"scope":"nativeCalls","status":"complete","gapDocuments":0})
        );
        unmarked(&rows, &[0]);
        // A references page: `out` ends mid-page and `in` follows; each view's first row
        // carries its own header's values, and the row's `view` names the scope.
        let references = json!({"native":null,"references":{
            "out":{"completeness":summary("complete",0)},
            "in":{"completeness":summary("partial",3)},"users":null}});
        let mut rows = vec![
            tagged("reference_module", json!({"view":"out","value":{}})),
            tagged("reference_production", json!({"view":"out","value":{}})),
            tagged("reference_production", json!({"view":"in","value":{}})),
            tagged("reference_test", json!({"view":"in","value":{}})),
        ];
        mark_rows(&mut rows, &references);
        assert_eq!(
            rows[0]["row"]["list"],
            json!({"status":"complete","gapDocuments":0})
        );
        assert_eq!(
            rows[2]["row"]["list"],
            json!({"status":"partial","gapDocuments":3})
        );
        unmarked(&rows, &[0, 2]);
        // A later page holding only `in` rows marks its first one.
        let mut rows = vec![tagged("reference_test", json!({"view":"in","value":{}}))];
        mark_rows(&mut rows, &references);
        assert_eq!(
            rows[0]["row"]["list"],
            json!({"status":"partial","gapDocuments":3})
        );
        // Observed users share a rules page with other rows; only the first user is marked.
        let users = json!({"native":null,"references":{"out":null,"in":null,
            "users":{"completeness":summary("partial",1)}}});
        let mut rows = vec![
            tagged("governance", json!({"paths":[]})),
            tagged("observed_user", json!({"role":"production","value":{}})),
            tagged("observed_user", json!({"role":"test","value":{}})),
            tagged("rule_instance", json!({"rule":"r"})),
        ];
        mark_rows(&mut rows, &users);
        assert_eq!(
            rows[1]["row"]["list"],
            json!({"status":"partial","gapDocuments":1})
        );
        unmarked(&rows, &[1]);
        // A section without a summary (structural endpoint callers, source, rules) has none.
        let mut rows = vec![tagged("endpoint_site", json!({"site":{}}))];
        mark_rows(&mut rows, &json!({"native":null,"references":null}));
        unmarked(&rows, &[]);
    }

    /// #1957: a page that leaves importing files out says so, and a gap in the evidence keeps
    /// its own code beside the cut.
    #[test]
    fn a_cut_list_of_importing_files_keeps_the_warning_about_its_evidence() {
        let header = |status: &str| {
            json!({"referencesVersion":"v","limitations":[],"completeness":{"status":status,"boundSites":0,
                "unprovenSites":0,"gapDocuments":0,"gapCauses":[],"limits":[]}})
        };
        let user = |tag: &str, path: &str| {
            tagged(
                tag,
                json!({"view":"in","value":{"source":{"path":path},"target":{"path":"t.rs"},
                    "semanticSites":1,"sites":[]}}),
            )
        };
        let section = |status: &str| {
            let mut meta = meta();
            meta["references"] = json!({"out":header("complete"),"in":header(status),
                "users":null});
            let list = References::new(
                Vec::new(),
                vec![
                    user("reference_production", "a.rs"),
                    user("reference_production", "b.rs"),
                    user("reference_test", "a.rs"),
                ],
                0,
                Some(&mut meta["references"]["in"]),
                crate::references::DisplayDocuments::new(true),
            );
            Section {
                aspect: "references",
                rows: Rows::References(list),
                meta,
                compact: true,
                offset: 0,
                limit: 20,
                architecture: true,
                no_file: Vec::new(),
                pinned: false,
            }
        };
        let tiers = projection::Tiers::default();
        for (status, partial) in [("partial", true), ("complete", false)] {
            for (count, omitted) in [(1, 2), (2, 1), (3, 0)] {
                let page = section(status)
                    .project(count, &tiers, 0, &mut || Ok(()))
                    .unwrap();
                let labels = &page["meta"]["labels"];
                let files = &page["meta"]["references"]["in"]["files"];
                assert_eq!(files, &json!({"total":2,"omitted":omitted}), "{page}");
                assert_eq!(labels["truncated"], omitted > 0, "{page}");
                assert_eq!(
                    labels["truncationReason"],
                    if omitted > 0 {
                        json!("response_bytes")
                    } else {
                        Value::Null
                    }
                );
                assert_eq!(labels["partial"], partial, "{page}");
                let codes = if partial {
                    json!([{"code":"coverageIncomplete"}])
                } else {
                    json!([])
                };
                assert_eq!(labels["warnings"], codes, "{page}");
            }
        }
    }

    /// #1957: a compact page that ends right before the rows it leaves out goes on from where
    /// they start, so full detail shows them. A list that ends with them ends in both details.
    #[test]
    fn a_page_that_ends_before_the_rows_left_out_goes_on_from_their_start() {
        let row = |tag: &str, view: &str, path: &str| {
            tagged(tag, json!({"view":view,"value":{"source":{"path":path}}}))
        };
        let out = || {
            vec![
                row("reference_production", "out", "t.rs"),
                row("reference_production", "out", "t.rs"),
            ]
        };
        let supports = [
            "reference_module",
            "reference_module",
            "reference_external_package",
        ];
        // `next` is where a page that starts at `offset` and has `count` rows goes on.
        let page = |users: &[&str], offset: usize, count: usize, compact: bool| {
            let mut incoming: Vec<_> = supports.iter().map(|tag| row(tag, "in", "u.rs")).collect();
            incoming.extend(
                users
                    .iter()
                    .map(|path| row("reference_production", "in", path)),
            );
            let mut meta = meta();
            meta["references"] = json!({"out":{},"in":{},"users":null});
            let header = if compact {
                Some(&mut meta["references"]["in"])
            } else {
                None
            };
            let list = References::new(
                out(),
                incoming,
                offset,
                header,
                crate::references::DisplayDocuments::new(true),
            );
            let section = Section {
                aspect: "references",
                offset: list.start(),
                rows: Rows::References(list),
                meta,
                compact,
                limit: 20,
                architecture: true,
                no_file: Vec::new(),
                pinned: false,
            };
            let mut page = section
                .project(count, &projection::Tiers::default(), 0, &mut || Ok(()))
                .unwrap();
            let next = page["page"]["nextOffset"].clone();
            if !next.is_null() {
                let cut = section.budget_omission(&mut page, section.offset + count);
                assert_eq!(cut["offset"], next, "{cut}");
            }
            assert_eq!(page["page"]["offset"], offset);
            assert_eq!(page["page"]["total"], 5 + users.len());
            next
        };
        for (offset, count, next) in [
            (0, 1, json!(1)),
            (0, 2, json!(2)),
            (0, 3, json!(6)),
            (0, 4, Value::Null),
            (2, 1, json!(6)),
            (3, 1, json!(6)),
            (5, 1, json!(6)),
            (6, 1, Value::Null),
            (7, 0, Value::Null),
        ] {
            assert_eq!(
                page(&["a.rs", "b.rs"], offset, count, true),
                next,
                "{offset} {count}"
            );
        }
        for (count, next) in [
            (2, json!(2)),
            (3, json!(3)),
            (5, json!(5)),
            (7, Value::Null),
        ] {
            assert_eq!(
                page(&["a.rs", "b.rs"], 0, count, false),
                next,
                "full {count}"
            );
        }
        assert_eq!(page(&[], 0, 1, true), 1);
        for offset in [2, 3, 5] {
            assert_eq!(page(&[], offset, 0, true), Value::Null, "{offset}");
        }
        assert_eq!(page(&[], 0, 2, true), Value::Null);
        assert_eq!(page(&[], 0, 2, false), 2);
    }

    /// #2183: the lookup keys of a page's rows are derived under the request's own check, so a
    /// cancelled call stops there too: for the page, its continuation probe and its size trial.
    #[test]
    fn a_cancelled_call_stops_while_a_page_derives_its_lookup_keys() {
        let (documents, edge) = crate::references::DisplayDocuments::without_keys();
        let row = tagged("reference_production", json!({"view":"out","value":edge}));
        let mut meta = meta();
        meta["references"] = json!({"out":{},"in":{},"users":null});
        let section = Section {
            aspect: "references",
            offset: 0,
            rows: Rows::References(References::new(
                vec![row.clone(), row],
                Vec::new(),
                0,
                None,
                documents,
            )),
            meta,
            compact: false,
            limit: 20,
            architecture: true,
            no_file: Vec::new(),
            pinned: false,
        };
        let tiers = projection::Tiers::default();
        let cancelled = &mut || anyhow::bail!("cancelled");
        for stopped in [
            section.project(1, &tiers, 0, cancelled).map(drop),
            section.project_range(1..2, &tiers, 0, cancelled).map(drop),
            Trials::new(&section, &tiers)
                .page_limited_from(0, 1, cancelled)
                .map(drop),
        ] {
            assert_eq!(stopped.unwrap_err().to_string(), "cancelled");
        }
        let page = section.project(1, &tiers, 0, &mut || Ok(())).unwrap();
        let owner = &page["rows"][0]["row"]["value"]["sites"][0]["owner"];
        assert!(
            owner["stableLookupKey"]
                .as_str()
                .is_some_and(|key| key.contains("user")),
            "{page}"
        );
    }

    /// A section of `rows` (each a `tag` row holding `sizes[i]` bytes of padding) as Explore
    /// pages it for `aspect`: an architecture section, at `offset` and `limit`.
    fn padded_section(
        aspect: &'static str,
        sizes: &[usize],
        offset: usize,
        limit: usize,
    ) -> Section {
        let row = |size: usize| {
            let tag = if aspect == "rules" {
                "governance"
            } else {
                "reference_module"
            };
            tagged(tag, json!({"path":"x".repeat(size)}))
        };
        let rows: Vec<Value> = sizes.iter().map(|size| row(*size)).collect();
        Section {
            aspect,
            rows: if aspect == "rules" {
                Rows::Check {
                    rows: CheckRows {
                        at: rows.len(),
                        rows,
                        checker: Vec::new(),
                        dependencies: Vec::new(),
                        layers: Vec::new(),
                        configuration: None,
                    },
                    payload: json!({}),
                    arguments: serde_json::Map::new(),
                    explained: false,
                    groups: None,
                }
            } else {
                Rows::References(References::new(
                    rows,
                    Vec::new(),
                    offset,
                    None,
                    crate::references::DisplayDocuments::new(true),
                ))
            },
            meta: meta(),
            compact: false,
            offset,
            limit,
            architecture: true,
            no_file: Vec::new(),
            pinned: true,
        }
    }

    /// #2183: growing one section tries the pages of all again, but projects only its own new one.
    #[test]
    fn fitting_an_answer_projects_each_page_once() {
        let sections = [
            padded_section("references", &[300; 60], 0, 20),
            padded_section("rules", &[300; 60], 0, 20),
        ];
        let (id, tiers) = (json!(1), projection::Tiers::default());
        let frame = Frame {
            id: &id,
            root: std::path::Path::new("/workspace"),
            sampled: false,
            edits_not_indexed: false,
            pin: crate::model::IndexPin {
                index_generation: uuid::Uuid::nil(),
                index_revision: 1,
            },
            modern: true,
            tiers: &tiers,
            compact: true,
            text_results: false,
        };
        PROJECTED.take();
        let answer = frame
            .sections(&json!({}), &sections, &[], &mut || Ok(()))
            .unwrap();
        let pages = answer["data"]["sections"].as_array().unwrap();
        assert!(
            pages
                .iter()
                .all(|page| page["rows"].as_array().unwrap().len() > 20),
            "{answer}"
        );
        let projected = PROJECTED.take();
        assert!(!projected.is_empty());
        for (index, page) in projected.iter().enumerate() {
            assert!(!projected[..index].contains(page), "{page:?} twice");
        }
    }

    /// Pages `sections` with the target's `resolved` padded so that `probed`'s row at `at`,
    /// alone and without a byte omission, is one byte under the wire frame: the isolated
    /// probe then passes only when the row's continuation carries no `over_budget`.
    fn page_with_probe_at_the_cap(
        sections: &[Section],
        probed: &Section,
        at: usize,
    ) -> Result<Value> {
        let id = json!(1);
        let tiers = Default::default();
        let frame = Frame {
            id: &id,
            root: std::path::Path::new("/workspace"),
            sampled: false,
            edits_not_indexed: false,
            pin: crate::model::IndexPin {
                index_generation: uuid::Uuid::from_u128(1),
                index_revision: 1,
            },
            modern: true,
            tiers: &tiers,
            compact: true,
            text_results: false,
        };
        let not_requested = |exclude: &[&str]| -> Vec<Value> {
            ASPECTS
                .iter()
                .filter(|aspect| !exclude.contains(aspect))
                .map(|aspect| json!({"aspect":aspect,"reason":"not_requested"}))
                .collect()
        };
        let resolved = |padding: usize| json!({"kind":"file","path":"x".repeat(padding)});
        let row = probed.project_range(at..at + 1, frame.tiers, 0, &mut || Ok(()))?;
        let alone = frame.envelope(
            json!({"resolved":resolved(0),"candidates":[],"sections":[row],
                "omitted":not_requested(&[probed.aspect]),
                "page":{"offset":0,"nextOffset":null,"total":1}}),
            std::slice::from_ref(&row),
        )?;
        let bytes = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":frame.id,
            "result":tools::result(NAME,alone,frame.modern)}))?
        .len();
        let aspects: Vec<&str> = sections.iter().map(|section| section.aspect).collect();
        frame.sections(
            &resolved(wire::RESPONSE_BYTES - 1 - bytes),
            sections,
            &not_requested(&aspects),
            &mut || Ok(()),
        )
    }

    /// #1714: a references page counts sites per edge, not rows, so at `limit:1` the blocked
    /// row's continuation still takes the next row, is cut by bytes and carries the
    /// `over_budget` omission. The probe measures that, and refuses the row.
    #[test]
    fn explore_probe_counts_the_omission_of_a_references_continuation_at_limit_one() {
        let section = padded_section("references", &[8, 2_000, 8], 0, 1);
        let error =
            page_with_probe_at_the_cap(std::slice::from_ref(&section), &section, 1).unwrap_err();
        assert_eq!(
            error.to_string(),
            "range_too_large: required explore row exceeds frame"
        );
    }

    /// #1714: rules support rows don't count against the instance limit, so at `limit:1` a
    /// governance row's continuation still takes the next row and carries the omission.
    #[test]
    fn explore_probe_counts_the_omission_of_a_rules_support_continuation_at_limit_one() {
        let section = padded_section("rules", &[8, 2_000, 8], 0, 1);
        let error =
            page_with_probe_at_the_cap(std::slice::from_ref(&section), &section, 1).unwrap_err();
        assert_eq!(
            error.to_string(),
            "range_too_large: required explore row exceeds frame"
        );
    }

    /// #1714: an architecture row past the 24,576-byte page target ends its continuation
    /// alone, by that target, with no `over_budget` omission, even at `limit:2`. Beside
    /// another section it is blocked, and its isolated probe must not add the omission.
    #[test]
    fn explore_probe_leaves_out_the_omission_of_a_page_limited_architecture_singleton() {
        let references = padded_section("references", &[8, 30_000, 8], 1, 2);
        let source = Section {
            aspect: "source",
            rows: Rows::Values(vec![]),
            meta: json!({"labels":labels(),"source":{"descriptor":"x".repeat(500)}}),
            compact: false,
            offset: 0,
            limit: 2,
            architecture: false,
            no_file: Vec::new(),
            pinned: true,
        };
        let sections = [references, source];
        let envelope = page_with_probe_at_the_cap(&sections, &sections[0], 1).unwrap();
        let page = &envelope["data"]["sections"][0];
        assert_eq!(page["rows"], json!([]), "{page}");
        assert_eq!(page["page"]["nextOffset"], 1, "{page}");
        let omitted = &envelope["data"]["omitted"];
        assert!(
            omitted.as_array().unwrap().iter().any(|omission| {
                omission["aspect"] == "references"
                    && omission["reason"] == "over_budget"
                    && omission["offset"] == 1
            }),
            "{omitted}"
        );
    }
}
