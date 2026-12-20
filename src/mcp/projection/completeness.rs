//! #1674: one answer's completeness, scoped to the sites it covers. The status is `complete`
//! only when the answer holds the whole relation, every site in it is proven, and no
//! unmeasured source in the searched scope could hold another site; otherwise `partial`.
use crate::store::unmeasured::Unmeasured;
use serde_json::{Value, json};

pub(in crate::mcp) fn reference_coverage(documents: u64) -> Value {
    json!({"gapDocuments":documents})
}

/// Which relation the sites belong to, for the limits and the note's wording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    /// Name-matched call sites of one declaration (incoming calls, caller graphs).
    Callers,
    /// The measured calls inside one declaration or graph (outgoing calls, callee graphs).
    Callees,
}

/// Why an answer holds less than the whole relation, and how to get the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum More {
    /// The whole relation is here.
    None,
    /// A `limit` below the maximum cut it: raise the limit, or continue from this offset.
    Limit(usize),
    /// The response byte cap cut a graph.
    Bytes,
    /// A page cut it (a section's cursor, a call list at the maximum `limit` or cut by the
    /// response bytes): continue from this offset (#1700).
    Offset(usize),
    /// The graph's own bounds (depth, nodes, calls, filters) cut it.
    Bounds,
    /// #1701: the call deadline cut the graph's expansion; `unexpanded` names what it left.
    Deadline,
}

impl More {
    /// How a call list holds less than its relation: `next` is the offset that continues it,
    /// and `raise_limit` whether a larger `limit` would also hold more (#1700).
    pub fn of(next: Option<usize>, raise_limit: bool) -> Self {
        match next {
            None => Self::None,
            Some(offset) if raise_limit => Self::Limit(offset),
            Some(offset) => Self::Offset(offset),
        }
    }
}

/// An Explore section's page of a call list: the offset that continues it, and the bound and
/// unproven sites of its whole relation.
#[derive(Clone, Copy, Debug)]
pub struct Section {
    pub next: Option<usize>,
    pub whole: (u64, u64),
}

/// The counts behind one answer's summary.
#[derive(Clone, Debug)]
pub struct Sites<'a> {
    pub relation: Relation,
    /// Sites whose fresh binding proves their target.
    pub bound: u64,
    /// Sites in the answer, or left out of it, whose target is not proven.
    pub unproven: u64,
    pub unmeasured: &'a Unmeasured,
    pub more: More,
    /// #1700: where the counted sites start: a standalone page's offset, whose earlier sites
    /// are on earlier pages, so it is not the whole relation; 0 for a whole relation.
    pub offset: usize,
    /// #1701: a call graph's named unproven sites and unexpanded nodes; `None` elsewhere.
    pub graph: Option<GraphDetail>,
    /// #1690: a `segment:"producer"` page, which lists no native call: its counts never
    /// prove the native relation.
    pub producer_only: bool,
}

/// How many unproven groups and unexpanded nodes a call graph's completeness names.
pub const NAMED: usize = 5;

/// One node of a call graph, as its completeness names it: its syntax ID and, when it has
/// one, its stable lookup key for a follow-up call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedNode {
    pub syntax_id: String,
    pub lookup_key: Option<String>,
}

/// The unproven sites of one node of a call graph that share one boundary reason: the
/// sites of its relation (its callers, or its own calls) whose binding does not prove it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnprovenGroup {
    pub node: NamedNode,
    pub reason: crate::graph_query::BoundaryReason,
    pub sites: u64,
}

/// What a call graph's completeness names (#1701), each list largest first and at most
/// [`NAMED`] long.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphDetail {
    pub unproven: Vec<UnprovenGroup>,
    /// The nodes whose relation a deadline left unsearched, and how many there are in all.
    pub unexpanded: Vec<NamedNode>,
    pub unexpanded_nodes: u64,
}

fn named(node: &NamedNode) -> Value {
    json!({"syntaxId":node.syntax_id,"lookupKey":node.lookup_key})
}

const CALLER_LIMITS: [&str; 6] = [
    "aliases",
    "functionValues",
    "reExports",
    "dynamicDispatch",
    "implicitCalls",
    "procMacros",
];
const CALLEE_LIMITS: [&str; 3] = ["dynamicDispatch", "implicitCalls", "procMacros"];

impl Sites<'_> {
    pub fn complete(&self) -> bool {
        self.more == More::None
            && !self.producer_only
            && self.offset == 0
            && self.unproven == 0
            && self.unmeasured.documents == 0
    }

    /// The closed `completeness` object, a few hundred bytes whatever the answer's size.
    pub fn value(&self) -> Value {
        // #1790: `limits` names what a name match cannot see; the note no longer repeats it.
        let limits: &[&str] = match self.relation {
            Relation::Callers => &CALLER_LIMITS,
            Relation::Callees => &CALLEE_LIMITS,
        };
        let sites = |n: u64| if n == 1 { "site" } else { "sites" };
        let mut clauses = Vec::new();
        if self.complete() {
            clauses.push(match self.relation {
                Relation::Callers => format!(
                    "All {} name-matched call {} are bound, and no unmeasured source mentions the name",
                    self.bound,
                    sites(self.bound)
                ),
                Relation::Callees => format!(
                    "All {} {} are bound, and no unmeasured source could hold another call",
                    self.bound,
                    if self.bound == 1 { "call" } else { "calls" }
                ),
            });
        } else {
            if self.producer_only {
                clauses.push("native calls are not listed with segment \"producer\"".into());
            }
            if self.unproven > 0 {
                clauses.push(format!(
                    "{} unproven {}",
                    self.unproven,
                    sites(self.unproven)
                ));
            }
            if self.unmeasured.documents > 0 {
                clauses.push(format!(
                    "unmeasured source in {} {} could hold a site (see gaps)",
                    self.unmeasured.documents,
                    if self.unmeasured.documents == 1 {
                        "document"
                    } else {
                        "documents"
                    }
                ));
            }
            if self.offset > 0 {
                clauses.push(format!(
                    "the sites before offset {} are on earlier pages",
                    self.offset
                ));
                // The last page counts the whole relation only when every page was read at
                // one basis.
                if self.more == More::None {
                    clauses.push("pass expectedBasis to prove the whole set".into());
                }
            }
            match self.more {
                More::None => {}
                More::Limit(offset) => clauses.push(format!(
                    "more sites past the limit: raise `limit` or page with offset {offset}"
                )),
                More::Bytes => clauses.push(
                    "more sites than fit in one response: ask with `compact:true` or a smaller `limit`"
                        .into(),
                ),
                More::Offset(offset) => {
                    clauses.push(format!("more sites: page with offset {offset}"))
                }
                More::Bounds => clauses.push(
                    "the graph's depth, node, call or filter bounds cut it (see frontier)".into(),
                ),
                More::Deadline => clauses.push(format!(
                    "the call deadline cut the expansion: {} {} not searched (see unexpanded); ask with a smaller depth, maxNodes or root",
                    self.graph.as_ref().map_or(0, |graph| graph.unexpanded_nodes),
                    if self.graph.as_ref().map_or(0, |graph| graph.unexpanded_nodes) == 1 {
                        "node's relation was"
                    } else {
                        "nodes' relations were"
                    }
                )),
            }
        }
        let mut note = clauses.join("; ");
        if let Some(first) = note.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let mut value = json!({
            "status":if self.complete() {"complete"} else {"partial"},
            "truncated":self.more != More::None,
            "boundSites":self.bound,
            "unprovenSites":self.unproven,
            "gapDocuments":self.unmeasured.documents,
            "gaps":self.unmeasured.samples.iter()
                .map(|place| json!({"path":place.path,"line":place.line}))
                .collect::<Vec<_>>(),
            "limits":limits,
            "note":format!("{note}."),
        });
        if let Some(graph) = &self.graph {
            value["unproven"] = graph
                .unproven
                .iter()
                .map(|group| {
                    let mut entry = named(&group.node);
                    entry["reason"] = json!(group.reason);
                    entry["sites"] = json!(group.sites);
                    entry
                })
                .collect();
            value["unexpanded"] = graph.unexpanded.iter().map(named).collect();
            value["unexpandedNodes"] = json!(graph.unexpanded_nodes);
        }
        value
    }

    /// The scoped `coverageIncomplete` warning (warnings-v1): present only when unmeasured
    /// source could hold a site of this answer.
    pub fn warning(&self) -> Option<Value> {
        unmeasured_warning(self.unmeasured, "a site of this answer")
    }
}

/// #1790: the `scope` of a native call list's marker. Its status is the native call
/// relation's; producer-reference rows, which can share the array, carry no marker.
pub const NATIVE_CALLS: &str = "nativeCalls";

/// #1790: the compact status a list carries on its first row, so a code-mode projection
/// that keeps rows and drops the rest still tells a complete answer from a partial one: the
/// summary's `status` and `gapDocuments`, and a call list's `scope`. It names no cursor:
/// `page.nextOffset` alone continues the page's stream. `None` when there is no summary.
pub fn list_marker(completeness: &Value, scope: Option<&str>) -> Option<Value> {
    let completeness = completeness.as_object()?;
    let mut marker = serde_json::Map::new();
    if let Some(scope) = scope {
        marker.insert("scope".into(), json!(scope));
    }
    marker.insert("status".into(), completeness.get("status")?.clone());
    marker.insert(
        "gapDocuments".into(),
        completeness.get("gapDocuments")?.clone(),
    );
    Some(Value::Object(marker))
}

/// #1790: the closed schema of [`list_marker`]; `scope` is present exactly for call lists.
pub fn list_marker_schema(scope: Option<&str>) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    if let Some(scope) = scope {
        properties.insert("scope".into(), json!({"const":scope}));
        required.push("scope");
    }
    properties.insert("status".into(), json!({"enum":["complete","partial"]}));
    properties.insert("gapDocuments".into(), json!({"$ref":"#/$defs/UInt"}));
    required.extend(["status", "gapDocuments"]);
    let description = if scope.is_some() {
        "Only on a page's first native call row: the native call relation's status and gap documents, as in data.completeness. Producer references are not covered."
    } else {
        "Only on the first row of each non-empty paged array: the answer's status and gap documents, as in data.completeness."
    };
    json!({"type":"object","additionalProperties":false,"properties":properties,
        "required":required,"description":description})
}

/// #1790: put `marker` on the first of `rows` that `marks` accepts, as `list`.
pub fn mark_first<'a>(
    rows: impl IntoIterator<Item = &'a mut Value>,
    marks: impl Fn(&Value) -> bool,
    marker: &Value,
) {
    if let Some(row) = rows.into_iter().find(|row| marks(row)) {
        row["list"] = marker.clone();
    }
}

/// `coverageIncomplete`, scoped to the documents whose unmeasured source could hold `what`.
pub fn unmeasured_warning(unmeasured: &Unmeasured, what: &str) -> Option<Value> {
    let first = unmeasured.samples.first()?;
    Some(
        json!({"code":"coverageIncomplete","message":crate::graph_query::unmeasured_message(
        unmeasured.documents, &first.path, first.line, what),"provenanceId":null}),
    )
}
