//! #1674, #1972: how a call list stands, for its whole native relation whichever page is read:
//! `complete` when every site is proven and no unmeasured source could hold another; `gaps` when
//! a site may be missing; `listed` in between, when something is unproven or unchecked. Every
//! word but `complete` has its reasons.
//! #1795: a text search of the captured source separates callers' `listed` from `gaps`.
use crate::store::{
    UnprovenBinding,
    mcp_read::OtherUses,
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

/// Why the relation holds less than what was asked for, whatever the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum More {
    /// Nothing is left out.
    None,
    /// #1855: this many calls are in closures that no named function links to the declaration
    /// they are written in.
    LeftOut(u64),
    /// #1855: the callers of a closure, which no call names.
    Unnamed,
}

/// Where an Explore section's page sits in its list of native calls and producer rows (#1690).
#[derive(Clone, Copy, Debug)]
pub struct SectionPage {
    pub offset: usize,
    pub next: Option<usize>,
    /// Whether the page was read at an `expectedBasis`.
    pub pinned: bool,
    /// #1972: the relation is an endpoint's callees, whose handler was only observed.
    pub observed: bool,
    /// #1856: `paths` left no file to search for the relation.
    pub no_file: bool,
}

/// #1972: the native calls of a whole relation by whether they are proven. A section counts them
/// once, after the read, however often it is projected to fit its page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Sites whose fresh binding proves their target. In a list of callers they come first.
    pub bound: u64,
    /// Sites whose target is not proven.
    pub unproven: u64,
    /// #1946: `unproven` by binding, for callers; empty for callees.
    pub unproven_bindings: UnprovenBindings,
    /// #2046: those of `unproven_bindings.stale` whose evidence resolved them directly to the
    /// selected declaration, in files that it still matches.
    pub bound_before: u64,
}

/// An Explore section's page, and the tally of its whole relation (#1972).
#[derive(Clone, Copy, Debug)]
pub struct Section {
    pub page: SectionPage,
    pub tally: Tally,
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
    pub tally: Tally,
    pub unmeasured: &'a Unmeasured,
    pub more: More,
    /// #2006: calls that create an object can't be searched for.
    pub constructor_calls: bool,
    /// #2059: the file exports a value made with the declaration, whose users may not be listed.
    pub exported_in_value: bool,
    /// #2116: how the uses stand of a declaration that is mostly used without a call.
    pub mostly_uses: Option<OtherUses>,
    pub page: SectionPage,
    /// #1690: producer calls the call list also holds. No count here includes them, so the
    /// note names them: an answer without native sites may still have callers.
    pub producer_calls: u64,
}

/// #1972: every reason why a call list isn't `complete`, in the order it gives them, with the
/// field of `completeness` that holds its count. The ones up to `noFileSelected` are gaps.
const REASONS: [(&str, Option<&str>); 17] = [
    ("unprovenMentions", Some("unprovenMentions")),
    ("unreadSource", Some("unreadSource")),
    ("unmeasuredSource", Some("gapDocuments")),
    ("closureCallsLeftOut", Some("closureCallsLeftOut")),
    ("closureTarget", None),
    (CONSTRUCTOR, None),
    (NOT_CHECKED, None),
    (UNPINNED, None),
    (NO_FILE, None),
    ("unprovenSites", Some("unprovenSites")),
    ("gapCandidates", None),
    ("included", Some("included")),
    ("macroText", Some("macroText")),
    ("unverifiedInclude", Some("unverifiedIncludes")),
    (EXPORTED, None),
    (UNRESOLVED, None),
    (OBSERVED, None),
];
const CONSTRUCTOR: &str = "constructorCalls";
const UNPINNED: &str = "basisNotPinned";
const NO_FILE: &str = "noFileSelected";
const EXPORTED: &str = "exportNotFollowed";
const NOT_CHECKED: &str = "usesNotChecked";
const UNRESOLVED: &str = "unresolvedUses";
const OBSERVED: &str = "observedOnly";

/// #2154: the fields of a compact summary alone that name the files Trellis couldn't read or
/// follow, and count the others.
pub const UNREAD_PLACES: [&str; 2] = ["unreadPlaces", "unreadPlacesMore"];

/// How a call list stands by its reasons.
fn word(reasons: &[(&'static str, u64)]) -> &'static str {
    let gap = |code: &str| {
        REASONS
            .iter()
            .take_while(|(known, _)| *known != "unprovenSites")
            .any(|(known, _)| *known == code)
    };
    if reasons.is_empty() {
        "complete"
    } else if reasons.iter().any(|(code, _)| gap(code)) {
        "gaps"
    } else {
        "listed"
    }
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
        self.reasons().is_empty()
    }

    /// Every reason why the list isn't `complete`, each with its count: sites for
    /// `unprovenSites`, calls for `closureCallsLeftOut`, else documents.
    fn reasons(&self) -> Vec<(&'static str, u64)> {
        let mut found = vec![("unprovenSites", self.tally.unproven)];
        if let Some(textual) = self.incoming_textual() {
            let count = |causes: &[Cause]| causes.iter().map(|cause| textual.count(*cause)).sum();
            found.extend([
                (
                    "unprovenMentions",
                    count(&[Cause::Name, Cause::Alias, Cause::Bounds]) + textual.other_mentions,
                ),
                ("unreadSource", count(&[Cause::Unread, Cause::Include])),
                // What #1795's text search allows, but doesn't see through.
                ("gapCandidates", count(&[Cause::Literal])),
                ("included", count(&[Cause::Included])),
                ("macroText", count(&[Cause::MacroText])),
                ("unverifiedInclude", textual.unverified_includes),
            ]);
        } else {
            found.push(("unmeasuredSource", self.unmeasured.documents));
        }
        // Nothing was searched, so no closure is why a call is missing (#1852).
        match self.more {
            _ if self.page.no_file => found.push((NO_FILE, 1)),
            More::None => {}
            More::LeftOut(calls) => found.push(("closureCallsLeftOut", calls)),
            More::Unnamed => found.push(("closureTarget", 1)),
        }
        let unsearched = self.constructor_calls && !self.page.no_file;
        found.push((CONSTRUCTOR, unsearched.into()));
        // The request didn't check that the earlier pages were read at this basis.
        let unpinned = self.page.offset > 0 && !self.page.pinned;
        found.push((UNPINNED, unpinned.into()));
        let exported = self.exported_in_value && !self.page.no_file;
        found.push((EXPORTED, exported.into()));
        if let Some(uses) = self.mostly_uses.filter(|_| !self.page.no_file) {
            let code = match uses {
                OtherUses::NotChecked => NOT_CHECKED,
                OtherUses::Checked => UNRESOLVED,
            };
            found.push((code, 1));
        }
        found.push((OBSERVED, self.page.observed.into()));
        found.retain(|(_, count)| *count > 0);
        found.sort_by_key(|(code, _)| REASONS.iter().position(|(known, _)| known == code));
        found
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

    /// The closed `completeness` object, a few hundred bytes whatever the answer's size.
    pub fn value(&self) -> Value {
        // #1790: `limits` names what a name match cannot see; the note no longer repeats it.
        let limits: &[&str] = match self.relation {
            Relation::Callers => &CALLER_LIMITS,
            Relation::Callees => &CALLEE_LIMITS,
        };
        let sites = |n: u64| if n == 1 { "site" } else { "sites" };
        let mut clauses = Vec::new();
        let reasons = self.reasons();
        let status = word(&reasons);
        if status == "complete" {
            let bound = self.tally.bound;
            clauses.push(match self.relation {
                // The calls proven to go elsewhere aren't retained, so the count says of which.
                Relation::Callers => format!(
                    "All {bound} retained native name {} bound here; no unmeasured source in scope was found to match the name",
                    plural(bound, "match is", "matches are")
                ),
                Relation::Callees => format!(
                    "All {bound} {}{} bound, and no unmeasured source could hold another call",
                    if self.producer_calls > 0 { "native " } else { "" },
                    plural(bound, "call is", "calls are")
                ),
            });
        } else {
            if self.page.no_file {
                clauses.push(format!(
                    "no indexed file to search for {} matches `paths`",
                    match self.relation {
                        Relation::Callers => "callers",
                        Relation::Callees => "callees",
                    }
                ));
            }
            if self.tally.unproven > 0 {
                clauses.push(format!(
                    "{} unproven {}",
                    self.tally.unproven,
                    sites(self.tally.unproven)
                ));
            }
            if let Some(textual) = &self.unmeasured.textual {
                // Nothing was searched for a closure, or without a file.
                let searched = !self.page.no_file && self.more != More::Unnamed;
                if searched || !textual.clear() {
                    textual_clauses(textual, &mut clauses);
                }
                // #1795: disclosed whatever else the status is about.
                if textual.unverified_includes > 0 {
                    clauses.push(unverified_clause(textual.unverified_includes));
                }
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
            match self.more {
                _ if self.page.no_file => {}
                More::None => {}
                More::LeftOut(calls) => clauses.push(format!(
                    "{calls} {} in closures that no named function links to their declaration {} left out",
                    if calls == 1 { "call" } else { "calls" },
                    if calls == 1 { "is" } else { "are" }
                )),
                More::Unnamed => clauses.push(
                    "no call names a closure: ask about the function around it"
                        .into(),
                ),
            }
            if self.constructor_calls && !self.page.no_file {
                clauses.push("constructor calls aren't searched: look for `new X(` or `X(`".into());
            }
            if self.exported_in_value && !self.page.no_file {
                clauses.push(
                    "its file exports it in another value, whose users may be missing".into(),
                );
            }
            if self.page.observed {
                clauses.push("that this function handles the endpoint was only observed".into());
            }
            if self.page.offset > 0 && !self.page.pinned {
                clauses.push("pass expectedBasis to match earlier pages".into());
            }
        }
        // The counts cover the whole list, whichever of its rows are here.
        if let Some(next) = self.page.next {
            clauses.push(format!("more rows: page with offset {next}"));
        }
        let mut note = clauses.join("; ");
        if self.producer_calls > 0 {
            note.push_str(&format!(
                "; {} producer {} also listed, not counted",
                self.producer_calls,
                plural(self.producer_calls, "call", "calls")
            ));
        }
        if let Some(uses) = self.mostly_uses.filter(|_| !self.page.no_file) {
            let clause = match uses {
                OtherUses::NotChecked => "; not every searched file's uses are listed",
                OtherUses::Checked => "; some uses may not be resolved or matched",
            };
            // `reasons` says the same. With its full stop, a note has at most 640 bytes (#1795).
            if note.len() + clause.len() < 640 {
                note.push_str(clause);
            }
        }
        if let Some(first) = note.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let mut value = json!({
            "scope":if self.mostly_uses.is_some() { CALLS_AND_USES } else { NATIVE_CALLS },
            "status":status,
            "reasons":reasons.iter().map(|(code, _)| code).collect::<Vec<_>>(),
            "truncated":!self.page.no_file
                && (self.page.next.is_some() || self.more != More::None),
            "boundSites":self.tally.bound,
            "unprovenSites":self.tally.unproven,
            "gapDocuments":self.unmeasured.documents,
            "gaps":self.unmeasured.samples.iter()
                .map(|place| json!({"path":place.path,"line":place.line}))
                .collect::<Vec<_>>(),
            "limits":limits,
            "note":format!("{note}."),
        });
        if self.tally.unproven_bindings != UnprovenBindings::default() {
            value["unprovenBindings"] = self.tally.unproven_bindings.value();
        }
        if self.tally.bound_before > 0 {
            value["boundBefore"] = json!(self.tally.bound_before);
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
            // #2154: whatever the status, which also speaks of files that weren't read.
            if textual.calls_accounted()
                && self.mostly_uses.is_none()
                && !reasons
                    .iter()
                    .any(|(code, _)| [NO_FILE, UNPINNED, "closureTarget"].contains(code))
            {
                value["callsInText"] = json!("accounted");
            }
            let (places, more) = textual.unread_places();
            if !places.is_empty() {
                value[UNREAD_PLACES[0]] = places.into();
            }
            if more > 0 {
                value[UNREAD_PLACES[1]] = json!(more);
            }
            // Every document that has a candidate, or would without the list's bounds.
            let spelled: u64 = [Cause::Name, Cause::Alias, Cause::Bounds, Cause::Literal]
                .into_iter()
                .map(|cause| textual.count(cause))
                .sum();
            if spelled > 0 {
                value["gapCandidateCount"] = json!(spelled);
            }
        }
        for (code, count) in reasons {
            let field = REASONS.iter().find(|(known, _)| *known == code);
            if let Some(field) = field.and_then(|(_, field)| *field) {
                value[field] = json!(count);
            }
        }
        value
    }
}

/// #1795: the note's status and unseen clauses for an incoming-calls answer.
/// They hold integers and fixed text only.
fn textual_clauses(textual: &Textual, clauses: &mut Vec<String>) {
    let documents = |n: u64| plural(n, "document", "documents");
    let literal = textual.count(Cause::Literal);
    if textual.clear() {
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
            "{bounds} unlisted {} the name in strings",
            plural(bounds, "document spells", "documents spell")
        ));
    }
}

fn plural(n: u64, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

fn unverified_clause(n: u64) -> String {
    format!(
        "{n} {} with unverified `OUT_DIR` includes",
        plural(n, "file", "files")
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
/// #2116: the `scope` for a declaration that is mostly used without a call.
const CALLS_AND_USES: &str = "callsAndUses";

/// #1790: the compact status a list carries on its first row, so a code-mode projection
/// that keeps rows and drops the rest still tells a complete list from the others: the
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
