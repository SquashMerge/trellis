//! #1674: one answer's completeness, scoped to the sites it covers. The status is `complete`
//! only when the answer holds the whole relation, every site in it is proven, and no
//! unmeasured source in the searched scope could hold another site; otherwise `partial`.
//! #1795: an incoming-calls answer is `textual` in between: the whole relation, every site
//! Trellis can bind listed, and every searched document whose unmeasured source spells the
//! name named as a candidate, as far as the selected captured text shows.
use crate::store::{
    UnprovenBinding,
    unmeasured::{Cause, Textual, Unmeasured},
};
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
    /// A page cut it: continue from this offset (#1700).
    Offset(usize),
    /// #1855: this many calls are in closures that no named function links to the declaration
    /// they are written in.
    LeftOut(u64),
    /// #1855: the callers of a closure, which no call names.
    Unnamed,
}

impl More {
    /// How a call list holds less than its relation: `next` is the offset that continues it.
    pub fn of(next: Option<usize>) -> Self {
        next.map_or(Self::None, Self::Offset)
    }
}

/// Where an Explore section's page of a call list sits in its stream, native calls and then
/// producer rows (#1690).
#[derive(Clone, Copy, Debug)]
pub struct SectionPage {
    pub offset: usize,
    pub next: Option<usize>,
    /// Whether the page was read at an `expectedBasis`.
    pub pinned: bool,
}

impl SectionPage {
    /// #1783: where the counted sites start, by #1700's rule: the whole relation (0) for a
    /// first page, and for a last page read at an `expectedBasis`; else the page's offset.
    pub fn counted_from(&self) -> usize {
        if self.pinned && self.next.is_none() {
            0
        } else {
            self.offset
        }
    }

    /// Which of the relation's `calls` the page counts, listing those in `range`.
    pub fn counted(&self, range: std::ops::Range<usize>, calls: usize) -> std::ops::Range<usize> {
        if self.counted_from() == 0 {
            0..calls
        } else {
            range
        }
    }
}

/// An Explore section's page, and the bound and unproven sites it counts: of its whole
/// relation, or of the page's own calls (`counted_from`).
#[derive(Clone, Copy, Debug)]
pub struct Section {
    pub page: SectionPage,
    pub sites: (u64, u64),
    /// #1946: the callers' unproven sites by their bindings; empty for callees.
    pub unproven_bindings: UnprovenBindings,
    /// #1690: the relation's producer calls, which these sites leave out.
    pub producer_calls: u64,
}

/// #1946: unproven incoming sites by what their bindings say. None of them is proof.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnprovenBindings {
    /// A fresh binding to the selected declaration: another body may run.
    pub points_here: u64,
    /// A fresh binding to another declaration, which doesn't rule the selected one out.
    pub points_elsewhere: u64,
    /// No binding, or no single target.
    pub no_target: u64,
    /// Any other binding.
    pub stale: u64,
}

impl UnprovenBindings {
    pub fn add(&mut self, binding: UnprovenBinding) {
        *match binding {
            UnprovenBinding::PointsHere => &mut self.points_here,
            UnprovenBinding::PointsElsewhere => &mut self.points_elsewhere,
            UnprovenBinding::NoTarget => &mut self.no_target,
            UnprovenBinding::Stale => &mut self.stale,
        } += 1;
    }

    pub fn sum(&self) -> u64 {
        self.points_here + self.points_elsewhere + self.no_target + self.stale
    }

    /// The counts that aren't zero.
    fn value(&self) -> Value {
        [
            ("pointsHere", self.points_here),
            ("pointsElsewhere", self.points_elsewhere),
            ("noTarget", self.no_target),
            ("stale", self.stale),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(key, count)| (key.to_owned(), json!(count)))
        .collect::<serde_json::Map<_, _>>()
        .into()
    }
}

/// The counts behind one answer's summary.
#[derive(Clone, Debug)]
pub struct Sites<'a> {
    pub relation: Relation,
    /// Sites whose fresh binding proves their target.
    pub bound: u64,
    /// Sites in the answer, or left out of it, whose target is not proven.
    pub unproven: u64,
    /// #1946: `unproven` by binding, for callers.
    pub unproven_bindings: UnprovenBindings,
    pub unmeasured: &'a Unmeasured,
    pub more: More,
    /// #1700: where the counted sites start: a page's offset, whose earlier sites
    /// are on earlier pages, so it is not the whole relation; 0 for a whole relation.
    pub offset: usize,
    /// #1690: producer calls the call list also holds. No count here includes them, so the
    /// note names them: an answer without native sites may still have callers.
    pub producer_calls: u64,
    /// #1795: a pinned last page past offset 0, whose counts cover the whole relation (#1700).
    pub pinned: bool,
}

const CALLER_LIMITS: [&str; 6] = [
    "aliases",
    "functionValues",
    "reExports",
    "dynamicDispatch",
    "implicitCalls",
    "procMacros",
];
// #1855: a nested function passed by name, unlike a closure, is a function value.
const CALLEE_LIMITS: [&str; 4] = [
    "functionValues",
    "dynamicDispatch",
    "implicitCalls",
    "procMacros",
];

impl Sites<'_> {
    pub fn complete(&self) -> bool {
        self.more == More::None
            && self.offset == 0
            && self.unproven == 0
            && self.unmeasured.documents == 0
    }

    /// #1795: the answer covers the whole relation and no gap document keeps it `partial`, so
    /// a text search of the searched documents' captured text finds nothing it does not name.
    pub fn textual(&self) -> bool {
        !self.complete()
            && self.more == More::None
            && self.offset == 0
            && self.unmeasured.textual.as_ref().is_some_and(Textual::clear)
    }

    /// #1795: an incoming-calls answer's textual summary. A page that read no gap causes (a
    /// producer page, or an answer with no name to search) counts its gap documents as
    /// `include`, the conservative cause.
    fn incoming_textual(&self) -> Option<std::borrow::Cow<'_, Textual>> {
        if self.relation != Relation::Callers {
            return None;
        }
        if let Some(textual) = &self.unmeasured.textual {
            return Some(std::borrow::Cow::Borrowed(textual));
        }
        let mut textual = Textual::default();
        if self.unmeasured.documents > 0 {
            textual
                .causes
                .insert(Cause::Include.code(), self.unmeasured.documents);
        }
        textual.blocking = self
            .unmeasured
            .samples
            .iter()
            .map(|place| crate::store::unmeasured::TextualGap {
                path: place.path.clone(),
                line: place.line,
                cause: Cause::Include.code(),
            })
            .collect();
        Some(std::borrow::Cow::Owned(textual))
    }

    pub fn status(&self) -> &'static str {
        if self.complete() {
            "complete"
        } else if self.textual() {
            "textual"
        } else {
            "partial"
        }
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
            let native = if self.producer_calls > 0 {
                "native "
            } else {
                ""
            };
            clauses.push(match self.relation {
                Relation::Callers => format!(
                    "All {} {native}name-matched call {} are bound, and no unmeasured source mentions the name",
                    self.bound,
                    sites(self.bound)
                ),
                Relation::Callees => format!(
                    "All {} {native}{} are bound, and no unmeasured source could hold another call",
                    self.bound,
                    if self.bound == 1 { "call" } else { "calls" }
                ),
            });
        } else {
            if self.unproven > 0 {
                clauses.push(format!(
                    "{} unproven {}",
                    self.unproven,
                    sites(self.unproven)
                ));
            }
            if let Some(textual) = &self.unmeasured.textual {
                self.textual_clauses(textual, &mut clauses);
            } else if self.unmeasured.documents > 0 {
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
                match self.more {
                    More::None => clauses.push("pass expectedBasis to prove the whole set".into()),
                    // #1852: the set stays unproved, but its sites can all be counted.
                    More::LeftOut(_) => {
                        clauses.push("pass expectedBasis to count every listed site".into())
                    }
                    _ => {}
                }
            }
            match self.more {
                More::None => {}
                More::Offset(offset) => {
                    clauses.push(format!("more sites: page with offset {offset}"))
                }
                More::LeftOut(calls) => clauses.push(format!(
                    "{calls} {} in closures that no named function links to their declaration {} left out",
                    if calls == 1 { "call" } else { "calls" },
                    if calls == 1 { "is" } else { "are" }
                )),
                More::Unnamed => clauses.push(
                    "a closure has no name to call: ask for the callers of the function that contains it"
                        .into(),
                ),
            }
        }
        let mut note = clauses.join("; ");
        if self.producer_calls > 0 {
            note.push_str(&format!(
                "; {} producer {} also listed, not counted",
                self.producer_calls,
                plural(self.producer_calls, "call", "calls")
            ));
        }
        if let Some(first) = note.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let mut value = json!({
            "status":self.status(),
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
        if self.unproven_bindings != UnprovenBindings::default() {
            value["unprovenBindings"] = self.unproven_bindings.value();
        }
        if let Some(textual) = self.incoming_textual() {
            let textual = textual.as_ref();
            let mut causes: Vec<(&str, u64)> =
                textual.causes.iter().map(|(code, n)| (*code, *n)).collect();
            causes.sort_by(|a, b| b.1.cmp(&a.1).then(rank(a.0).cmp(&rank(b.0))));
            value["gaps"] = textual.gaps().iter().map(|gap| gap.value()).collect();
            value["causes"] = causes
                .iter()
                .map(|(cause, count)| json!({"cause":cause,"count":count}))
                .collect();
            value["gapCandidates"] = textual.candidates.iter().map(|row| row.value()).collect();
            value["unverifiedIncludes"] = json!(textual.unverified_includes);
        }
        value
    }

    /// The scoped `coverageIncomplete` warning (warnings-v1): present only when unmeasured
    /// source could hold a site of this answer.
    pub fn warning(&self) -> Option<Value> {
        let Some(textual) = &self.unmeasured.textual else {
            return unmeasured_warning(self.unmeasured, "a site of this answer");
        };
        let documents = self.unmeasured.documents;
        if documents == 0 {
            return None;
        }
        // #1795: fixed text, counts and cause codes: no path and no name.
        let mut blocking: Vec<(&str, u64)> = textual
            .causes
            .iter()
            .filter(|(code, _)| rank(code) <= rank(Cause::Bounds.code()))
            .map(|(code, n)| (*code, *n))
            .collect();
        blocking.sort_by(|a, b| b.1.cmp(&a.1).then(rank(a.0).cmp(&rank(b.0))));
        let message = if !blocking.is_empty() {
            let named: Vec<String> = blocking
                .iter()
                .take(2)
                .map(|(code, n)| format!("{code} {n}"))
                .collect();
            format!(
                "Unmeasured source in {documents} {} could hold a site of this answer ({}); see completeness.gaps and gapCandidates.",
                plural(documents, "document", "documents"),
                named.join(", ")
            )
        } else if self.textual() {
            let mut message = format!(
                "Unmeasured source in {documents} {}; none spells the name in code",
                plural(documents, "document", "documents")
            );
            if textual.unverified_includes > 0 {
                message.push_str(&format!(
                    "; {}",
                    unverified_clause(textual.unverified_includes)
                ));
            }
            message.push('.');
            message
        } else {
            format!(
                "Unmeasured source in {documents} {}; none spells the name in code; this page does not cover the whole relation (see note).",
                plural(documents, "document", "documents")
            )
        };
        Some(json!({"code":"coverageIncomplete","message":message,"provenanceId":null}))
    }

    /// #1795: the note's status, unverified and unseen clauses for an incoming-calls answer.
    /// They hold integers and fixed text only.
    fn textual_clauses(&self, textual: &Textual, clauses: &mut Vec<String>) {
        if self.pinned {
            clauses.push(
                "counts cover the whole relation at the pinned basis; previous pages hold its other rows"
                    .into(),
            );
        }
        let documents = |n: u64| plural(n, "document", "documents");
        let literal = textual.count(Cause::Literal);
        if self.textual() {
            let searched = textual.searched;
            if literal == 0 {
                clauses.push(format!(
                    "in the {searched} searched {} at this basis, no unmeasured code spells the name",
                    documents(searched)
                ));
            } else {
                clauses.push(format!(
                    "in the {searched} searched {} at this basis, the name appears in unmeasured source only in the strings of {literal} {} (gapCandidates)",
                    documents(searched),
                    documents(literal)
                ));
            }
            if textual.unverified_includes > 0 {
                clauses.push(unverified_clause(textual.unverified_includes));
            }
            let unseen = textual.count(Cause::MacroText);
            if unseen > 0 {
                clauses.push(format!(
                    "not seen: names that macros in {unseen} {} could build",
                    documents(unseen)
                ));
            }
            return;
        }
        let spelled = textual.count(Cause::Name) + textual.count(Cause::Alias);
        if spelled > 0 {
            clauses.push(format!(
                "unmeasured code spells the name in {spelled} {} (gapCandidates)",
                documents(spelled)
            ));
        }
        let include = textual.count(Cause::Include);
        if include > 0 {
            let outside = if textual.outside > 0 {
                format!(
                    ", {} of them outside the searched documents,",
                    textual.outside
                )
            } else {
                String::new()
            };
            clauses.push(format!(
                "{include} {}{outside} can bring in text Trellis did not read (see gaps)",
                documents(include)
            ));
        }
        let unread = textual.count(Cause::Unread);
        if unread > 0 {
            clauses.push(format!(
                "{unread} {} not read (see gaps)",
                plural(unread, "document was", "documents were")
            ));
        }
        let bounds = textual.count(Cause::Bounds);
        if bounds > 0 {
            clauses.push(format!(
                "{bounds} more {} the name in strings than the summary lists",
                plural(bounds, "document spells", "documents spell")
            ));
        }
    }
}

fn plural(n: u64, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

fn unverified_clause(n: u64) -> String {
    format!(
        "{n} unverified OUT_DIR {} beyond this claim (see gaps)",
        plural(n, "include is", "includes are")
    )
}

/// A cause code's rank, for ordering ties.
fn rank(code: &str) -> usize {
    crate::store::unmeasured::CAUSES
        .iter()
        .position(|known| *known == code)
        .unwrap_or(usize::MAX)
}

/// #1790: the `scope` of a native call list's marker. Its status is the native call
/// relation's, on the page's first call row, native or producer (#1690).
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
