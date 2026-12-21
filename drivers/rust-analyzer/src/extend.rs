//! The expansion sidecar (#1690, design A1 to A3): one pass after `emit` over each document it
//! emitted, recording what the SCIP index cannot carry about the document's macro regions.
//!
//! - **Triggers:** every source-level macro invocation, attribute-macro item and derive path in
//!   the document, with its expansion status and record counts, whether or not it has records.
//! - **Uses:** each non-definition SCIP occurrence inside a trigger that descends into an
//!   expansion, with whether an exact descent of it is in call position.
//! - **Generated:** each expanded identifier reference with no source projection, as one record
//!   per `(trigger, target symbol, origin)`.
//! - **Members:** each item or associated item an expansion defines whose name has no source
//!   projection, with its kind, display name and parent symbol.
//!
//! The pass reads the emitted SCIP document and the same database snapshot; it never changes
//! what `emit` wrote. Every bound records a reason instead of failing the emission.
//!
//! Ownership: a token belongs to the source-level trigger whose expansion produced it. An
//! expansion that re-emits another source-level trigger (a `println!` inside an attribute
//! macro's item, say) leaves that trigger's expansion to it, so each region is accounted once.

use crate::emit;
use hir::{AsAssocItem, AssocItemContainer, InMacroFile, MacroCallId, Semantics};
use ide::{LineCol, LineIndex, MonikerResult, TextRange, TryToNav};
use ide_db::RootDatabase;
use ide_db::defs::{Definition, IdentClass};
use rustc_hash::FxHashMap;
use scip::types as scip_types;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use syntax::{
    AstNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken,
    ast::{self, HasAttrs, HasName},
};
use vfs::FileId;

/// The sidecar format version, announced in `ready`.
pub const FORMAT: u64 = 1;

/// The pass's bounds (design A3). Over one, a trigger or the document records a reason.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    /// Nested expansion depth: over it, the trigger is `depthLimit`.
    pub depth: usize,
    /// Expansions one trigger may walk: over it, the trigger is `capped`.
    pub expansions: usize,
    /// Triggers in one document: over it, the document is `capped:triggers`.
    pub triggers: usize,
    /// Expanded tokens walked in one document: over it, `capped:tokens`.
    pub tokens: usize,
    /// `generated` records in one document: over it, `capped:generated`.
    pub generated: usize,
    /// `members` in one document: over it, `capped:members`.
    pub members: usize,
}

pub const BOUNDS: Bounds = Bounds {
    depth: 16,
    expansions: 4096,
    triggers: 10_000,
    tokens: 1_000_000,
    generated: 50_000,
    members: 10_000,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    FnLike,
    Attr,
    Derive,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::FnLike => "fnLike",
            Kind::Attr => "attr",
            Kind::Derive => "derive",
        }
    }
}

/// A trigger's expansion status, in increasing severity: the most severe seen is recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Complete,
    /// A built-in derive: rust-analyzer gives its impl no syntax, so its calls are not
    /// observable and its region proves no call coverage.
    Unobservable,
    ExpandError,
    DepthLimit,
    Capped,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Complete => "complete",
            Status::Unobservable => "unobservable",
            Status::ExpandError => "expandError",
            Status::DepthLimit => "depthLimit",
            Status::Capped => "capped",
        }
    }
}

/// The origin of an expanded token with no projection onto this document's source. (A token
/// that projects onto it is `source`: it is a SCIP occurrence, annotated by a use.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    DefinitionBody,
    Generated,
}

impl Origin {
    fn name(self) -> &'static str {
        match self {
            Origin::DefinitionBody => "definitionBody",
            Origin::Generated => "generated",
        }
    }
}

/// A definition's SCIP symbol, as the emitted index names it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Symbol(String),
    /// A local whose definition is not a SCIP definition occurrence of this document.
    UnresolvedLocal,
    /// No moniker: SCIP records no occurrence for it either.
    None,
}

/// Why a document's records were dropped (`capped:<bound>`).
struct Capped(&'static str);

/// One expansion to walk.
struct Root {
    node: SyntaxNode,
    error: bool,
}

/// What a trigger expands to.
enum Expanded {
    Syntax(Vec<Root>),
    /// A built-in derive: rust-analyzer models its impl directly (`BuiltinDeriveImplId`), with
    /// no syntax to walk; its members come from the impl.
    BuiltinDerive(hir::Adt, hir::Macro),
    /// Unresolved, or not expandable here.
    Error,
}

/// Where a trigger is in the source. The inventory records sites only; resolving and expanding
/// them waits until the document's trigger count is known to be within its bound.
enum Site {
    Call(ast::MacroCall),
    /// An attribute macro on `item`; `invoked` when rust-analyzer expands the source item with
    /// it (the first), otherwise it runs inside an earlier attribute's expansion.
    Attr {
        item: ast::Item,
        attr: ast::Attr,
        invoked: bool,
    },
    Derive {
        adt: ast::Adt,
        meta: ast::Meta,
        index: usize,
        count: usize,
    },
}

struct Trigger {
    kind: Kind,
    range: TextRange,
    /// The source token whose exact projection marks this trigger re-emitted inside another
    /// expansion: the `!` of an invocation, an attribute's or derive's last path token.
    marker: Option<TextRange>,
    macro_: Option<String>,
    annotated: Option<TextRange>,
    site: Option<Site>,
    status: Status,
    descended: u64,
    uses: u64,
    generated: u64,
    members: u64,
    unresolved_local: u64,
    /// Invocations in the walked expansions with no callee name that classifies: a closure
    /// literal called in place, a field or indexed callee, an unresolved name.
    unrepresented_calls: u64,
}

struct Member {
    kind: &'static str,
    display: String,
    parent: Option<String>,
}

struct Pass<'a, 'db> {
    sema: &'a Semantics<'db, RootDatabase>,
    db: &'db RootDatabase,
    file_id: FileId,
    root: SyntaxNode,
    krate: hir::Crate,
    bounds: Bounds,
    /// Range -> symbol of this document's `local` definition occurrences.
    locals: FxHashMap<TextRange, String>,
    symbols: FxHashMap<Definition<'db>, Target>,
    /// Per file, the ranges of its `macro_rules!` and `macro` definitions.
    macro_definitions: FxHashMap<FileId, Vec<TextRange>>,
    /// Marker ranges of every source-level trigger.
    markers: FxHashMap<TextRange, usize>,
    /// (trigger, re-emitted trigger it left to expand on its own).
    delegated: Vec<(usize, usize)>,
    tokens: usize,
    /// Expansions requested so far: each nested one is admitted against the bounds first.
    requests: usize,
    generated: BTreeMap<(usize, String, Origin), bool>,
    members: BTreeMap<(usize, String), Member>,
}

/// The sidecar entry for one emitted document: `text` and `line_index` are the analysis's.
pub fn document(
    db: &RootDatabase,
    file_id: FileId,
    text: &str,
    line_index: &LineIndex,
    scip: &scip_types::Document,
    bounds: Bounds,
) -> Value {
    document_counted(db, file_id, text, line_index, scip, bounds).0
}

/// [`document`], with the number of expansions the pass requested (tests bound its work).
pub(crate) fn document_counted(
    db: &RootDatabase,
    file_id: FileId,
    text: &str,
    line_index: &LineIndex,
    scip: &scip_types::Document,
    bounds: Bounds,
) -> (Value, usize) {
    use sha2::Digest;
    let sha256 = crate::hex(&sha2::Sha256::digest(text.as_bytes()));
    let mut entry = json!({
        "path": scip.relative_path,
        "sha256": sha256,
        "status": "complete",
        "triggers": [],
        "uses": [],
        "generated": [],
        "members": [],
    });
    let mut requests = 0;
    let records = hir::attach_db(db, || {
        let sema = Semantics::new(db);
        records(&sema, file_id, line_index, scip, bounds, &mut requests)
    });
    match records {
        Ok(Some((triggers, uses, generated, members))) => {
            entry["triggers"] = triggers;
            entry["uses"] = uses;
            entry["generated"] = generated;
            entry["members"] = members;
        }
        Ok(None) => {}
        Err(Capped(bound)) => entry["status"] = json!(format!("capped:{bound}")),
    }
    (entry, requests)
}

type Records = (Value, Value, Value, Value);

fn records<'db>(
    sema: &Semantics<'db, RootDatabase>,
    file_id: FileId,
    line_index: &LineIndex,
    scip: &scip_types::Document,
    bounds: Bounds,
    requests: &mut usize,
) -> Result<Option<Records>, Capped> {
    let db = sema.db;
    // `emit` writes a document only for a file in a crate.
    let Some(krate) = sema.first_crate(file_id) else {
        return Ok(None);
    };
    let root = sema.parse_guess_edition(file_id).syntax().clone();
    let occurrences: Vec<Option<TextRange>> = scip
        .occurrences
        .iter()
        .map(|occurrence| scip_range(line_index, &occurrence.range))
        .collect();
    let mut locals = FxHashMap::default();
    for (occurrence, range) in scip.occurrences.iter().zip(&occurrences) {
        if is_definition(occurrence)
            && occurrence.symbol.starts_with("local ")
            && let Some(range) = range
        {
            locals.entry(*range).or_insert(occurrence.symbol.clone());
        }
    }
    let mut pass = Pass {
        sema,
        db,
        file_id,
        root,
        krate,
        bounds,
        locals,
        symbols: FxHashMap::default(),
        macro_definitions: FxHashMap::default(),
        markers: FxHashMap::default(),
        delegated: Vec::new(),
        tokens: 0,
        requests: 0,
        generated: BTreeMap::new(),
        members: BTreeMap::new(),
    };
    let mut triggers = pass.inventory()?;
    triggers.sort_by_key(|trigger| (trigger.range.start(), trigger.range.end(), trigger.kind));
    pass.markers = triggers
        .iter()
        .enumerate()
        .filter_map(|(at, trigger)| Some((trigger.marker?, at)))
        .collect();
    for trigger in &mut triggers {
        pass.resolve(trigger);
    }
    for at in 0..triggers.len() {
        let result = pass.expand(at, &mut triggers);
        *requests = pass.requests;
        result?;
    }
    // Fail closed: a trigger whose expansion re-emits another source-level trigger is complete
    // only when that one is (C5's nested completion; the ranges are disjoint, so a reader
    // cannot rebuild this from containment).
    for _ in 0..=pass.delegated.len() {
        let mut changed = false;
        for &(parent, child) in &pass.delegated {
            if triggers[child].status > triggers[parent].status {
                triggers[parent].status = triggers[child].status;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let uses = pass.uses(scip, &occurrences, &mut triggers);
    for (at, _, _) in pass.generated.keys() {
        triggers[*at].generated += 1;
    }
    for (at, _) in pass.members.keys() {
        triggers[*at].members += 1;
    }
    let encode = |range: TextRange| emit::text_range_to_scip_range(line_index, range);
    let triggers = triggers
        .iter()
        .map(|trigger| {
            json!({
                "kind": trigger.kind.name(),
                "range": encode(trigger.range),
                "macro": trigger.macro_,
                "annotated": trigger.annotated.map(encode),
                "expansion": trigger.status.name(),
                "descended": trigger.descended,
                "uses": trigger.uses,
                "generated": trigger.generated,
                "members": trigger.members,
                "unresolvedLocal": trigger.unresolved_local,
                "unrepresentedCalls": trigger.unrepresented_calls,
            })
        })
        .collect();
    let generated = pass
        .generated
        .iter()
        .map(|((at, symbol, origin), call)| {
            json!({"symbol": symbol, "call": call, "origin": origin.name(), "trigger": at})
        })
        .collect();
    let members = pass
        .members
        .iter()
        .map(|((at, symbol), member)| {
            json!({
                "symbol": symbol,
                "kind": member.kind,
                "displayName": member.display,
                "parent": member.parent,
                "trigger": at,
            })
        })
        .collect();
    Ok(Some((
        Value::Array(triggers),
        Value::Array(uses),
        Value::Array(generated),
        Value::Array(members),
    )))
}

fn is_definition(occurrence: &scip_types::Occurrence) -> bool {
    occurrence.symbol_roles & scip_types::SymbolRole::Definition as i32 != 0
}

/// A SCIP range (`[line, col, col]` or `[line, col, line, col]`, UTF-8 columns) as a text range.
fn scip_range(line_index: &LineIndex, range: &[i32]) -> Option<TextRange> {
    let at = |line: i32, col: i32| {
        line_index.offset(LineCol {
            line: u32::try_from(line).ok()?,
            col: u32::try_from(col).ok()?,
        })
    };
    let (start, end) = match *range {
        [line, start, end] => (at(line, start)?, at(line, end)?),
        [start_line, start, end_line, end] => (at(start_line, start)?, at(end_line, end)?),
        _ => return None,
    };
    (start <= end).then(|| TextRange::new(start, end))
}

/// Whether `token` is the name of a call: the final segment of a call expression's callee path,
/// or a method call's name (the rule native Rust measurement uses for `call_expression`).
pub fn in_call_position(token: &SyntaxToken) -> bool {
    let Some(name_ref) = token.parent().and_then(ast::NameRef::cast) else {
        return false;
    };
    let Some(parent) = name_ref.syntax().parent() else {
        return false;
    };
    if let Some(call) = ast::MethodCallExpr::cast(parent.clone()) {
        return call.name_ref().as_ref() == Some(&name_ref);
    }
    let Some(segment) = ast::PathSegment::cast(parent) else {
        return false;
    };
    let Some(path) = segment.syntax().parent().and_then(ast::Path::cast) else {
        return false;
    };
    if path.segment().as_ref() != Some(&segment) {
        return false;
    }
    let Some(path_expr) = path.syntax().parent().and_then(ast::PathExpr::cast) else {
        return false;
    };
    let Some(call) = path_expr.syntax().parent().and_then(ast::CallExpr::cast) else {
        return false;
    };
    call.expr()
        .is_some_and(|callee| callee.syntax() == path_expr.syntax())
}

/// Whether `attr` is a `cfg_attr` that names a derive (`#[cfg_attr(p, derive(...))]`).
fn is_cfg_attr_derive(attr: &ast::Attr) -> bool {
    matches!(attr.meta(), Some(ast::Meta::CfgAttrMeta(_)))
        && attr
            .syntax()
            .descendants()
            .filter_map(ast::Path::cast)
            .any(|path| {
                path.as_single_name_ref()
                    .is_some_and(|name| name.text() == "derive")
            })
}

/// The ranges of a derive attribute's paths, in order (`#[derive(A, b::C)]`: `A`, `b::C`).
fn derive_paths(attr: &ast::Attr) -> Option<(ast::Meta, Vec<(TextRange, TextRange)>)> {
    let meta = attr.meta()?;
    let path = meta.path()?;
    if path.as_single_name_ref()?.text() != "derive" {
        return None;
    }
    let ast::Meta::TokenTreeMeta(tree) = &meta else {
        return None;
    };
    let tree = tree.token_tree()?;
    let mut paths = Vec::new();
    let mut current: Option<(TextRange, TextRange)> = None;
    let tokens = tree
        .syntax()
        .children_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|token| !token.kind().is_trivia());
    for token in tokens {
        match token.kind() {
            SyntaxKind::L_PAREN | SyntaxKind::R_PAREN | SyntaxKind::COMMA => {
                paths.extend(current.take());
            }
            _ => {
                let range = token.text_range();
                current = Some(match current {
                    Some((whole, _)) => (whole.cover(range), range),
                    None => (range, range),
                });
            }
        }
    }
    paths.extend(current);
    Some((meta, paths))
}

impl<'a, 'db> Pass<'a, 'db> {
    /// Every source-level trigger's site, in source order. Over the document's bound it stops,
    /// before anything is resolved or expanded.
    fn inventory(&mut self) -> Result<Vec<Trigger>, Capped> {
        let sema = self.sema;
        let bound = self.bounds.triggers;
        let mut triggers = Vec::new();
        let mut push = |trigger: Trigger| {
            triggers.push(trigger);
            if triggers.len() > bound {
                Err(Capped("triggers"))
            } else {
                Ok(())
            }
        };
        let hir_file = sema.hir_file_for(&self.root);
        for node in self.root.descendants() {
            if let Some(call) = ast::MacroCall::cast(node.clone()) {
                let range = match (call.path(), call.token_tree()) {
                    (Some(path), Some(tree)) => {
                        path.syntax().text_range().cover(tree.syntax().text_range())
                    }
                    _ => call.syntax().text_range(),
                };
                let marker = call.excl_token().map(|it| it.text_range());
                push(Trigger::new(
                    Kind::FnLike,
                    range,
                    marker,
                    None,
                    Site::Call(call),
                ))?;
            }
            if let Some(item) = ast::Item::cast(node.clone())
                && sema.is_attr_macro_call(hir::InFile::new(hir_file, &item))
            {
                // Every attribute macro on the item is its own trigger: rust-analyzer expands
                // the first, and each later one inside the expansion of the one before.
                let invoked = self.invoked_attr(&item, sema.resolve_attr_macro_call(&item));
                for attr in item.attrs() {
                    let is_invoked = invoked.as_ref() == Some(&attr);
                    if !is_invoked && !self.is_attr_macro(&attr) {
                        continue;
                    }
                    let marker = attr
                        .path()
                        .and_then(|path| path.syntax().last_token())
                        .map(|token| token.text_range());
                    push(Trigger::new(
                        Kind::Attr,
                        attr.syntax().text_range(),
                        marker,
                        name_range(&item),
                        Site::Attr {
                            item: item.clone(),
                            attr,
                            invoked: is_invoked,
                        },
                    ))?;
                }
            }
            // Only a direct `#[derive(...)]`: a derive inside `cfg_attr` is not inventoried in
            // this phase, so its region has no trigger and earns no credit.
            if let Some(adt) = ast::Adt::cast(node)
                && sema.is_derive_annotated(hir::InFile::new(hir_file, &adt))
            {
                let annotated = adt.name().map(|name| name.syntax().text_range());
                for attr in adt.attrs() {
                    let Some((meta, paths)) = derive_paths(&attr) else {
                        continue;
                    };
                    let count = paths.len();
                    for (index, (range, last)) in paths.into_iter().enumerate() {
                        push(Trigger::new(
                            Kind::Derive,
                            range,
                            Some(last),
                            annotated,
                            Site::Derive {
                                adt: adt.clone(),
                                meta: meta.clone(),
                                index,
                                count,
                            },
                        ))?;
                    }
                }
            }
        }
        Ok(triggers)
    }

    /// Whether `attr`'s path resolves to a proc-macro attribute. (A built-in attribute macro is
    /// a trigger only where rust-analyzer invokes it: `#[test]`, say, is not expanded under
    /// `cfg(test)`.)
    fn is_attr_macro(&self, attr: &ast::Attr) -> bool {
        if derive_paths(attr).is_some() || !attr.kind().is_outer() {
            return false;
        }
        let Some(path) = attr.path() else {
            return false;
        };
        matches!(
            self.sema.resolve_path(&path),
            Some(hir::PathResolution::Def(hir::ModuleDef::Macro(found)))
                if found.kind(self.db) == hir::MacroKind::Attr
        )
    }

    /// A trigger's macro symbol.
    fn resolve(&mut self, trigger: &mut Trigger) {
        let sema = self.sema;
        let found = match &trigger.site {
            Some(Site::Call(call)) => sema.resolve_macro_call(call),
            Some(Site::Attr { attr, .. }) => {
                match attr.path().and_then(|path| sema.resolve_path(&path)) {
                    Some(hir::PathResolution::Def(hir::ModuleDef::Macro(found))) => Some(found),
                    _ => None,
                }
            }
            Some(Site::Derive { meta, index, .. }) => sema
                .resolve_derive_macro(meta)
                .and_then(|all| all.get(*index).copied().flatten()),
            None => None,
        };
        trigger.macro_ = found.and_then(|it| self.symbol_of(Definition::Macro(it)));
    }

    /// What a trigger's site expands to.
    /// What a trigger's site expands to, within `budget` expansion requests: each is admitted
    /// before it is made. Returns the expansion, the requests made, and whether more were
    /// needed than the budget allowed.
    fn expand_site(&self, site: Site, budget: usize) -> (Expanded, usize, bool) {
        match site {
            Site::Call(call) => self.expand_call(&call, budget),
            Site::Attr {
                item,
                attr,
                invoked,
            } => self.expand_attr(&item, &attr, invoked, budget),
            // Expanding a derive attribute expands all of its paths: charge them all.
            Site::Derive { count, .. } if count > budget => (Expanded::Error, 0, true),
            Site::Derive {
                adt,
                meta,
                index,
                count,
            } => (
                self.expand_derives(&adt, &meta, count)
                    .into_iter()
                    .nth(index)
                    .unwrap_or(Expanded::Error),
                count,
                false,
            ),
        }
    }

    /// Up to `budget` of `copies`, expanded with `expand`; whether some were left over.
    fn admit<T>(
        &self,
        copies: Vec<T>,
        budget: usize,
        expand: impl Fn(T) -> Option<Root>,
    ) -> (Expanded, usize, bool) {
        let capped = copies.len() > budget;
        let admitted: Vec<T> = copies.into_iter().take(budget).collect();
        let requested = admitted.len();
        let roots: Vec<Root> = admitted.into_iter().filter_map(expand).collect();
        let expanded = if roots.is_empty() {
            Expanded::Error
        } else {
            Expanded::Syntax(roots)
        };
        (expanded, requested, capped)
    }

    /// The attribute that invokes `item`'s attribute macro: the first whose path resolves to
    /// it, or else the first that is not a derive.
    fn invoked_attr(&self, item: &ast::Item, resolved: Option<hir::Macro>) -> Option<ast::Attr> {
        let attrs: Vec<ast::Attr> = item.attrs().collect();
        if let Some(resolved) = resolved {
            for attr in &attrs {
                let Some(path) = attr.path() else { continue };
                if let Some(hir::PathResolution::Def(hir::ModuleDef::Macro(found))) =
                    self.sema.resolve_path(&path)
                    && found == resolved
                {
                    return Some(attr.clone());
                }
            }
        }
        attrs
            .into_iter()
            .find(|attr| derive_paths(attr).is_none() && attr.kind().is_outer())
    }

    /// A macro call's expansion, or, for a call inside another trigger's expansion (an attribute
    /// macro's item), the expansions that re-emit it.
    fn expand_call(&self, call: &ast::MacroCall, budget: usize) -> (Expanded, usize, bool) {
        let sema = self.sema;
        let ids: Vec<MacroCallId> = match sema.to_def(call) {
            Some(id) => vec![id],
            None => {
                let Some(excl) = call.excl_token() else {
                    return (Expanded::Error, 0, false);
                };
                sema.descend_into_macros_exact_with_file(excl)
                    .into_iter()
                    .filter(|token| token.file_id.is_macro())
                    .filter_map(|token| {
                        token
                            .value
                            .parent_ancestors()
                            .find_map(ast::MacroCall::cast)
                    })
                    .filter_map(|call| sema.to_def(&call))
                    .collect()
            }
        };
        self.admit(ids, budget, |id| Some(self.expand_id(id)))
    }

    fn expand_id(&self, id: MacroCallId) -> Root {
        let result = self.sema.expand(id);
        Root {
            node: result.value,
            error: result.err.is_some(),
        }
    }

    /// An attribute's expansion: the source item's, for the attribute rust-analyzer invokes on
    /// it; otherwise that of each re-emitted copy of the item, in an earlier attribute's
    /// expansion, that this attribute exactly invokes.
    fn expand_attr(
        &self,
        item: &ast::Item,
        attr: &ast::Attr,
        invoked: bool,
        budget: usize,
    ) -> (Expanded, usize, bool) {
        let sema = self.sema;
        let attr_root = |item: ast::Item| {
            sema.expand_attr_macro(&item).map(|result| Root {
                node: result.value.value,
                error: result.err.is_some(),
            })
        };
        if invoked {
            let file = sema.hir_file_for(item.syntax());
            if sema.is_attr_macro_call(hir::InFile::new(file, item)) {
                return self.admit(vec![item.clone()], budget, attr_root);
            }
        }
        let Some(token) = attr.path().and_then(|path| path.syntax().last_token()) else {
            return (Expanded::Error, 0, false);
        };
        let marker = token.text_range();
        let copies: Vec<ast::Item> = sema
            .descend_into_macros_exact_with_file(token)
            .into_iter()
            .filter(|token| token.file_id.is_macro())
            .filter_map(|token| token.value.parent_ancestors().find_map(ast::Item::cast))
            .filter(|copy| {
                // The copy's invoking attribute must be this one, exactly.
                self.invoked_attr(copy, sema.resolve_attr_macro_call(copy))
                    .and_then(|it| it.path())
                    .and_then(|path| path.syntax().last_token())
                    .is_some_and(|it| self.source_range(&it) == Some(marker))
            })
            .collect();
        self.admit(copies, budget, attr_root)
    }

    /// The source range an expanded token projects onto exactly, in this document.
    fn source_range(&self, token: &SyntaxToken) -> Option<TextRange> {
        let parent = token.parent()?;
        let macro_file = self.sema.hir_file_for(&parent).macro_file()?;
        let (range, _) =
            InMacroFile::new(macro_file, token.text_range().start()).original_file_range(self.db);
        if range.file_id.file_id(self.db) != self.file_id {
            return None;
        }
        let source = self.root.covering_element(range.range).into_token()?;
        (source.text_range() == range.range && source.text() == token.text()).then_some(range.range)
    }

    /// One expansion per derive path of `meta`, in order.
    fn expand_derives(&self, adt: &ast::Adt, meta: &ast::Meta, count: usize) -> Vec<Expanded> {
        let sema = self.sema;
        let resolved = sema.resolve_derive_macro(meta).unwrap_or_default();
        let expanded = sema.expand_derive_macro(meta).unwrap_or_default();
        let hir_adt = sema.to_def(adt);
        (0..count)
            .map(|at| match expanded.get(at) {
                Some(Some(result)) => Expanded::Syntax(vec![Root {
                    node: result.value.clone(),
                    error: result.err.is_some(),
                }]),
                Some(None) => match (resolved.get(at).copied().flatten(), hir_adt) {
                    (Some(found), Some(hir_adt))
                        if found.kind(self.db) == hir::MacroKind::DeriveBuiltIn =>
                    {
                        Expanded::BuiltinDerive(hir_adt, found)
                    }
                    _ => Expanded::Error,
                },
                None => Expanded::Error,
            })
            .collect()
    }

    /// Walk trigger `at`'s expansions: generated uses and members, and its status. Each nested
    /// expansion is admitted against the depth and expansion bounds before it is requested;
    /// one over a bound is not requested, and the trigger records why (`depthLimit`, `capped`).
    fn expand(&mut self, at: usize, triggers: &mut [Trigger]) -> Result<(), Capped> {
        let (expanded, mut requested, over) = match triggers[at].site.take() {
            Some(site) => self.expand_site(site, self.bounds.expansions),
            None => (Expanded::Error, 0, false),
        };
        self.requests += requested;
        // Over the budget at the trigger itself: the roots it could not request leave it
        // `capped`, whatever the admitted ones show.
        let floor = if over {
            Status::Capped
        } else {
            Status::Complete
        };
        let status = match expanded {
            Expanded::Error => floor.max(Status::ExpandError),
            Expanded::BuiltinDerive(adt, found) => {
                self.builtin_derive(at, adt, found)?;
                floor.max(Status::Unobservable)
            }
            Expanded::Syntax(roots) => {
                let mut status = floor;
                let mut stack: Vec<(Root, usize)> =
                    roots.into_iter().map(|root| (root, 0)).collect();
                while let Some((root, depth)) = stack.pop() {
                    if root.error {
                        status = status.max(Status::ExpandError);
                    }
                    for pending in self.walk(at, &root.node, &mut triggers[at])? {
                        let cost = match &pending {
                            Pending::Unobservable => {
                                status = status.max(Status::Unobservable);
                                continue;
                            }
                            Pending::Derive { count, .. } => *count,
                            Pending::Call(_) | Pending::Attr(_) => 1,
                        };
                        if depth + 1 >= self.bounds.depth {
                            status = status.max(Status::DepthLimit);
                            continue;
                        }
                        if requested + cost > self.bounds.expansions {
                            status = status.max(Status::Capped);
                            continue;
                        }
                        requested += cost;
                        self.requests += cost;
                        for nested in self.request(at, pending)? {
                            match nested {
                                Nested::Root(root) => stack.push((root, depth + 1)),
                                Nested::Error => status = status.max(Status::ExpandError),
                                Nested::Unobservable => status = status.max(Status::Unobservable),
                            }
                        }
                    }
                }
                status
            }
        };
        triggers[at].status = status;
        Ok(())
    }

    /// Request an admitted nested expansion.
    fn request(&mut self, at: usize, pending: Pending) -> Result<Vec<Nested>, Capped> {
        let sema = self.sema;
        let mut nested = Vec::new();
        match pending {
            Pending::Call(call) => nested.push(match sema.to_def(&call) {
                Some(id) => Nested::Root(self.expand_id(id)),
                None => Nested::Error,
            }),
            Pending::Attr(item) => nested.push(match sema.expand_attr_macro(&item) {
                Some(result) => Nested::Root(Root {
                    node: result.value.value,
                    error: result.err.is_some(),
                }),
                None => Nested::Error,
            }),
            Pending::Derive {
                adt,
                meta,
                indexes,
                count,
            } => {
                let all = self.expand_derives(&adt, &meta, count);
                for (index, expanded) in all.into_iter().enumerate() {
                    if !indexes.contains(&index) {
                        continue;
                    }
                    match expanded {
                        Expanded::Syntax(roots) => {
                            nested.extend(roots.into_iter().map(Nested::Root))
                        }
                        Expanded::BuiltinDerive(adt, found) => {
                            self.builtin_derive(at, adt, found)?;
                            nested.push(Nested::Unobservable);
                        }
                        Expanded::Error => nested.push(Nested::Error),
                    }
                }
            }
            Pending::Unobservable => nested.push(Nested::Unobservable),
        }
        Ok(nested)
    }

    /// Walk one expansion's tree: its tokens and members, and the nested expansions it holds,
    /// unrequested (other than re-emitted source-level triggers, which expand on their own).
    fn walk(
        &mut self,
        at: usize,
        node: &SyntaxNode,
        trigger: &mut Trigger,
    ) -> Result<Vec<Pending>, Capped> {
        let sema = self.sema;
        let mut nested = Vec::new();
        for element in node.descendants_with_tokens() {
            match element {
                NodeOrToken::Token(token) => {
                    self.tokens += 1;
                    if self.tokens > self.bounds.tokens {
                        return Err(Capped("tokens"));
                    }
                    self.token(at, &token, trigger)?;
                }
                NodeOrToken::Node(child) => {
                    // The root too: an expression expansion can be one invocation.
                    if !self.represented(&child) {
                        trigger.unrepresented_calls += 1;
                    }
                    if &child == node {
                        continue;
                    }
                    if let Some(call) = ast::MacroCall::cast(child.clone()) {
                        if !self.reemitted(at, call.excl_token()) {
                            nested.push(Pending::Call(call));
                        }
                        continue;
                    }
                    if let Some(item) = ast::Item::cast(child.clone()) {
                        self.member(at, &item)?;
                        let file = sema.hir_file_for(item.syntax());
                        if sema.is_attr_macro_call(hir::InFile::new(file, &item)) {
                            let attr =
                                self.invoked_attr(&item, sema.resolve_attr_macro_call(&item));
                            let marker = attr
                                .and_then(|attr| attr.path())
                                .and_then(|path| path.syntax().last_token());
                            if !self.reemitted(at, marker) {
                                nested.push(Pending::Attr(item));
                            }
                        }
                    }
                    if let Some(adt) = ast::Adt::cast(child) {
                        for attr in adt.attrs() {
                            // A `cfg_attr` derive is out of scope: its expansion is not walked,
                            // so what this trigger expands to is not fully observed.
                            if is_cfg_attr_derive(&attr) {
                                nested.push(Pending::Unobservable);
                                continue;
                            }
                            let Some((meta, paths)) = derive_paths(&attr) else {
                                continue;
                            };
                            // Each path on its own: one a source-level trigger re-emits is that
                            // trigger's.
                            let count = paths.len();
                            let mut indexes = Vec::new();
                            for (index, (_, last)) in paths.into_iter().enumerate() {
                                let marker = adt.syntax().covering_element(last).into_token();
                                if !self.reemitted(at, marker) {
                                    indexes.push(index);
                                }
                            }
                            if !indexes.is_empty() {
                                nested.push(Pending::Derive {
                                    adt: adt.clone(),
                                    meta,
                                    indexes,
                                    count,
                                });
                            }
                        }
                    }
                }
            }
        }
        Ok(nested)
    }

    /// Whether `node`, if it is an invocation, has a callee name that classifies to a
    /// definition: the final segment of a call's callee path, or a method call's name. Any
    /// other node is trivially represented.
    fn represented(&self, node: &SyntaxNode) -> bool {
        let name = if let Some(call) = ast::CallExpr::cast(node.clone()) {
            match call.expr() {
                Some(ast::Expr::PathExpr(callee)) => callee
                    .path()
                    .and_then(|path| path.segment())
                    .and_then(|segment| segment.name_ref()),
                _ => None,
            }
        } else if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
            call.name_ref()
        } else {
            return true;
        };
        let Some(token) = name.and_then(|name| name.syntax().first_token()) else {
            return false;
        };
        IdentClass::classify_token(self.sema, &token)
            .is_some_and(|class| !class.definitions().is_empty())
    }

    /// Whether `marker`, a token of trigger `at`'s expansion, is another source-level trigger's
    /// marker re-emitted: that trigger owns its expansion, and `at` depends on its status.
    fn reemitted(&mut self, at: usize, marker: Option<SyntaxToken>) -> bool {
        let Some(marker) = marker else {
            return false;
        };
        let Projection::Source(range) = self.projection(&marker) else {
            return false;
        };
        match self.markers.get(&range) {
            Some(&owner) => {
                if owner != at {
                    self.delegated.push((at, owner));
                }
                true
            }
            None => false,
        }
    }

    /// Record a generated use for an expanded identifier reference with no source projection.
    fn token(
        &mut self,
        at: usize,
        token: &SyntaxToken,
        trigger: &mut Trigger,
    ) -> Result<(), Capped> {
        if token.parent().and_then(ast::NameRef::cast).is_none() {
            return Ok(());
        }
        let origin = match self.projection(token) {
            Projection::Source(_) | Projection::Unmapped => return Ok(()),
            Projection::DefinitionBody => Origin::DefinitionBody,
            Projection::Generated => Origin::Generated,
        };
        let Some(class @ IdentClass::NameRefClass(_)) =
            IdentClass::classify_token(self.sema, token)
        else {
            return Ok(());
        };
        let call = in_call_position(token);
        for (def, _) in class.definitions() {
            match self.symbol(def) {
                Target::Symbol(symbol) => {
                    let slot = self.generated.entry((at, symbol, origin)).or_insert(false);
                    *slot |= call;
                    if self.generated.len() > self.bounds.generated {
                        return Err(Capped("generated"));
                    }
                }
                Target::UnresolvedLocal => trigger.unresolved_local += 1,
                Target::None => {}
            }
        }
        Ok(())
    }

    /// Where an expanded token's text comes from.
    fn projection(&mut self, token: &SyntaxToken) -> Projection {
        let Some(parent) = token.parent() else {
            return Projection::Unmapped;
        };
        let Some(macro_file) = self.sema.hir_file_for(&parent).macro_file() else {
            return Projection::Source(token.text_range());
        };
        let (range, _) =
            InMacroFile::new(macro_file, token.text_range().start()).original_file_range(self.db);
        let file_id = range.file_id.file_id(self.db);
        // A `macro_rules!` or `macro` body first: one in this document is source text, but not
        // the trigger's.
        let definitions = self.macro_definitions.entry(file_id).or_insert_with(|| {
            let tree = self.sema.parse(range.file_id);
            tree.syntax()
                .descendants()
                .filter(|node| {
                    matches!(node.kind(), SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_DEF)
                })
                .map(|node| node.text_range())
                .collect()
        });
        if definitions
            .iter()
            .any(|definition| definition.contains_range(range.range))
        {
            return Projection::DefinitionBody;
        }
        if file_id == self.file_id
            && let Some(source) = self.root.covering_element(range.range).into_token()
            && source.text_range() == range.range
            && source.text() == token.text()
        {
            return Projection::Source(range.range);
        }
        Projection::Generated
    }

    /// A generated member for a named item of an expansion whose name has no source projection.
    fn member(&mut self, at: usize, item: &ast::Item) -> Result<(), Capped> {
        let sema = self.sema;
        let Some(name) = name_of(item) else {
            return Ok(());
        };
        let Some(token) = name.syntax().first_token() else {
            return Ok(());
        };
        if let Projection::Source(_) = self.projection(&token) {
            return Ok(());
        }
        let def = match item {
            ast::Item::Fn(it) => sema.to_def(it).map(Definition::Function),
            ast::Item::Struct(it) => sema.to_def(it).map(|it| Definition::Adt(it.into())),
            ast::Item::Enum(it) => sema.to_def(it).map(|it| Definition::Adt(it.into())),
            ast::Item::Union(it) => sema.to_def(it).map(|it| Definition::Adt(it.into())),
            ast::Item::Const(it) => sema.to_def(it).map(Definition::Const),
            ast::Item::Static(it) => sema.to_def(it).map(Definition::Static),
            ast::Item::Trait(it) => sema.to_def(it).map(Definition::Trait),
            ast::Item::TypeAlias(it) => sema.to_def(it).map(Definition::TypeAlias),
            ast::Item::Module(it) => sema.to_def(it).map(Definition::Module),
            _ => None,
        };
        match def {
            Some(def) => self.add_member(at, def),
            None => Ok(()),
        }
    }

    /// The members of a built-in derive's impl of `found`'s trait for `adt`.
    fn builtin_derive(
        &mut self,
        at: usize,
        adt: hir::Adt,
        found: hir::Macro,
    ) -> Result<(), Capped> {
        let db = self.db;
        let name = found.name(db);
        let mut functions = Vec::new();
        for impl_ in hir::Impl::all_for_type(db, adt.ty(db)) {
            if self.sema.impl_generated_from_derive(impl_) != Some(adt) {
                continue;
            }
            if impl_.trait_(db).map(|it| it.name(db)) != Some(name.clone()) {
                continue;
            }
            for item in impl_.items(db) {
                if let hir::AssocItem::Function(function) = item {
                    functions.push(Definition::Function(function));
                }
            }
        }
        for def in functions {
            self.add_member(at, def)?;
        }
        Ok(())
    }

    fn add_member(&mut self, at: usize, def: Definition<'db>) -> Result<(), Capped> {
        let db = self.db;
        let Target::Symbol(symbol) = self.symbol(def) else {
            return Ok(());
        };
        if symbol.starts_with("local ") || self.members.contains_key(&(at, symbol.clone())) {
            return Ok(());
        }
        let edition = self.krate.edition(db);
        let display = def
            .name(db)
            .map(|name| name.display(db, edition).to_string())
            .unwrap_or_default();
        let member = Member {
            kind: member_kind(db, def),
            display,
            parent: self.parent(def),
        };
        self.members.insert((at, symbol), member);
        if self.members.len() > self.bounds.members {
            return Err(Capped("members"));
        }
        Ok(())
    }

    /// A member's parent: an associated item's impl self type or trait, else its module.
    fn parent(&mut self, def: Definition<'db>) -> Option<String> {
        let db = self.db;
        let assoc = match def {
            Definition::Function(it) => it.as_assoc_item(db),
            Definition::Const(it) => it.as_assoc_item(db),
            Definition::TypeAlias(it) => it.as_assoc_item(db),
            _ => None,
        };
        let parent = match assoc {
            Some(assoc) => match assoc.container(db) {
                AssocItemContainer::Trait(it) => Definition::Trait(it),
                AssocItemContainer::Impl(it) => Definition::Adt(it.self_ty(db).as_adt()?),
            },
            None => Definition::Module(def.module(db)?),
        };
        self.symbol_of(parent)
    }

    /// The uses: every non-definition occurrence inside a trigger that descends into an
    /// expansion, in occurrence order.
    fn uses(
        &mut self,
        scip: &scip_types::Document,
        occurrences: &[Option<TextRange>],
        triggers: &mut [Trigger],
    ) -> Vec<Value> {
        let sema = self.sema;
        let mut uses = Vec::new();
        if triggers.is_empty() {
            return uses;
        }
        let mut reach = Vec::with_capacity(triggers.len());
        for trigger in triggers.iter() {
            let before = reach.last().copied().unwrap_or(trigger.range.end());
            reach.push(before.max(trigger.range.end()));
        }
        for (index, (occurrence, range)) in scip.occurrences.iter().zip(occurrences).enumerate() {
            let Some(range) = *range else { continue };
            if is_definition(occurrence) {
                continue;
            }
            let Some(at) = innermost(triggers, &reach, range) else {
                continue;
            };
            let Some(token) = self.root.covering_element(range).into_token() else {
                continue;
            };
            if token.text_range() != range {
                continue;
            }
            let descents: Vec<SyntaxToken> = sema
                .descend_into_macros_exact_with_file(token)
                .into_iter()
                .filter(|token| token.file_id.is_macro())
                .map(|token| token.value)
                .collect();
            if descents.is_empty() {
                continue;
            }
            triggers[at].descended += 1;
            let wanted = Target::Symbol(occurrence.symbol.clone());
            let mut call = false;
            for descent in &descents {
                if !in_call_position(descent) {
                    continue;
                }
                let Some(class) = IdentClass::classify_token(sema, descent) else {
                    continue;
                };
                if class
                    .definitions()
                    .into_iter()
                    .any(|(def, _)| self.symbol(def) == wanted)
                {
                    call = true;
                    break;
                }
            }
            triggers[at].uses += 1;
            uses.push(json!({
                "occurrence": index,
                "range": occurrence.range,
                "call": call,
                "origin": "source",
                "trigger": at,
            }));
        }
        uses
    }

    fn symbol_of(&mut self, def: Definition<'db>) -> Option<String> {
        match self.symbol(def) {
            Target::Symbol(symbol) => Some(symbol),
            _ => None,
        }
    }

    /// `def`'s symbol as the emitted index names it: a non-local's moniker, as `emit` formats
    /// it, or a local's definition occurrence in this document.
    fn symbol(&mut self, def: Definition<'db>) -> Target {
        if let Some(found) = self.symbols.get(&def) {
            return found.clone();
        }
        let found = match MonikerResult::from_def(self.db, def, self.krate) {
            Some(MonikerResult::Moniker(moniker)) => Target::Symbol(scip::symbol::format_symbol(
                emit::moniker_to_symbol(&moniker),
            )),
            Some(MonikerResult::Local { .. }) => def
                .try_to_nav(self.sema)
                .map(|nav| nav.call_site())
                .filter(|nav| nav.file_id == self.file_id)
                .and_then(|nav| self.locals.get(&nav.focus_or_full_range()).cloned())
                .map_or(Target::UnresolvedLocal, Target::Symbol),
            None => Target::None,
        };
        self.symbols.insert(def, found.clone());
        found
    }
}

enum Nested {
    Root(Root),
    Error,
    Unobservable,
}

/// A nested expansion found by a walk, not yet requested.
enum Pending {
    Call(ast::MacroCall),
    Attr(ast::Item),
    /// The derive paths `indexes` of `meta`. Expanding a derive attribute expands all `count`
    /// of its paths, so admission charges them all.
    Derive {
        adt: ast::Adt,
        meta: ast::Meta,
        indexes: Vec<usize>,
        count: usize,
    },
    Unobservable,
}

enum Projection {
    /// Exactly a token of this document's source, at this range.
    Source(TextRange),
    DefinitionBody,
    Generated,
    Unmapped,
}

impl Trigger {
    fn new(
        kind: Kind,
        range: TextRange,
        marker: Option<TextRange>,
        annotated: Option<TextRange>,
        site: Site,
    ) -> Self {
        Trigger {
            kind,
            range,
            marker,
            macro_: None,
            annotated,
            site: Some(site),
            status: Status::Complete,
            descended: 0,
            uses: 0,
            generated: 0,
            members: 0,
            unresolved_local: 0,
            unrepresented_calls: 0,
        }
    }
}

/// The innermost trigger whose range contains `range`. Triggers are sorted by range, and
/// `reach[i]` is the furthest end of `triggers[..=i]`.
fn innermost(triggers: &[Trigger], reach: &[ide::TextSize], range: TextRange) -> Option<usize> {
    let end = triggers.partition_point(|trigger| trigger.range.start() <= range.start());
    let mut found: Option<usize> = None;
    for at in (0..end).rev() {
        if reach[at] < range.end() {
            break;
        }
        let trigger = &triggers[at];
        if trigger.range.contains_range(range)
            && found.is_none_or(|best| triggers[best].range.contains_range(trigger.range))
        {
            found = Some(at);
        }
    }
    found
}

fn name_of(item: &ast::Item) -> Option<ast::Name> {
    match item {
        ast::Item::Fn(it) => it.name(),
        ast::Item::Struct(it) => it.name(),
        ast::Item::Enum(it) => it.name(),
        ast::Item::Union(it) => it.name(),
        ast::Item::Const(it) => it.name(),
        ast::Item::Static(it) => it.name(),
        ast::Item::Trait(it) => it.name(),
        ast::Item::TypeAlias(it) => it.name(),
        ast::Item::Module(it) => it.name(),
        _ => None,
    }
}

/// An item's name range, the annotated item's SCIP definition occurrence.
fn name_range(item: &ast::Item) -> Option<TextRange> {
    let name = match item {
        ast::Item::MacroRules(it) => it.name(),
        ast::Item::MacroDef(it) => it.name(),
        _ => name_of(item),
    }?;
    Some(name.syntax().text_range())
}

/// A member's SCIP kind name, as rust-analyzer's `def_to_kind` assigns it.
fn member_kind(db: &RootDatabase, def: Definition<'_>) -> &'static str {
    match def {
        Definition::Function(it) => match it.as_assoc_item(db) {
            Some(_) if !it.has_self_param(db) => "StaticMethod",
            Some(_) if it.has_body(db) => "Method",
            Some(_) => "TraitMethod",
            None => "Function",
        },
        Definition::Adt(hir::Adt::Struct(_)) => "Struct",
        Definition::Adt(hir::Adt::Enum(_)) => "Enum",
        Definition::Adt(hir::Adt::Union(_)) => "Union",
        Definition::Const(_) => "Constant",
        Definition::Static(_) => "StaticVariable",
        Definition::Trait(_) => "Trait",
        Definition::TypeAlias(it) if it.as_assoc_item(db).is_some() => "AssociatedType",
        Definition::TypeAlias(_) => "TypeAlias",
        Definition::Module(_) => "Module",
        _ => "Unknown",
    }
}
