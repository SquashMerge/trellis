//! Syntax-derived evidence: the reference `method_evidence` branch roles, error tags and
//! def/use links, and the seven compiler fields from syntax alone.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use regex::Regex;

use super::segment::{Extracted, Symbols, SyntaxBlock};
use super::text;

/// The effects vocabulary of the v2 packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effect {
    State,
    Local,
    Receiver,
    Scheduled,
    Io,
    Mutation,
    Diagnostic,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Effect::State => "state",
            Effect::Local => "local",
            Effect::Receiver => "receiver",
            Effect::Scheduled => "scheduled",
            Effect::Io => "io",
            Effect::Mutation => "mutation",
            Effect::Diagnostic => "diagnostic",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "state" => Effect::State,
            "local" => Effect::Local,
            "receiver" => Effect::Receiver,
            "scheduled" => Effect::Scheduled,
            "io" => Effect::Io,
            "mutation" => Effect::Mutation,
            "diagnostic" => Effect::Diagnostic,
            _ => return None,
        })
    }
}

/// The seven compiler fields of one block. Block references are indexes into the method's
/// blocks, and lists keep the order given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub depends_on: Vec<usize>,
    pub controls: Vec<usize>,
    pub predecessors: Vec<usize>,
    pub targets: Vec<String>,
    pub effects: Vec<Effect>,
    pub unresolved: u32,
    pub exits: bool,
}

/// A block's syntax evidence: the v1 node without its line index and header, which the
/// block holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SyntaxEvidence {
    /// `[owner, branch]` pairs, outermost first.
    pub branches: Vec<(usize, &'static str)>,
    /// Sorted error tags.
    pub errors: Vec<&'static str>,
    /// The syntax def/use estimate, in source order.
    pub depends_on: Vec<usize>,
}

const IF: &[&str] = &["if_statement", "if_expression", "elif_clause"];
const LOOP: &[&str] = &[
    "for_statement",
    "while_statement",
    "while_expression",
    "for_expression",
    "loop_expression",
    "for_in_statement",
    "enhanced_for_statement",
    "do_statement",
];
const SELECT: &[&str] = &[
    "match_expression",
    "switch_expression",
    "switch_statement",
    "type_switch_statement",
    "expression_switch_statement",
    "select_statement",
    "match_statement",
];

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("reference pattern compiles")
}

// The reference's patterns. They run on `text::regex_view`, which keeps Python's `\w`, `\b`
// and `\s` classes; none uses lookaround.
static ERROR_TEST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\b(?:Err\s*\(|[a-zA-Z_]*[Ee]rr(?:or)?\b\s*(?:!=|!==|\)|:|$)|is_err\s*\(|failed\b|failure\b|isError\b)",
    )
});
static LOG: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\b(?:log(?:ger)?\.|tracing::|console\.|(?:warn|debug|error|trace|info)!)")
});
static TERMINAL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\s*(?:return|raise|throw|continue|break|panic!?)\b"));
static RAISE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^(?:raise\b|throw\b|panic[!(]|bail!|unreachable!|(?:return\s+)?Err\s*\(|return\s+.*(?:\berr\w*\b|\bErr\w*\b|errors\.|fmt\.Errorf))",
    )
});
static PROPAGATE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\?\s*[;,)]?$"));
static ABSENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(?:None|NotFound|is_none)\b"));
static SUCCESS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\b(?:Ok\(|Some\(|is_ok\(|err\s*==\s*nil)"));

fn search(re: &Regex, s: &str) -> bool {
    re.is_match(&text::regex_view(s))
}

/// A scope entry: the branch role a block is under, or the case it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Scope {
    Role(&'static str),
    Case(usize),
}

/// One definition of a symbol: the defining block, the scope it is visible in, and whether
/// it declares a local.
type Definition = (usize, BTreeMap<usize, Scope>, bool);

/// `_link`: branch roles, error tags and syntax def/use links, in source order.
pub(super) fn link(blocks: &[SyntaxBlock], symbols: &[Symbols]) -> Vec<SyntaxEvidence> {
    let mut fails = vec![false; blocks.len()];
    for block in blocks {
        if block.role == "then"
            && let Some(parent) = block.parent
            && search(&RAISE, &block.header)
        {
            fails[parent] = true;
        }
    }
    let mut out: Vec<SyntaxEvidence> = Vec::with_capacity(blocks.len());
    let mut history: HashMap<&str, Vec<Definition>> = HashMap::new();
    let mut guards: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    for (k, n) in blocks.iter().enumerate() {
        let parent = n.parent;
        let mut branches = path(k, blocks);
        let recent = guards
            .get(&parent)
            .map_or(&[][..], |list| &list[list.len().saturating_sub(2)..]);
        for &prev in recent {
            if Some(prev) != parent && !branches.iter().any(|&(key, _)| key == prev) {
                branches.push((prev, "after_exit"));
            }
        }
        if let Some(p) = parent
            && n.role == "then"
            && search(&TERMINAL, &n.header)
            && IF.contains(&blocks[p].syntax.as_str())
        {
            guards.entry(blocks[p].parent).or_default().push(p);
        }
        if n.role == "alternate"
            && let Some(p) = parent
        {
            let list = guards.entry(blocks[p].parent).or_default();
            list.retain(|&g| g != p);
        }
        let errors = errors(n, &symbols[k], fails[k], &branches, &out);
        let mut scope: BTreeMap<usize, Scope> = BTreeMap::new();
        let mut cur = k;
        while let Some(owner) = blocks[cur].parent {
            let value =
                if SELECT.contains(&blocks[owner].syntax.as_str()) || blocks[cur].role == "case" {
                    Scope::Case(cur)
                } else {
                    Scope::Role(blocks[cur].role)
                };
            scope.insert(owner, value);
            cur = owner;
        }
        let mut refs = BTreeSet::new();
        for symbol in &symbols[k].reads {
            let Some(defs) = history.get(symbol.as_str()) else {
                continue;
            };
            for (key, place, local) in defs.iter().rev() {
                if *local
                    && !scope.contains_key(key)
                    && place.iter().any(|(a, v)| scope.get(a) != Some(v))
                {
                    continue;
                }
                if place
                    .iter()
                    .any(|(a, v)| scope.get(a).is_some_and(|s| s != v))
                {
                    continue;
                }
                refs.insert(*key);
                if place.iter().all(|(a, v)| scope.get(a) == Some(v)) {
                    break;
                }
            }
        }
        for symbol in &symbols[k].defs {
            let mut place = scope.clone();
            let syntax = n.syntax.as_str();
            if IF.contains(&syntax)
                || LOOP.contains(&syntax)
                || n.role == "case"
                || n.role == "handler"
            {
                place.insert(
                    k,
                    Scope::Role(if IF.contains(&syntax) { "then" } else { "body" }),
                );
            }
            history.entry(symbol.as_str()).or_default().push((
                k,
                place,
                symbols[k].local.contains(symbol),
            ));
        }
        out.push(SyntaxEvidence {
            branches,
            errors,
            depends_on: refs.into_iter().collect(),
        });
    }
    out
}

/// `_path`: the branch each enclosing owner puts a block in, outermost first.
fn path(k: usize, blocks: &[SyntaxBlock]) -> Vec<(usize, &'static str)> {
    let mut links = Vec::new();
    let mut child = k;
    while let Some(owner) = blocks[child].parent {
        let role = blocks[child].role;
        let o = &blocks[owner];
        if matches!(
            role,
            "then" | "alternate" | "case" | "handler" | "cleanup" | "callback"
        ) || (role == "value" && o.role == "case")
        {
            links.push((owner, role));
        } else if LOOP.contains(&o.syntax.as_str()) {
            links.push((owner, "loop"));
        } else if matches!(
            o.syntax.as_str(),
            "try_statement" | "try_with_resources_statement"
        ) || matches!(o.role, "case" | "handler" | "alternate" | "cleanup")
        {
            links.push((owner, "body"));
        }
        child = owner;
    }
    links.reverse();
    links
}

/// `_errors`: the sorted error tags of one block.
fn errors(
    n: &SyntaxBlock,
    symbols: &Symbols,
    fails: bool,
    branches: &[(usize, &'static str)],
    earlier: &[SyntaxEvidence],
) -> Vec<&'static str> {
    let kind = n.syntax.as_str();
    let text = n.header.as_str();
    let mut flags = BTreeSet::new();
    if matches!(kind, "catch_clause" | "except_clause") || n.role == "handler" {
        flags.insert("handler");
    }
    if matches!(kind, "finally_clause" | "finally_block" | "defer_statement") || n.role == "cleanup"
    {
        flags.insert("cleanup");
    }
    if matches!(kind, "try_statement" | "try_with_resources_statement") {
        flags.insert("protected");
    }
    let last_arm = text.rsplit("=>").next().unwrap_or(text);
    if matches!(kind, "throw_statement" | "raise_statement")
        || search(&RAISE, text::strip(last_arm))
    {
        flags.insert("raise");
    }
    if fails && IF.contains(&kind) {
        flags.insert("guard");
    }
    if text.starts_with("ensure!(") || text.starts_with("assert!(") {
        flags.insert("guard");
    }
    if symbols.try_ || search(&PROPAGATE, text) {
        flags.insert("propagate");
    }
    if search(&LOG, text) {
        flags.insert("diagnostic");
    }
    if IF.contains(&kind) || n.role == "case" {
        if search(&ERROR_TEST, text) || search(&ABSENT, text) {
            flags.insert(if n.role == "case" { "handler" } else { "guard" });
        } else if search(&SUCCESS, text) {
            flags.insert("success");
        }
    }
    for &(key, branch) in branches {
        if branch == "after_exit" {
            continue;
        }
        let prev = &earlier[key].errors;
        let has = |tag: &str| prev.contains(&tag);
        if has("handler") || (has("guard") && branch == "then") {
            flags.insert("handler");
        }
        if has("guard") && branch == "alternate" {
            flags.insert("success");
        }
        if has("success") && branch == "alternate" {
            flags.insert("handler");
        }
        if has("cleanup") {
            flags.insert("cleanup");
        }
        if has("protected") && branch == "body" {
            flags.insert("protected");
        }
    }
    if flags.contains("handler")
        && matches!(
            kind,
            "return_statement" | "return_expression" | "continue_statement" | "continue_expression"
        )
        && !flags.contains("raise")
    {
        flags.insert("recovery");
    }
    flags.into_iter().collect()
}

/// The blocks a line maps to, as the reference projects frontend events onto blocks.
fn covering(blocks: &[SyntaxBlock], line: usize) -> impl Iterator<Item = usize> + '_ {
    blocks
        .iter()
        .enumerate()
        .filter(move |(_, b)| b.start <= line && line <= b.end)
        .map(|(i, _)| i)
}

/// The seven fields from syntax alone. `depends_on` is the syntax def/use estimate.
/// `controls` projects each control construct onto the blocks that start inside it, and
/// `exits` marks the block an exit construct starts in, with the reference projection's
/// line rule (`extractor/adapters/packets.py`): a control construct belongs to the first
/// block on its first line that owns other blocks, else the first block on that line; an
/// exit belongs to the last block covering its line. No call is resolved, so `targets`,
/// `effects`, `predecessors` and `unresolved` stay empty, the ablation convention.
pub(super) fn syntax_facts(extracted: &Extracted, evidence: &[SyntaxEvidence]) -> Vec<Facts> {
    let blocks = &extracted.blocks;
    let mut facts: Vec<Facts> = evidence
        .iter()
        .map(|e| Facts {
            depends_on: e.depends_on.clone(),
            ..Facts::default()
        })
        .collect();
    let owners: BTreeSet<usize> = blocks.iter().filter_map(|b| b.parent).collect();
    let mut controls = vec![BTreeSet::new(); blocks.len()];
    for &(first, last) in &extracted.controls {
        let mut hits = covering(blocks, first).peekable();
        let Some(&fallback) = hits.peek() else {
            continue;
        };
        let owner = hits.find(|i| owners.contains(i)).unwrap_or(fallback);
        for (i, block) in blocks.iter().enumerate() {
            if first <= block.start && block.start <= last && owner < i {
                controls[i].insert(owner);
            }
        }
    }
    for &line in &extracted.exits {
        if let Some(last) = covering(blocks, line).last() {
            facts[last].exits = true;
        }
    }
    for (fact, set) in facts.iter_mut().zip(controls) {
        fact.controls = set.into_iter().collect();
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::super::{Language, segment};
    use super::*;

    fn evidence(language: Language, method: &str) -> (Extracted, Vec<SyntaxEvidence>) {
        let extracted = segment::extract(language, method).unwrap();
        let linked = link(&extracted.blocks, &extracted.symbols);
        (extracted, linked)
    }

    #[test]
    fn def_use_links_follow_prior_definitions() {
        let method = "fn f(a: u32) -> u32 {\n    let x = a + 1;\n    let y = x * 2;\n    if y > 3 {\n        let x = 0;\n        return x;\n    }\n    x + y\n}";
        let (_, linked) = evidence(Language::Rust, method);
        let deps: Vec<_> = linked.iter().map(|e| e.depends_on.clone()).collect();
        assert_eq!(
            deps,
            vec![vec![], vec![0], vec![1], vec![], vec![3], vec![0, 1]]
        );
    }

    #[test]
    fn branches_and_error_tags_follow_the_reference() {
        let method = "fn f(v: Option<u32>) -> Result<u32, E> {\n    if v.is_none() {\n        return Err(E::Missing);\n    }\n    let n = load(v)?;\n    tracing::info!(\"loaded\");\n    Ok(n)\n}";
        let (extracted, linked) = evidence(Language::Rust, method);
        assert_eq!(extracted.blocks.len(), 5);
        assert_eq!(linked[0].errors, ["guard"]);
        assert_eq!(linked[1].branches, [(0, "then")]);
        assert_eq!(linked[1].errors, ["handler", "raise"]);
        assert_eq!(linked[2].branches, [(0, "after_exit")]);
        assert_eq!(linked[2].errors, ["propagate"]);
        assert_eq!(linked[3].errors, ["diagnostic"]);
        assert_eq!(linked[4].depends_on, [2]);
    }

    #[test]
    fn structural_controls_and_exits_use_the_projection_line_rule() {
        let method = "fn f(v: u32) -> u32 {\n    for i in 0..v {\n        if i > 2 {\n            break;\n        }\n    }\n    v\n}";
        let (extracted, linked) = evidence(Language::Rust, method);
        let facts = syntax_facts(&extracted, &linked);
        let controls: Vec<_> = facts.iter().map(|f| f.controls.clone()).collect();
        assert_eq!(controls, vec![vec![], vec![0], vec![0, 1], vec![]]);
        let exits: Vec<_> = facts.iter().map(|f| f.exits).collect();
        assert_eq!(exits, [false, false, true, false]);
        assert!(
            facts
                .iter()
                .all(|f| f.targets.is_empty() && f.unresolved == 0)
        );
    }
}
