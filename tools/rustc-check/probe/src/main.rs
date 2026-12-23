//! Lists the calls `rustc` compiled, for the checker in `tools/rustc-check` (#1789).
//!
//! Runs as `RUSTC_WORKSPACE_WRAPPER` under `cargo check`. For each compiled target it writes one
//! JSON-lines file into `$RUSTC_CHECK_OUT` and lets the compilation continue. The rows:
//!
//! - `context`, first: the build it is (package, target, role, features, cfg, triple).
//! - `file`: a source file of this crate the compiler read, with the hash of what it read.
//! - `def`: a function of this crate, or one a call refers to, by where its name is defined.
//! - `call`: one call expression of the compiled program. Two copies of one token are two rows.
//! - `impl`: a trait method (`slot`) and a method here that implements it.
//! - `trigger`: a macro invocation written in the source, and whether a `cfg` is in its reach.
//! - `unread`: names in the source that this build holds nowhere: inactive code (`inactive`),
//!   a macro arm nothing expanded (`arm`), and tokens a macro with a `cfg` in reach, or a proc macro, dropped (`cfg`).
//! - `sealed`, last: the whole analysis passed. A file without it proves nothing.
//!
//! A call's `class` is what typeck resolved the callee to, never how it is spelled:
//! `function` (one function), `slot` (a trait method; `to` holds the implementation when the
//! compiler can name one), `constructor`, `value` (a function pointer, a closure or an `Fn` value)
//! and `implicit` (an operator, or a desugaring such as `for`, which no name spells).
//! `Add::add(a, b)` is a `slot`, and `a + b` is `implicit` with the same target. What has no call
//! expression at all isn't written: a `Deref` that autoderef runs, and a `Drop` at a scope's end.
#![feature(rustc_private)]
extern crate rustc_ast;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_lexer;
extern crate rustc_metadata;
extern crate rustc_middle;
extern crate rustc_span;

use rustc_ast::token::{IdentIsRaw, TokenKind};
use rustc_ast::tokenstream::{TokenStream, TokenTree};
use rustc_ast::visit::{self, Visitor as AstVisitor};
use rustc_driver::{Callbacks, Compilation};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LOCAL_CRATE, LocalDefId};
use rustc_hir::intravisit::{self, Visitor as HirVisitor};
use rustc_hir::{self as hir, ExprKind, QPath};
use rustc_metadata::creader::{CStore, LoadedMacro};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::hygiene::{ExpnKind, LocalExpnId, MacroKind};
use rustc_span::{FileName, Ident, RemapPathScopeComponents, SourceFile, Span};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "_",
];

/// A place: file index, start and end byte.
type Place = (u32, u32, u32);

fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out + "\""
}

fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

fn at(place: Option<Place>) -> String {
    place.map_or("null".into(), |p| format!("[{},{},{}]", p.0, p.1, p.2))
}

struct File {
    path: String,
    text: Option<Arc<String>>,
    hash: String,
}

struct Out<'tcx> {
    tcx: TyCtxt<'tcx>,
    files: Vec<File>,
    file_ids: HashMap<u32, u32>,
    defs: HashMap<DefId, usize>,
    rows: Vec<String>,
}

impl<'tcx> Out<'tcx> {
    fn file(&mut self, sf: &SourceFile) -> u32 {
        if let Some(&id) = self.file_ids.get(&sf.start_pos.0) {
            return id;
        }
        let path = match &sf.name {
            FileName::Real(real) => {
                let path = real
                    .local_path()
                    .unwrap_or_else(|| real.path(RemapPathScopeComponents::empty()));
                let path = std::env::current_dir().unwrap().join(path);
                // `#[path = "../x.rs"]` and `include!("../x")` name their file indirectly.
                std::fs::canonicalize(&path)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned()
            }
            other => format!("<{}>", other.prefer_local_unconditionally()),
        };
        let id = self.files.len() as u32;
        self.files.push(File {
            path,
            text: sf.src.clone(),
            hash: sf.src_hash.to_string(),
        });
        self.file_ids.insert(sf.start_pos.0, id);
        id
    }

    fn place(&mut self, span: Span) -> Option<Place> {
        if span.is_dummy() {
            return None;
        }
        let map = self.tcx.sess.source_map();
        let (lo, hi) = (
            map.lookup_byte_offset(span.lo()),
            map.lookup_byte_offset(span.hi()),
        );
        if lo.sf.start_pos != hi.sf.start_pos {
            return None;
        }
        let (a, b) = (
            lo.sf.original_relative_byte_pos(span.lo()).0,
            lo.sf.original_relative_byte_pos(span.hi()).0,
        );
        Some((self.file(&lo.sf), a, b))
    }

    fn text(&self, p: Place) -> Option<&str> {
        self.files[p.0 as usize]
            .text
            .as_ref()?
            .get(p.1 as usize..p.2 as usize)
    }

    fn def(&mut self, id: DefId) -> usize {
        if let Some(&n) = self.defs.get(&id) {
            return n;
        }
        let n = self.defs.len();
        self.defs.insert(id, n);
        let span = self.tcx.def_ident_span(id);
        let place = span.and_then(|span| self.place(span));
        // The crate's own name keeps two functions apart that share a file and a path.
        let path = self.tcx.def_path(id).to_string_no_crate_verbose();
        self.rows.push(format!(
            r#"{{"row":"def","id":{n},"crate":{},"path":{},"kind":{},"name":{},"at":{},"written":{}}}"#,
            json(self.tcx.crate_name(id.krate).as_str()),
            json(&path),
            json(self.tcx.def_kind(id).descr(id)),
            json(self.tcx.opt_item_name(id).map_or(String::new(), |name| name.to_string()).as_str()),
            at(place),
            span.is_some_and(|span| span.ctxt().is_root()),
        ));
        n
    }

    /// The macro expansions around a span, outermost first: each one's macro and call site.
    fn via(&mut self, mut span: Span) -> Vec<(String, Option<Place>)> {
        let mut found = vec![];
        while !span.ctxt().is_root() {
            let data = span.ctxt().outer_expn_data();
            if let ExpnKind::Macro(_, name) = data.kind {
                let name = data.macro_def_id.map_or(name.to_string(), |id| {
                    format!(
                        "{}{}",
                        self.tcx.crate_name(id.krate),
                        self.tcx.def_path(id).to_string_no_crate_verbose()
                    )
                });
                found.push((name, self.place(data.call_site)));
            }
            span = data.call_site;
        }
        found.reverse();
        found
    }
}

/// Every identifier the expanded program holds, and every `macro_rules!` in it.
#[derive(Default)]
struct Idents {
    kept: Vec<Span>,
    attributes: Vec<Span>,
    macros: Vec<(Ident, Span, TokenStream)>,
}

impl<'ast> AstVisitor<'ast> for Idents {
    fn visit_ident(&mut self, ident: &'ast Ident) {
        self.kept.push(ident.span);
    }
    fn visit_attribute(&mut self, attribute: &'ast rustc_ast::Attribute) {
        self.attributes.push(attribute.span);
        visit::walk_attribute(self, attribute)
    }
    fn visit_item(&mut self, item: &'ast rustc_ast::Item) {
        if let rustc_ast::ItemKind::MacroDef(ident, def) = &item.kind {
            self.macros
                .push((*ident, item.span, def.body.tokens.clone()));
        }
        visit::walk_item(self, item)
    }
}

struct Calls<'a, 'tcx> {
    out: &'a mut Out<'tcx>,
    tcx: TyCtxt<'tcx>,
    owner: LocalDefId,
    results: &'tcx TypeckResults<'tcx>,
}

/// The name token of a callee: the last one it can evaluate to, through blocks and parentheses.
fn callee_name(expr: &hir::Expr<'_>) -> Option<Ident> {
    match expr.kind {
        ExprKind::Path(QPath::Resolved(_, path)) => {
            path.segments.last().map(|segment| segment.ident)
        }
        ExprKind::Path(QPath::TypeRelative(_, segment)) => Some(segment.ident),
        ExprKind::Block(block, _) => callee_name(block.expr?),
        ExprKind::DropTemps(inner) | ExprKind::AddrOf(_, _, inner) | ExprKind::Unary(_, inner) => {
            callee_name(inner)
        }
        _ => None,
    }
}

impl<'tcx> Calls<'_, 'tcx> {
    fn call(
        &mut self,
        class: &str,
        target: Option<(DefId, ty::GenericArgsRef<'tcx>)>,
        name: Option<Ident>,
        whole: Span,
    ) {
        let tcx = self.tcx;
        let (mut class, mut to, mut dispatch) = (class, None, None);
        if let Some((def, args)) = target {
            if matches!(tcx.def_kind(def), DefKind::Ctor(..)) {
                class = "constructor";
            } else if tcx.trait_of_assoc(def).is_some() {
                if class == "function" {
                    class = "slot";
                }
                let env = ty::TypingEnv::non_body_analysis(tcx, self.owner);
                let args = tcx.erase_and_anonymize_regions(args);
                dispatch = Some(match ty::Instance::try_resolve(tcx, env, def, args) {
                    Ok(Some(found)) => match found.def {
                        ty::InstanceKind::Virtual(..) => "dynamic",
                        ty::InstanceKind::Item(id) => {
                            to = Some(id);
                            "resolved"
                        }
                        // A shim the compiler writes: `clone` of a tuple, a closure's `call`.
                        _ => "shim",
                    },
                    _ => "generic",
                });
            }
        }
        // The name is written in the source when its text is there and no macro body holds it.
        // A macro can give any name any place, so the text is compared.
        let place = name.and_then(|name| self.out.place(name.span));
        let spelled = |place: &Place| {
            self.out
                .text(*place)
                .is_some_and(|text| text.trim_start_matches("r#") == name.unwrap().name.as_str())
        };
        let same = place.filter(spelled);
        let written = same.filter(|_| name.unwrap().span.ctxt().is_root());
        // The expansions that made the call, else those that made its name.
        let mut via = self.out.via(whole);
        if via.is_empty()
            && let Some(name) = name
        {
            via = self.out.via(name.span);
        }
        // A macro that re-spans what it writes leaves no expansion: the call's own source is the place.
        let source = self.out.place(whole.source_callsite());
        let target = target.map(|(def, _)| self.out.def(def));
        let to = to.map(|def| self.out.def(def));
        let caller = tcx.typeck_root_def_id(self.owner.to_def_id());
        let caller = json(&tcx.def_path(caller).to_string_no_crate_verbose());
        let number = |n: Option<usize>| n.map_or("null".into(), |n| n.to_string());
        let via = list(
            via.iter()
                .map(|(name, place)| format!("[{},{}]", json(name), at(*place))),
        );
        self.out.rows.push(format!(
            r#"{{"row":"call","class":"{class}","target":{},"dispatch":{},"to":{},"at":{},"body":{},"source":{},"via":{via},"caller":{caller}}}"#,
            number(target),
            dispatch.map_or("null".into(), json),
            number(to),
            at(written),
            at(same.filter(|_| written.is_none())),
            at(source),
        ));
    }
}

impl<'tcx> HirVisitor<'tcx> for Calls<'_, 'tcx> {
    type NestedFilter = rustc_middle::hir::nested_filter::OnlyBodies;
    fn maybe_tcx(&mut self) -> TyCtxt<'tcx> {
        self.tcx
    }
    fn visit_nested_body(&mut self, id: hir::BodyId) {
        let old = std::mem::replace(&mut self.results, self.tcx.typeck_body(id));
        intravisit::walk_body(self, self.tcx.hir_body(id));
        self.results = old;
    }
    fn visit_expr(&mut self, e: &'tcx hir::Expr<'tcx>) {
        let dependent = self.results.type_dependent_def_id(e.hir_id);
        let resolved = dependent.map(|def| (def, self.results.node_args(e.hir_id)));
        let desugared = e.span.desugaring_kind().is_some();
        match e.kind {
            ExprKind::MethodCall(segment, ..) => self.call(
                if desugared { "implicit" } else { "function" },
                resolved,
                Some(segment.ident),
                e.span,
            ),
            ExprKind::Call(callee, _) => {
                let direct = [
                    self.results.expr_ty(callee),
                    self.results.expr_ty_adjusted(callee),
                ]
                .into_iter()
                .find_map(|ty| match ty.kind() {
                    ty::FnDef(def, args) => Some((*def, args.no_bound_vars().unwrap())),
                    _ => None,
                });
                let desugared = desugared || callee.span.desugaring_kind().is_some();
                // A resolved callee here is `Fn::call` on a value, unless the value is one function.
                let class = match direct {
                    _ if desugared => "implicit",
                    Some(_) => "function",
                    None => "value",
                };
                self.call(class, direct, callee_name(callee), e.span)
            }
            _ if resolved.is_some() && !matches!(e.kind, ExprKind::Path(_)) => {
                self.call("implicit", resolved, None, e.span)
            }
            _ => {}
        }
        intravisit::walk_expr(self, e)
    }
}

/// Whether tokens hold a `cfg` or `cfg_attr` that is not `cfg!`: a configuration can drop them.
fn holds_cfg(tokens: &TokenStream) -> bool {
    let trees: Vec<_> = tokens.iter().collect();
    trees.iter().enumerate().any(|(i, tree)| match tree {
        TokenTree::Delimited(.., inner) => holds_cfg(inner),
        TokenTree::Token(token, _) => {
            let next = |kind| matches!(trees.get(i + 1), Some(TokenTree::Token(t, _)) if t.kind == kind);
            let metavariable = i > 0 && matches!(trees[i - 1], TokenTree::Token(t, _) if t.kind == TokenKind::Dollar);
            matches!(token.kind, TokenKind::Ident(name, IdentIsRaw::No) if !metavariable
                && (matches!(name.as_str(), "cfg" | "cfg_attr") && !next(TokenKind::Bang) || name.as_str().starts_with("cfg_")))
        }
    })
}

/// The transcribers of a `macro_rules!` body, one for each arm.
fn arms(tokens: &TokenStream) -> Vec<Span> {
    let groups: Vec<Span> = tokens
        .iter()
        .filter_map(|tree| match tree {
            TokenTree::Delimited(span, ..) => Some(span.entire()),
            TokenTree::Token(..) => None,
        })
        .collect();
    groups.chunks_exact(2).map(|pair| pair[1]).collect()
}

/// The identifiers of a macro another macro wrote, wherever each one was written.
fn token_names(o: &mut Out<'_>, tokens: &TokenStream, found: &mut Vec<Place>) {
    for tree in tokens.iter() {
        match tree {
            TokenTree::Delimited(.., inner) => token_names(o, inner, found),
            TokenTree::Token(token, _) => {
                if let Some((name, _)) = token.ident()
                    && !KEYWORDS.contains(&name.name.as_str())
                    && let Some(p) = o.place(name.span)
                    && o.text(p) == Some(name.name.as_str())
                {
                    found.push(p);
                }
            }
        }
    }
}

/// The identifiers of `text[lo..hi]`, keywords and `$metavariables` left out.
fn identifiers(text: &str, lo: u32, hi: u32) -> Vec<(u32, u32)> {
    let (mut found, mut from, mut dollar) = (vec![], lo, false);
    for token in rustc_lexer::tokenize(
        &text[lo as usize..hi as usize],
        rustc_lexer::FrontmatterAllowed::No,
    ) {
        let to = from + token.len;
        let word = &text[from as usize..to as usize];
        if matches!(
            token.kind,
            rustc_lexer::TokenKind::Ident | rustc_lexer::TokenKind::RawIdent
        ) && !dollar
            && !KEYWORDS.contains(&word)
        {
            found.push((from, to));
        }
        dollar = token.kind == rustc_lexer::TokenKind::Dollar;
        from = to;
    }
    found
}

/// Names of the source this build holds nowhere, and the macro invocations written in it.
fn unread(o: &mut Out<'_>, idents: &Idents) {
    let tcx = o.tcx;
    let kept: HashSet<Place> = idents
        .kept
        .iter()
        .filter_map(|&span| o.place(span))
        .collect();
    let mut quiet: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
    let (mut local, mut unexpanded) = (HashMap::new(), vec![]);
    for &span in &idents.attributes {
        if span.ctxt().is_root()
            && let Some(p) = o.place(span)
        {
            quiet.entry(p.0).or_default().push((p.1, p.2));
        }
    }
    for (name, span, tokens) in &idents.macros {
        if let Some(p) = o.place(name.span) {
            local.insert(p, holds_cfg(tokens));
        }
        let Some(p) = o.place(*span).filter(|_| span.ctxt().is_root()) else {
            // Another macro wrote this one: a name in it can come from that macro's arguments.
            let mut names = vec![];
            token_names(o, tokens, &mut names);
            unexpanded.extend(names.into_iter().filter(|p| !kept.contains(p)));
            continue;
        };
        quiet.entry(p.0).or_default().push((p.1, p.2));
        for arm in arms(tokens) {
            let Some(arm) = o.place(arm) else { continue };
            let Some(text) = o.files[arm.0 as usize].text.clone() else {
                continue;
            };
            let names = identifiers(&text, arm.1, arm.2);
            // An arm that was expanded can still have dropped a part, by a `cfg` or a nested macro.
            let missing = names
                .into_iter()
                .filter(|&(lo, hi)| !kept.contains(&(arm.0, lo, hi)));
            unexpanded.extend(missing.map(|(lo, hi)| (arm.0, lo, hi)));
        }
    }
    let store = CStore::from_tcx(tcx);
    let mut triggers: BTreeMap<Place, (String, bool)> = BTreeMap::new();
    let last = LocalExpnId::fresh_empty().as_u32();
    for data in (1..last).map(|i| LocalExpnId::from_u32(i).expn_data()) {
        let ExpnKind::Macro(kind, name) = data.kind else {
            continue;
        };
        let Some(root) = o.place(data.call_site.source_callsite()) else {
            continue;
        };
        let hazard = name
            .as_str()
            .rsplit("::")
            .next()
            .is_some_and(|name| name.starts_with("cfg_"))
            || data.macro_def_id.is_some_and(|id| match id.is_local() {
                true => tcx
                    .def_ident_span(id)
                    .and_then(|s| o.place(s))
                    .and_then(|p| local.get(&p).copied())
                    .unwrap_or(true),
                false => match store.load_macro_untracked(tcx, id) {
                    LoadedMacro::MacroDef { def, .. } => holds_cfg(&def.body.tokens),
                    // It can write a `cfg`, or leave a token out, and nothing says which.
                    LoadedMacro::ProcMacro(_) => true,
                },
            });
        let entry = triggers.entry(root).or_default();
        entry.1 |= hazard;
        if data.call_site.ctxt().is_root() {
            let mark = if kind == MacroKind::Bang { "!" } else { "" };
            entry.0 = format!("{name}{mark}");
        }
    }
    let mut dropped = vec![];
    for (&p, (name, hazard)) in &mut triggers {
        quiet.entry(p.0).or_default().push((p.1, p.2));
        let Some(text) = o.files[p.0 as usize].text.clone() else {
            continue;
        };
        let names = identifiers(&text, p.1, p.2);
        *hazard |= names.iter().any(|&(lo, hi)| {
            let word = &text[lo as usize..hi as usize];
            word.starts_with("cfg_") || word == "cfg" && !text[hi as usize..].starts_with('!')
        });
        if *hazard {
            dropped.extend(
                names
                    .into_iter()
                    .map(|(lo, hi)| (p.0, lo, hi))
                    .filter(|p| !kept.contains(p)),
            );
        }
        o.rows.push(format!(
            r#"{{"row":"trigger","at":{},"macro":{},"cfg":{hazard}}}"#,
            at(Some(p)),
            json(name)
        ));
    }
    let mut inactive = vec![];
    for sf in tcx
        .sess
        .source_map()
        .files()
        .iter()
        .filter(|sf| sf.cnum == LOCAL_CRATE)
    {
        let id = o.file(sf);
        let Some(text) = o.files[id as usize].text.clone() else {
            continue;
        };
        if o.files[id as usize].path.starts_with('<') {
            continue;
        }
        let mut ranges = quiet.remove(&id).unwrap_or_default();
        ranges.sort_unstable();
        // The end of the ranges that start no later: a name inside one starts before it.
        let (mut next, mut end) = (0, 0);
        for (lo, hi) in identifiers(&text, 0, text.len() as u32) {
            while next < ranges.len() && ranges[next].0 <= lo {
                end = end.max(ranges[next].1);
                next += 1;
            }
            if hi > end && !kept.contains(&(id, lo, hi)) {
                inactive.push((id, lo, hi));
            }
        }
    }
    for (why, places) in [
        ("arm", unexpanded),
        ("cfg", dropped),
        ("inactive", inactive),
    ] {
        // One row for each file and name, with the places.
        let mut by: BTreeMap<(u32, String), BTreeSet<u32>> = BTreeMap::new();
        for p in places {
            let word = o.text(p).unwrap().trim_start_matches("r#").to_string();
            by.entry((p.0, word)).or_default().insert(p.1);
        }
        for ((file, word), at) in by {
            let at = list(at.iter().map(u32::to_string));
            o.rows.push(format!(
                r#"{{"row":"unread","why":"{why}","file":{file},"name":{},"at":{at}}}"#,
                json(&word)
            ));
        }
    }
}

fn run(tcx: TyCtxt<'_>, dir: PathBuf) -> PathBuf {
    let mut o = Out {
        tcx,
        files: vec![],
        file_ids: HashMap::new(),
        defs: HashMap::new(),
        rows: vec![],
    };
    let mut idents = Idents::default();
    {
        let (_, krate) = tcx.resolver_for_lowering();
        idents.visit_crate(&krate.borrow());
    }
    unread(&mut o, &idents);
    for owner in tcx.hir_body_owners() {
        // A closure is walked with the body that holds it.
        if !tcx.is_typeck_child(owner.to_def_id()) {
            let results = tcx.typeck(owner);
            intravisit::walk_body(
                &mut Calls {
                    out: &mut o,
                    tcx,
                    owner,
                    results,
                },
                tcx.hir_body_owned_by(owner),
            );
        }
    }
    for id in tcx.hir_crate_items(()).definitions() {
        let id = id.to_def_id();
        // Also one that nothing calls: its row shows that this build compiled it.
        if matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn) {
            o.def(id);
        }
        if tcx.def_kind(id) == DefKind::AssocFn
            && tcx.def_kind(tcx.parent(id)) == (DefKind::Impl { of_trait: true })
            && let Some(slot) = tcx.trait_item_of(id)
        {
            let (slot, item) = (o.def(slot), o.def(id));
            o.rows
                .push(format!(r#"{{"row":"impl","slot":{slot},"item":{item}}}"#));
        }
    }

    let options = &tcx.sess.opts;
    let variable = |name: &str| std::env::var(name).unwrap_or_default();
    let mut cfg: Vec<String> = tcx
        .sess
        .config
        .iter()
        .map(|(key, value)| value.map_or(key.to_string(), |value| format!("{key}=\"{value}\"")))
        .collect();
    cfg.sort();
    let types = tcx
        .crate_types()
        .iter()
        .map(|kind| json(&format!("{kind:?}").to_lowercase()));
    let root = tcx
        .sess
        .local_crate_source_file()
        .and_then(|file| file.local_path().map(|p| p.to_path_buf()));
    let root = std::env::current_dir()
        .unwrap()
        .join(root.unwrap_or_default());
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let head = format!(
        r#"{{"row":"context","package":{},"manifest":{},"crate":{},"root":{},"types":{},"test":{},"triple":{},"rustc":{},"cfg":{}}}"#,
        json(&variable("CARGO_PKG_NAME")),
        json(&variable("CARGO_MANIFEST_DIR")),
        json(tcx.crate_name(LOCAL_CRATE).as_str()),
        json(&root.to_string_lossy()),
        list(types),
        options.test,
        json(&options.target_triple.to_string()),
        json(tcx.sess.cfg_version),
        list(cfg.iter().map(|c| json(c))),
    );
    let files = o.files.iter().enumerate().map(|(id, file)| {
        format!(
            r#"{{"row":"file","id":{id},"path":{},"hash":{}}}"#,
            json(&file.path),
            json(&file.hash)
        )
    });
    let rows: Vec<String> = [head]
        .into_iter()
        .chain(files)
        .chain(o.rows.iter().cloned())
        .collect();
    let name = format!(
        "{}-{}.jsonl",
        tcx.crate_name(LOCAL_CRATE),
        std::process::id()
    );
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&name), rows.join("\n") + "\n").unwrap();
    dir.join(name)
}

/// The ledger of this compilation, sealed only once the whole analysis has passed.
struct Probe(Option<PathBuf>);

impl Callbacks for Probe {
    fn after_expansion<'tcx>(
        &mut self,
        _: &rustc_interface::interface::Compiler,
        tcx: TyCtxt<'tcx>,
    ) -> Compilation {
        if let Some(dir) = std::env::var_os("RUSTC_CHECK_OUT")
            && tcx.dcx().has_errors().is_none()
        {
            self.0 = Some(run(tcx, dir.into()));
        }
        Compilation::Continue
    }

    fn after_analysis<'tcx>(
        &mut self,
        _: &rustc_interface::interface::Compiler,
        tcx: TyCtxt<'tcx>,
    ) -> Compilation {
        if let Some(path) = self.0.take()
            && tcx.dcx().has_errors().is_none()
        {
            let mut text = std::fs::read_to_string(&path).unwrap();
            text.push_str("{\"row\":\"sealed\"}\n");
            std::fs::write(path, text).unwrap();
        }
        Compilation::Continue
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    // Cargo passes a wrapper the real compiler first.
    if args.get(1).is_some_and(|arg| arg.ends_with("rustc")) {
        args.remove(1);
    }
    args[0] = "rustc".into();
    // Only the crates named may use unstable features. The variable is set in this process alone, so
    // build scripts never see it: some crates look for it and switch nightly code on. What runs
    // inside this process while it compiles such a crate does see it: proc macros, and `env!`.
    let name = std::env::var("CARGO_CRATE_NAME").unwrap_or_default();
    if std::env::var("RUSTC_CHECK_UNSTABLE")
        .is_ok_and(|names| names.split(',').any(|one| one == name))
    {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::set_var("RUSTC_BOOTSTRAP", &name) };
    }
    rustc_driver::install_ice_hook(rustc_driver::DEFAULT_BUG_REPORT_URL, |_| ());
    rustc_driver::run_compiler(&args, &mut Probe(None));
}
