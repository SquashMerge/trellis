//! #1788: what one Rust document's own macros could do to its literals and bindings, read from
//! its whole text with the region scanner's [`Lexer`]: which `#[macro_use]` words are
//! attributes (C2), which local `macro_rules!` are literal-inert and which invocations resolve
//! to them (A), whether a macro could generate a binding (C3), and which macros' bodies hold a
//! `mod` token (C4). Only token shapes are read; no macro is expanded.
use super::*;

/// How many local definitions one document read examines (A5).
pub(super) const DEFINITIONS: usize = 64;
/// How many bytes of definition text one document read parses (A5).
pub(super) const DEFINITION_BYTES: usize = 64 << 10;
/// How deep local macros may invoke one another (A5).
pub(super) const DEPTH: usize = 8;
/// How many analysis steps one document read takes over its definitions: parsed tokens,
/// visited nodes and neighbour sets, nested repetitions included (A5). Past it, the definition
/// being judged and every later one are not inert.
pub(super) const STEPS: usize = 1 << 18;
/// How deeply a definition's groups and repetitions may nest (A5).
pub(super) const NESTING: usize = 32;

/// The analysis steps one document read has taken, and whether its nesting bound was
/// passed. Either latches: every later definition in the document is not inert.
#[derive(Default)]
struct Budget {
    used: std::cell::Cell<usize>,
    too_deep: std::cell::Cell<bool>,
}

impl Budget {
    /// Take `steps` more; whether the total is still within [`STEPS`].
    fn charge(&self, steps: usize) -> bool {
        let used = self.used.get().saturating_add(steps);
        self.used.set(used);
        used <= STEPS
    }

    fn exhausted(&self) -> bool {
        self.used.get() > STEPS || self.too_deep.get()
    }
}

/// The words that bind a name or load a module (C3, C4, T9).
const BINDING: &[&[u8]] = &[b"mod", b"use", b"extern", b"macro", b"macro_rules"];

/// Built-in macros a transcriber may never invoke (T1), listed or not.
const NEVER_PROVED: &[&[u8]] = &[
    b"include",
    b"include_str",
    b"include_bytes",
    b"concat",
    b"env",
    b"option_env",
    b"concat_idents",
    b"macro_rules",
];

/// Multi-character punctuation, longest first. Adjacent punctuation bytes are read as one of
/// these where they spell one, so `!=` is not a `!` and `=>` is not an `=`.
const JOINED: &[&[u8]] = &[
    b"<<=", b">>=", b"...", b"..=", b"::", b"->", b"=>", b"==", b"!=", b"<=", b">=", b"&&", b"||",
    b"+=", b"-=", b"*=", b"/=", b"%=", b"^=", b"&=", b"|=", b"<<", b">>", b"..",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Punct,
    Literal,
    Lifetime,
    Open,
    Close,
}

#[derive(Clone, Copy, Debug)]
struct Tok {
    from: usize,
    to: usize,
    kind: Kind,
}

/// What an open delimiter opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opened {
    Plain,
    Attribute,
    Invocation(usize),
    Definition(usize),
}

/// An open delimiter, with what it and the groups around it are, so the walk never reads
/// its open groups again.
#[derive(Clone, Copy)]
struct Frame {
    open: usize,
    opened: Opened,
    /// Whether this group or one around it is an attribute, a definition or not plain, and
    /// the innermost invocation.
    in_attribute: bool,
    in_definition: bool,
    in_other: bool,
    invocation: Option<usize>,
    /// Whether its tokens hold a binding word, a `mod`, or an attribute with the word `path`:
    /// passed on to the group around it when it closes.
    binding: bool,
    module: bool,
    carries_path: bool,
}

/// One macro invocation written in the document: `path ! group`.
struct Invocation {
    /// The token indices of its path's words, and whether a `::` leads it.
    path: Vec<usize>,
    leading: bool,
    /// The token the path starts at (its leading `::`, if any).
    start: usize,
    /// The innermost invocation around it.
    outer: Option<usize>,
    /// Whether it is written inside a `macro_rules!` body, where it is a template.
    templated: bool,
    /// Whether its tokens hold an attribute with the word `path` (A3).
    carries_path: bool,
    /// Whether its tokens hold a binding word (C3(a)).
    binding: bool,
}

/// One `macro_rules! name { … }` written in the document.
struct Definition {
    /// In NFC ([`macro_name`]), and whether the name as written is ASCII: U+212A is `K` in NFC.
    name: Vec<u8>,
    ascii: bool,
    /// The `macro_rules` word, and the body's open and close delimiters.
    keyword: usize,
    open: usize,
    close: usize,
    /// Outside every macro's tokens and every attribute (A1.1).
    local: bool,
    /// The innermost group around it, and where its textual scope ends: that group's end, or
    /// the text's.
    parent: Option<usize>,
    scope_end: usize,
    /// Whether its body holds a binding word (C3(a)) or a `mod` (C4).
    binding: bool,
    module: bool,
}

/// One document's tokens and the macro facts read from them.
pub(super) struct Document<'t> {
    text: &'t [u8],
    toks: Vec<Tok>,
    /// The scan was whole and every delimiter is balanced (A1.3).
    whole: bool,
    opened: BTreeMap<usize, Opened>,
    invocations: Vec<Invocation>,
    definitions: Vec<Definition>,
    /// The offsets of the `macro_use` words that could be an attribute (C2).
    pub(super) macro_use: Vec<usize>,
    /// The names a `macro m` item defines (A1.5).
    declared: BTreeSet<Vec<u8>>,
    budget: Budget,
}

impl<'t> Document<'t> {
    pub(super) fn read(text: &'t [u8]) -> Self {
        let mut lexer = Lexer::new(text);
        let mut toks: Vec<Tok> = Vec::new();
        for (from, to, lexeme) in lexer.by_ref() {
            let kind = match lexeme {
                Lexeme::Comment => continue,
                Lexeme::Char | Lexeme::Str(..) => Kind::Literal,
                Lexeme::Quote => Kind::Lifetime,
                Lexeme::Word => {
                    // A lifetime is its quote and the word after it.
                    if let Some(last) = toks.last_mut()
                        && last.kind == Kind::Lifetime
                        && last.to == from
                    {
                        last.to = to;
                        continue;
                    }
                    Kind::Word
                }
                Lexeme::Punct => match text[from] {
                    b'(' | b'[' | b'{' => Kind::Open,
                    b')' | b']' | b'}' => Kind::Close,
                    _ => Kind::Punct,
                },
            };
            toks.push(Tok { from, to, kind });
        }
        let mut document = Self {
            text,
            toks,
            whole: !lexer.uncertain,
            opened: BTreeMap::new(),
            invocations: Vec::new(),
            definitions: Vec::new(),
            macro_use: Vec::new(),
            declared: BTreeSet::new(),
            budget: Budget::default(),
        };
        document.walk();
        document
    }

    /// The analysis steps taken so far (A5).
    #[cfg(test)]
    pub(super) fn steps(&self) -> usize {
        self.budget.used.get()
    }

    fn word(&self, at: usize) -> &'t [u8] {
        let (tok, text) = (self.toks[at], self.text);
        &text[tok.from..tok.to]
    }

    fn is(&self, at: usize, kind: Kind, text: &[u8]) -> bool {
        self.toks
            .get(at)
            .is_some_and(|tok| tok.kind == kind && &self.text[tok.from..tok.to] == text)
    }

    /// The path of an invocation whose `!` is at `bang`: its words, whether a `::` leads it,
    /// and the token it starts at. `None` when no word precedes the `!`, or when the path is
    /// one keyword, which makes the `!` the prefix operator (C1).
    fn path_before(&self, bang: usize) -> Option<(Vec<usize>, bool, usize)> {
        let mut at = bang.checked_sub(1)?;
        if self.toks[at].kind != Kind::Word {
            return None;
        }
        let mut path = vec![at];
        let colons = |at: usize| {
            at >= 2 && self.is(at - 1, Kind::Punct, b":") && self.is(at - 2, Kind::Punct, b":")
        };
        let mut leading = false;
        while colons(at) {
            match at.checked_sub(3) {
                Some(word) if self.toks[word].kind == Kind::Word => {
                    path.push(word);
                    at = word;
                }
                _ => {
                    leading = true;
                    at -= 2;
                    break;
                }
            }
        }
        path.reverse();
        if !leading && path.len() == 1 && keyword(self.word(path[0])) {
            return None;
        }
        Some((path, leading, at))
    }

    /// One pass over the tokens: each delimiter's pair and what it opens, the invocations and
    /// definitions with their contexts, and the words C2, C3 and C4 read.
    fn walk(&mut self) {
        let mut stack: Vec<Frame> = Vec::new();
        let mut balanced = true;
        for at in 0..self.toks.len() {
            let tok = self.toks[at];
            match tok.kind {
                Kind::Open => {
                    let outer = stack.last().copied();
                    let opened = self.opening(at, outer);
                    self.opened.insert(at, opened);
                    let around = |of: fn(&Frame) -> bool| outer.as_ref().is_some_and(of);
                    stack.push(Frame {
                        open: at,
                        opened,
                        in_attribute: opened == Opened::Attribute
                            || around(|frame| frame.in_attribute),
                        in_definition: matches!(opened, Opened::Definition(_))
                            || around(|frame| frame.in_definition),
                        in_other: opened != Opened::Plain || around(|frame| frame.in_other),
                        invocation: match opened {
                            Opened::Invocation(index) => Some(index),
                            _ => outer.and_then(|frame| frame.invocation),
                        },
                        binding: false,
                        module: false,
                        carries_path: false,
                    });
                }
                Kind::Close => {
                    let closes = match self.text[tok.from] {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    match stack.pop() {
                        Some(frame) => {
                            balanced &= self.text[self.toks[frame.open].from] == closes;
                            if let Opened::Definition(index) = frame.opened {
                                self.definitions[index].close = at;
                            }
                            self.settle(frame, stack.last_mut());
                        }
                        None => balanced = false,
                    }
                }
                Kind::Word => {
                    let word = self.word(at);
                    if let Some(frame) = stack.last_mut() {
                        if stripped(word) == b"macro_use"
                            && (frame.in_attribute
                                || frame.in_definition
                                || frame.invocation.is_some())
                        {
                            self.macro_use.push(tok.from);
                        }
                        frame.carries_path |= stripped(word) == b"path" && frame.in_attribute;
                        frame.binding |= BINDING.contains(&word);
                        frame.module |= word == b"mod";
                    }
                    if word == b"macro"
                        && self
                            .toks
                            .get(at + 1)
                            .is_some_and(|next| next.kind == Kind::Word)
                    {
                        self.declared
                            .insert(macro_name(self.word(at + 1)).into_owned());
                    }
                }
                _ => {}
            }
        }
        self.whole &= balanced && stack.is_empty();
        while let Some(frame) = stack.pop() {
            self.settle(frame, stack.last_mut());
        }
    }

    /// Record what the tokens of a group read to its end hold, for it and the group around it.
    fn settle(&mut self, frame: Frame, outer: Option<&mut Frame>) {
        match frame.opened {
            Opened::Invocation(index) => {
                self.invocations[index].binding = frame.binding;
                self.invocations[index].carries_path = frame.carries_path;
            }
            Opened::Definition(index) => {
                self.definitions[index].binding = frame.binding;
                self.definitions[index].module = frame.module;
            }
            Opened::Plain | Opened::Attribute => {}
        }
        if let Some(outer) = outer {
            outer.binding |= frame.binding;
            outer.module |= frame.module;
            outer.carries_path |= frame.carries_path;
        }
    }

    /// What the open delimiter at `at`, directly inside `outer`, opens, recording an
    /// invocation or a definition.
    fn opening(&mut self, at: usize, outer: Option<Frame>) -> Opened {
        if at >= 3
            && self.toks[at - 1].kind == Kind::Word
            && self.is(at - 2, Kind::Punct, b"!")
            && self.toks[at - 3].kind == Kind::Word
            && stripped(self.word(at - 3)) == b"macro_rules"
            && self
                .path_before(at - 2)
                .is_some_and(|(path, _, _)| path.len() == 1)
        {
            let parent = outer.map(|frame| frame.open);
            self.definitions.push(Definition {
                name: macro_name(self.word(at - 1)).into_owned(),
                ascii: self.word(at - 1).is_ascii(),
                keyword: at - 3,
                open: at,
                close: at,
                local: outer.is_none_or(|frame| !frame.in_other),
                parent,
                scope_end: self.text.len(),
                binding: false,
                module: false,
            });
            return Opened::Definition(self.definitions.len() - 1);
        }
        if at >= 1
            && self.is(at - 1, Kind::Punct, b"!")
            && let Some((path, leading, start)) = self.path_before(at - 1)
        {
            self.invocations.push(Invocation {
                path,
                leading,
                start,
                outer: outer.and_then(|frame| frame.invocation),
                templated: outer.is_some_and(|frame| frame.in_definition),
                carries_path: false,
                binding: false,
            });
            return Opened::Invocation(self.invocations.len() - 1);
        }
        let hash = |before: usize| self.is(before, Kind::Punct, b"#");
        if self.text[self.toks[at].from] == b'['
            && at >= 1
            && (hash(at - 1) || (at >= 2 && self.is(at - 1, Kind::Punct, b"!") && hash(at - 2)))
        {
            return Opened::Attribute;
        }
        Opened::Plain
    }

    /// The scope end, as a byte offset, of each definition: its enclosing group's end (A2).
    fn scopes(&mut self) {
        let mut ends: BTreeMap<usize, usize> = BTreeMap::new();
        let mut stack = Vec::new();
        for (at, tok) in self.toks.iter().enumerate() {
            match tok.kind {
                Kind::Open => stack.push(at),
                Kind::Close => {
                    if let Some(open) = stack.pop() {
                        ends.insert(open, tok.to);
                    }
                }
                _ => {}
            }
        }
        for definition in &mut self.definitions {
            if let Some(parent) = definition.parent {
                definition.scope_end = ends.get(&parent).copied().unwrap_or(self.text.len());
            }
        }
    }

    /// Whether `crate_name::name!` or an unqualified `name!` is a proved list macro under
    /// `identity`, or a qualified [`QUALIFIED_MACROS`] one. `include!` is never one here.
    fn proved(&self, identity: &Identity, qualifiers: &[&[u8]], name: &[u8]) -> bool {
        if identity.poisoned || name == b"include" {
            return false;
        }
        match qualifiers {
            [] => listed(name) && !identity.untrusted.contains(name),
            [crate_name] => {
                qualified(crate_name, name) || (listed(name) && home(name).contains(crate_name))
            }
            _ => false,
        }
    }

    fn invocation_names(&self, invocation: &Invocation) -> (Vec<&'t [u8]>, &'t [u8]) {
        let mut names: Vec<&[u8]> = invocation
            .path
            .iter()
            .map(|&at| stripped(self.word(at)))
            .collect();
        let name = names.pop().unwrap_or_default();
        (names, name)
    }

    /// The offsets of the invocations that resolve to a literal-inert local macro (A), never
    /// one whose name as written isn't ASCII, in a definition or the invocation (#2154), or
    /// none when the document cannot prove any: its scan is not whole, its scope is poisoned
    /// (`identity`), or it has a `#[macro_use]`.
    pub(super) fn inert(&mut self, identity: &Identity) -> BTreeSet<usize> {
        if !self.whole || identity.poisoned || !self.macro_use.is_empty() {
            return BTreeSet::new();
        }
        self.scopes();
        let mut untrusted: BTreeSet<Vec<u8>> = BTreeSet::new();
        // Each definition's depth when it is inert.
        let mut depths: Vec<Option<usize>> = Vec::with_capacity(self.definitions.len());
        let (mut examined, mut bytes, mut over) = (0_usize, 0_usize, false);
        for index in 0..self.definitions.len() {
            let depth = if self.definitions[index].local {
                examined += 1;
                let definition = &self.definitions[index];
                bytes = bytes.saturating_add(
                    self.toks[definition.close].to - self.toks[definition.open].from,
                );
                over |= bytes > DEFINITION_BYTES;
                if examined > DEFINITIONS || over {
                    None
                } else {
                    self.judge(index, identity, &untrusted, &depths)
                }
            } else {
                None
            };
            if depth.is_none() {
                untrusted.insert(self.definitions[index].name.clone());
            }
            depths.push(depth);
        }
        let mut named: BTreeMap<&[u8], Vec<&Definition>> = BTreeMap::new();
        for definition in &self.definitions {
            named.entry(&definition.name).or_default().push(definition);
        }
        let mut inert = BTreeSet::new();
        for invocation in &self.invocations {
            let (qualifiers, name) = self.invocation_names(invocation);
            if invocation.templated
                || invocation.leading
                || !qualifiers.is_empty()
                || invocation.carries_path
                || !name.is_ascii()
                || untrusted.contains(name)
            {
                continue;
            }
            let at = self.toks[invocation.path[0]].from;
            if named.get(name).is_some_and(|definitions| {
                definitions.iter().any(|definition| {
                    self.toks[definition.close].to <= at && at < definition.scope_end
                })
            }) {
                inert.insert(at);
            }
        }
        inert
    }

    /// Whether the local definition at `index` is literal-inert (A1.2, A1.5, A3, A4), with its
    /// depth. Earlier definitions are already judged in `depths`.
    fn judge(
        &self,
        index: usize,
        identity: &Identity,
        untrusted: &BTreeSet<Vec<u8>>,
        depths: &[Option<usize>],
    ) -> Option<usize> {
        let definition = &self.definitions[index];
        let name = definition.name.as_slice();
        if !definition.ascii
            || listed(name)
            || self.declared.contains(name)
            || !self.attributes_allow(definition)
        {
            return None;
        }
        let arms = Arms::parse(self, definition.open + 1, definition.close)?;
        let mut depth = 0;
        {
            let mut local = |invoked: &[u8]| -> bool {
                if invoked == name {
                    return true;
                }
                if untrusted.contains(invoked) {
                    return false;
                }
                let keyword = self.toks[definition.keyword].from;
                let mut found = false;
                for (other, earlier) in self.definitions.iter().enumerate() {
                    if earlier.name != invoked {
                        continue;
                    }
                    // Every definition of `n` comes before this one, in its block or an enclosing
                    // one, and is inert (A4).
                    let Some(Some(inner)) = depths.get(other) else {
                        return false;
                    };
                    if !(self.toks[earlier.close].to <= keyword && keyword < earlier.scope_end) {
                        return false;
                    }
                    depth = depth.max(inner + 1);
                    found = true;
                }
                found
            };
            for arm in &arms.0 {
                arm.check(self, identity, &mut local)?;
            }
        }
        (depth <= DEPTH && !self.budget.exhausted()).then_some(depth)
    }

    /// A1.2: a definition's outer attributes are all on the closed list.
    fn attributes_allow(&self, definition: &Definition) -> bool {
        let mut at = definition.keyword;
        while at >= 1 && self.is(at - 1, Kind::Close, b"]") {
            let close = at - 1;
            let Some(open) = self.pair_back(close) else {
                return false;
            };
            if open >= 2
                && self.is(open - 1, Kind::Punct, b"!")
                && self.is(open - 2, Kind::Punct, b"#")
            {
                // An inner attribute belongs to the enclosing item.
                break;
            }
            if !(open >= 1 && self.is(open - 1, Kind::Punct, b"#")) {
                return false;
            }
            let words: Vec<&[u8]> = (open + 1..close)
                .take_while(|&at| {
                    self.toks[at].kind == Kind::Word || self.is(at, Kind::Punct, b":")
                })
                .filter(|&at| self.toks[at].kind == Kind::Word)
                .map(|at| self.word(at))
                .collect();
            let rest = open
                + 1
                + (open + 1..close)
                    .take_while(|&at| {
                        self.toks[at].kind == Kind::Word || self.is(at, Kind::Punct, b":")
                    })
                    .count();
            let allowed = match words.as_slice() {
                [b"macro_export"] => rest == close,
                [b"allow" | b"expect" | b"warn" | b"deny" | b"forbid" | b"doc"] => true,
                [b"rustfmt", b"skip"] => rest == close,
                [b"clippy", ..] => true,
                _ => false,
            };
            if !allowed {
                return false;
            }
            at = open - 1;
        }
        true
    }

    /// The open delimiter that the close at `close` pairs with.
    fn pair_back(&self, close: usize) -> Option<usize> {
        let mut depth = 0_usize;
        for at in (0..=close).rev() {
            match self.toks[at].kind {
                Kind::Close => depth += 1,
                Kind::Open => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// C3: whether a macro could generate a binding in this document, given the proved names
    /// (`identity`) and the inert invocations (`inert`).
    pub(super) fn binding_open(&self, identity: &Identity, inert: &BTreeSet<usize>) -> bool {
        // A text not read whole could hide any of these past where the scan stopped.
        if !self.whole || self.definitions.iter().any(|definition| definition.binding) {
            return true;
        }
        let inert_at =
            |invocation: &Invocation| inert.contains(&self.toks[invocation.path[0]].from);
        // Whether each invocation is inside an inert one's tokens; an outer one comes first.
        let mut in_inert: Vec<bool> = Vec::with_capacity(self.invocations.len());
        for invocation in &self.invocations {
            in_inert.push(
                invocation
                    .outer
                    .is_some_and(|outer| in_inert[outer] || inert_at(&self.invocations[outer])),
            );
        }
        for (invocation, in_inert) in self.invocations.iter().zip(in_inert) {
            if invocation.templated {
                continue;
            }
            let (qualifiers, name) = self.invocation_names(invocation);
            let proved = self.proved(identity, &qualifiers, name);
            // (a) A binding word where a macro other than a proved one could emit it.
            if invocation.binding && !proved {
                return true;
            }
            // (b) An unseen expansion in item or statement position, or in an inert macro's
            // tokens.
            if proved || inert_at(invocation) {
                continue;
            }
            let statement = match invocation.start.checked_sub(1) {
                None => true,
                Some(before) => {
                    self.is(before, Kind::Punct, b";")
                        || self.is(before, Kind::Open, b"{")
                        || self.is(before, Kind::Close, b"}")
                        || (self.is(before, Kind::Close, b"]")
                            && self.pair_back(before).is_some_and(|open| {
                                self.opened.get(&open) == Some(&Opened::Attribute)
                            }))
                }
            };
            if statement || in_inert {
                return true;
            }
        }
        false
    }

    /// C4: the names of the macros whose `macro_rules!` body holds a `mod` token.
    pub(super) fn module_macros(&self) -> BTreeSet<Vec<u8>> {
        self.definitions
            .iter()
            .filter(|definition| definition.module)
            .map(|definition| definition.name.clone())
            .collect()
    }
}

/// A metavariable's fragment class (A3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    /// `tt`: any single token or group.
    Wild,
    /// `ident`, `path`: can stand before `!` or `::`.
    Name,
    /// Any other kind: one opaque nonterminal.
    Atom,
}

fn class(fragment: &[u8]) -> Option<(Class, bool)> {
    // The class, and whether a capture of this kind can hold a macro invocation (T8).
    Some(match fragment {
        b"tt" => (Class::Wild, true),
        b"ident" | b"path" => (Class::Name, false),
        b"literal" | b"lifetime" | b"vis" => (Class::Atom, false),
        b"expr" | b"expr_2021" | b"ty" | b"pat" | b"pat_param" | b"stmt" | b"block" | b"item"
        | b"meta" => (Class::Atom, true),
        _ => return None,
    })
}

/// One element of a parsed matcher or transcriber.
#[derive(Debug)]
struct Node {
    id: usize,
    elem: Elem,
}

#[derive(Debug)]
enum Elem {
    Word(Vec<u8>),
    /// Punctuation, joined as [`JOINED`] spells it.
    Punct(Vec<u8>),
    Literal,
    Lifetime,
    Group(Vec<Node>),
    /// A metavariable, with its fragment kind in a matcher.
    Var(Vec<u8>, Option<Vec<u8>>),
    Crate,
    Rep {
        body: Vec<Node>,
        separator: Option<Vec<u8>>,
        op: u8,
    },
}

/// What is next to an element after flattening repetitions.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Next {
    /// The edge of the enclosing group.
    Edge,
    Word(Vec<u8>),
    Punct(Vec<u8>),
    Literal,
    Lifetime,
    /// A neighbouring group's delimiter.
    Delimiter,
    Var(Class),
    Crate,
    /// The same capture again, in a repetition of that capture alone with no separator.
    Run,
}

/// A parser over a definition body's tokens.
struct Parser<'d, 't> {
    document: &'d Document<'t>,
    at: usize,
    end: usize,
    ids: usize,
    nesting: usize,
}

impl Parser<'_, '_> {
    fn peek(&self) -> Option<Tok> {
        (self.at < self.end).then(|| self.document.toks[self.at])
    }

    /// The joined punctuation at the cursor, and how many tokens it spans.
    fn punct(&self) -> (Vec<u8>, usize) {
        let toks = &self.document.toks;
        let text = self.document.text;
        for joined in JOINED {
            let n = joined.len();
            if self.at + n <= self.end
                && (0..n).all(|i| {
                    let tok = toks[self.at + i];
                    tok.kind == Kind::Punct
                        && text[tok.from] == joined[i]
                        && (i == 0 || toks[self.at + i - 1].to == tok.from)
                })
            {
                return (joined.to_vec(), n);
            }
        }
        (text[toks[self.at].from..toks[self.at].to].to_vec(), 1)
    }

    fn node(&mut self, elem: Elem) -> Node {
        self.ids += 1;
        Node { id: self.ids, elem }
    }

    /// The elements up to `end` (a group's close), in a matcher when `matcher`.
    fn elements(&mut self, end: usize, matcher: bool) -> Option<Vec<Node>> {
        if self.nesting >= NESTING {
            self.document.budget.too_deep.set(true);
            return None;
        }
        if !self.document.budget.charge(1) {
            return None;
        }
        self.nesting += 1;
        let outer = self.end;
        self.end = end;
        let mut nodes = Vec::new();
        while let Some(tok) = self.peek() {
            let elem = match tok.kind {
                Kind::Word => {
                    self.at += 1;
                    Elem::Word(self.document.text[tok.from..tok.to].to_vec())
                }
                Kind::Literal => {
                    self.at += 1;
                    Elem::Literal
                }
                Kind::Lifetime => {
                    self.at += 1;
                    Elem::Lifetime
                }
                Kind::Open => {
                    let close = self.close(self.at)?;
                    self.at += 1;
                    let body = self.elements(close, matcher)?;
                    self.at = close + 1;
                    Elem::Group(body)
                }
                Kind::Close => return None,
                Kind::Punct if self.document.text[tok.from] == b'$' => {
                    self.at += 1;
                    self.metavariable(matcher)?
                }
                Kind::Punct => {
                    let (text, n) = self.punct();
                    self.at += n;
                    Elem::Punct(text)
                }
            };
            if !self.document.budget.charge(1) {
                return None;
            }
            let node = self.node(elem);
            nodes.push(node);
        }
        self.end = outer;
        self.nesting -= 1;
        Some(nodes)
    }

    /// The close that pairs with the open at `at`, within the parser's end.
    fn close(&self, at: usize) -> Option<usize> {
        let mut depth = 0_usize;
        for index in at..self.end {
            if !self.document.budget.charge(1) {
                return None;
            }
            match self.document.toks[index].kind {
                Kind::Open => depth += 1,
                Kind::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The element after a `$` (T5, T7).
    fn metavariable(&mut self, matcher: bool) -> Option<Elem> {
        let tok = self.peek()?;
        let text = self.document.text;
        match tok.kind {
            Kind::Word => {
                self.at += 1;
                let name = stripped(&text[tok.from..tok.to]).to_vec();
                if !matcher {
                    return Some(if &text[tok.from..tok.to] == b"crate" {
                        Elem::Crate
                    } else {
                        Elem::Var(name, None)
                    });
                }
                if !(self.peek()?.kind == Kind::Punct && text[self.peek()?.from] == b':') {
                    return None;
                }
                self.at += 1;
                let fragment = self.peek().filter(|tok| tok.kind == Kind::Word)?;
                self.at += 1;
                let fragment = text[fragment.from..fragment.to].to_vec();
                class(&fragment)?;
                Some(Elem::Var(name, Some(fragment)))
            }
            Kind::Open if text[tok.from] == b'(' => {
                let close = self.close(self.at)?;
                self.at += 1;
                let body = self.elements(close, matcher)?;
                self.at = close + 1;
                let op = |parser: &Self| {
                    parser
                        .peek()
                        .filter(|tok| tok.kind == Kind::Punct)
                        .map(|tok| text[tok.from])
                        .filter(|byte| matches!(byte, b'*' | b'+' | b'?'))
                };
                let separator = if op(self).is_some() {
                    None
                } else {
                    let tok = self.peek()?;
                    if tok.kind != Kind::Punct || text[tok.from] == b'$' {
                        return None;
                    }
                    let (separator, n) = self.punct();
                    self.at += n;
                    Some(separator)
                };
                let op = op(self)?;
                self.at += 1;
                Some(Elem::Rep {
                    body,
                    separator,
                    op,
                })
            }
            // `${…}`, `$$` and anything else unclassified.
            _ => None,
        }
    }
}

/// The arms of one definition: each matcher and transcriber.
struct Arms(Vec<Arm>);

struct Arm {
    matcher: Vec<Node>,
    transcriber: Vec<Node>,
}

impl Arms {
    /// Every arm of the body between `from` and `end`, or `None` when it is not read whole
    /// (T7).
    fn parse(document: &Document<'_>, from: usize, end: usize) -> Option<Self> {
        let mut parser = Parser {
            document,
            at: from,
            end,
            ids: 0,
            nesting: 0,
        };
        let mut arms = Vec::new();
        while parser.peek().is_some() {
            let group = |parser: &mut Parser<'_, '_>, matcher: bool| -> Option<Vec<Node>> {
                parser.peek().filter(|tok| tok.kind == Kind::Open)?;
                let close = parser.close(parser.at)?;
                parser.at += 1;
                let body = parser.elements(close, matcher)?;
                parser.at = close + 1;
                Some(body)
            };
            let matcher = group(&mut parser, true)?;
            if parser.peek()?.kind != Kind::Punct || parser.punct() != (b"=>".to_vec(), 2) {
                return None;
            }
            parser.at += 2;
            let transcriber = group(&mut parser, false)?;
            arms.push(Arm {
                matcher,
                transcriber,
            });
            if let Some(tok) = parser.peek() {
                if !(tok.kind == Kind::Punct && document.text[tok.from] == b';') {
                    return None;
                }
                parser.at += 1;
            }
        }
        (!arms.is_empty()).then_some(Arms(arms))
    }
}

/// What a matcher binds a metavariable as: its kind, the repetitions around it, and for one
/// bound alone as a repetition's whole body, that repetition's separator.
struct Binding {
    class: Class,
    depth: usize,
    alone: Option<Option<Vec<u8>>>,
}

fn add(set: &mut Vec<Next>, next: Next) {
    if !set.contains(&next) {
        set.push(next);
    }
}

/// The class of a metavariable, by its name and its fragment kind in a matcher.
type Classify<'c> = dyn Fn(&[u8], &Option<Vec<u8>>) -> Class + 'c;

/// What is next to each element of `nodes`, after flattening repetitions, in reading order
/// or (`reverse`) backwards: each element's neighbour set is passed to `record` by its id. The
/// set after the last element is returned.
fn walk(
    nodes: &[Node],
    entry: Vec<Next>,
    reverse: bool,
    record: &mut dyn FnMut(usize, &[Next]),
    var: &Classify<'_>,
    budget: &Budget,
) -> Vec<Next> {
    let mut adjacent = entry;
    let ordered: Vec<&Node> = if reverse {
        nodes.iter().rev().collect()
    } else {
        nodes.iter().collect()
    };
    for node in ordered {
        // Past the bound the result is incomplete, and the definition is not inert.
        if !budget.charge(1 + adjacent.len()) {
            return adjacent;
        }
        record(node.id, &adjacent);
        adjacent = match &node.elem {
            Elem::Group(body) => {
                walk(body, vec![Next::Edge], reverse, record, var, budget);
                vec![Next::Delimiter]
            }
            Elem::Rep {
                body,
                separator,
                op,
            } => {
                let mut inner = adjacent.clone();
                if *op != b'?' {
                    match separator {
                        Some(separator) => add(&mut inner, Next::Punct(separator.clone())),
                        None if body.len() == 1 && matches!(body[0].elem, Elem::Var(..)) => {
                            add(&mut inner, Next::Run);
                        }
                        None => loop {
                            let before = inner.len();
                            for next in walk(
                                body,
                                inner.clone(),
                                reverse,
                                &mut |_: usize, _: &[Next]| {},
                                var,
                                budget,
                            ) {
                                add(&mut inner, next);
                            }
                            if inner.len() == before || budget.exhausted() {
                                break;
                            }
                        },
                    }
                }
                let mut after = walk(body, inner, reverse, record, var, budget);
                if *op != b'+' {
                    for next in adjacent {
                        add(&mut after, next);
                    }
                }
                after
            }
            Elem::Word(word) => vec![Next::Word(word.clone())],
            Elem::Punct(punct) => vec![Next::Punct(punct.clone())],
            Elem::Literal => vec![Next::Literal],
            Elem::Lifetime => vec![Next::Lifetime],
            Elem::Var(name, fragment) => vec![Next::Var(var(name, fragment))],
            Elem::Crate => vec![Next::Crate],
        };
    }
    adjacent
}

/// Every node of `nodes`, depth first, with the transcriber repetitions around it.
fn each<'n>(
    nodes: &'n [Node],
    depth: usize,
    budget: &Budget,
    visit: &mut dyn FnMut(&'n Node, usize),
) {
    for node in nodes {
        if !budget.charge(1) {
            return;
        }
        visit(node, depth);
        match &node.elem {
            Elem::Group(body) => each(body, depth, budget, visit),
            Elem::Rep { body, .. } => each(body, depth + 1, budget, visit),
            _ => {}
        }
    }
}

impl Arm {
    /// T1 to T9 for this arm; `local` judges an unqualified invocation of a local macro (A4).
    fn check(
        &self,
        document: &Document<'_>,
        identity: &Identity,
        local: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Option<()> {
        let budget = &document.budget;
        // The matcher's metavariables.
        let mut bindings: BTreeMap<Vec<u8>, Binding> = BTreeMap::new();
        fn bind(
            nodes: &[Node],
            depth: usize,
            alone: Option<&Option<Vec<u8>>>,
            bindings: &mut BTreeMap<Vec<u8>, Binding>,
        ) -> Option<()> {
            for node in nodes {
                match &node.elem {
                    Elem::Var(name, Some(fragment)) => {
                        let (class, _) = class(fragment)?;
                        let alone = (nodes.len() == 1).then(|| alone.cloned()).flatten();
                        bindings.insert(
                            name.clone(),
                            Binding {
                                class,
                                depth,
                                alone,
                            },
                        );
                    }
                    Elem::Group(body) => bind(body, depth, None, bindings)?,
                    Elem::Rep {
                        body, separator, ..
                    } => bind(body, depth + 1, Some(separator), bindings)?,
                    Elem::Var(_, None) | Elem::Crate => return None,
                    _ => {}
                }
            }
            Some(())
        }
        bind(&self.matcher, 0, None, &mut bindings)?;
        let matcher_class = |_: &[u8], fragment: &Option<Vec<u8>>| {
            fragment
                .as_deref()
                .and_then(class)
                .map_or(Class::Atom, |(class, _)| class)
        };
        // T8: every capture that can hold an invocation starts where no path could.
        let mut before: BTreeMap<usize, Vec<Next>> = BTreeMap::new();
        walk(
            &self.matcher,
            vec![Next::Edge],
            false,
            &mut |id: usize, adjacent: &[Next]| {
                before.insert(id, adjacent.to_vec());
            },
            &matcher_class,
            budget,
        );
        if budget.exhausted() {
            return None;
        }
        let capturing = |node: &Node| matches!(&node.elem, Elem::Var(_, Some(fragment)) if class(fragment).is_some_and(|(_, invocation)| invocation));
        let mut matcher_ok = true;
        each(&self.matcher, 0, budget, &mut |node, _| {
            if capturing(node) {
                matcher_ok &= before[&node.id].iter().all(|next| match next {
                    Next::Edge | Next::Run => true,
                    Next::Punct(punct) => {
                        matches!(punct.as_slice(), b"," | b";" | b"=" | b"=>")
                    }
                    _ => false,
                });
            }
            if let Elem::Rep {
                body, separator, ..
            } = &node.elem
            {
                let mut holds = false;
                each(body, 0, budget, &mut |inner, _| holds |= capturing(inner));
                matcher_ok &= !holds
                    || separator
                        .as_deref()
                        .is_none_or(|separator| matches!(separator, b"," | b";"));
            }
        });
        if !matcher_ok {
            return None;
        }
        // The transcriber's metavariables must all be bound (T5).
        let mut declared = true;
        each(&self.transcriber, 0, budget, &mut |node, _| {
            if let Elem::Var(name, _) = &node.elem {
                declared &= bindings.contains_key(name);
            }
        });
        if !declared {
            return None;
        }
        let transcriber_class =
            |name: &[u8], _: &Option<Vec<u8>>| bindings.get(name).map_or(Class::Atom, |b| b.class);
        let mut before: BTreeMap<usize, Vec<Next>> = BTreeMap::new();
        let mut after: BTreeMap<usize, Vec<Next>> = BTreeMap::new();
        walk(
            &self.transcriber,
            vec![Next::Edge],
            false,
            &mut |id: usize, adjacent: &[Next]| {
                before.insert(id, adjacent.to_vec());
            },
            &transcriber_class,
            budget,
        );
        walk(
            &self.transcriber,
            vec![Next::Edge],
            true,
            &mut |id: usize, adjacent: &[Next]| {
                after.insert(id, adjacent.to_vec());
            },
            &transcriber_class,
            budget,
        );
        if budget.exhausted() {
            return None;
        }
        let isolated = |id: usize| {
            [&before[&id], &after[&id]].into_iter().all(|set| {
                set.iter().all(|next| match next {
                    Next::Edge => true,
                    Next::Punct(punct) => matches!(punct.as_slice(), b"," | b";"),
                    _ => false,
                })
            })
        };
        // T3: wild runs are verbatim and isolated; T9: no binding word.
        let mut ok = true;
        let mut runs: BTreeSet<usize> = BTreeSet::new();
        each(
            &self.transcriber,
            0,
            budget,
            &mut |node, depth| match &node.elem {
                Elem::Word(word) => ok &= !BINDING.contains(&word.as_slice()),
                Elem::Rep {
                    body, separator, ..
                } if depth == 0 => {
                    if let [
                        Node {
                            id,
                            elem: Elem::Var(name, None),
                        },
                    ] = body.as_slice()
                        && let Some(binding) = bindings.get(name)
                        && binding.class == Class::Wild
                    {
                        ok &= binding.depth == 1
                            && binding.alone.as_ref() == Some(separator)
                            && isolated(node.id);
                        runs.insert(*id);
                    }
                }
                Elem::Var(name, None)
                    if bindings[name].class == Class::Wild && !runs.contains(&node.id) =>
                {
                    ok &= depth == 0 && bindings[name].depth == 0 && isolated(node.id);
                }
                _ => {}
            },
        );
        if !ok {
            return None;
        }
        attributes(&self.transcriber, budget)?;
        bangs(&self.transcriber, &before, document, identity, local)
    }
}

/// T6: no metavariable, and no word `path`, inside an attribute of `nodes`; a `#` starts only
/// an attribute.
fn attributes(nodes: &[Node], budget: &Budget) -> Option<()> {
    for (index, node) in nodes.iter().enumerate() {
        match &node.elem {
            Elem::Punct(punct) if punct.as_slice() == b"#" => {
                let mut next = index + 1;
                if matches!(nodes.get(next).map(|node| &node.elem), Some(Elem::Punct(p)) if p.as_slice() == b"!")
                {
                    next += 1;
                }
                let Some(Node {
                    elem: Elem::Group(body),
                    ..
                }) = nodes.get(next)
                else {
                    return None;
                };
                let mut plain = true;
                each(body, 0, budget, &mut |inner, _| {
                    plain &= match &inner.elem {
                        Elem::Var(..) | Elem::Crate | Elem::Rep { .. } => false,
                        Elem::Word(word) => stripped(word) != b"path",
                        _ => true,
                    };
                });
                if !plain {
                    return None;
                }
            }
            Elem::Group(body) | Elem::Rep { body, .. } => attributes(body, budget)?,
            _ => {}
        }
    }
    Some(())
}

/// T1 and T2 for every `!` in `nodes`.
fn bangs(
    nodes: &[Node],
    before: &BTreeMap<usize, Vec<Next>>,
    document: &Document<'_>,
    identity: &Identity,
    local: &mut dyn FnMut(&[u8]) -> bool,
) -> Option<()> {
    for (index, node) in nodes.iter().enumerate() {
        match &node.elem {
            Elem::Punct(punct) if punct.as_slice() == b"!" => {
                let previous = index.checked_sub(1).map(|at| &nodes[at].elem);
                match previous {
                    Some(Elem::Word(word)) if !keyword(word) => {
                        // An invocation: its path is read backwards in this group.
                        if !matches!(
                            nodes.get(index + 1).map(|node| &node.elem),
                            Some(Elem::Group(_))
                        ) {
                            return None;
                        }
                        let mut path = vec![stripped(word)];
                        let mut leading = false;
                        let mut at = index - 1;
                        loop {
                            match at.checked_sub(1).map(|before| &nodes[before].elem) {
                                Some(Elem::Punct(punct)) if punct.as_slice() == b"::" => {
                                    match at.checked_sub(2).map(|before| &nodes[before].elem) {
                                        Some(Elem::Word(word)) => {
                                            path.push(stripped(word));
                                            at -= 2;
                                        }
                                        None | Some(Elem::Punct(_)) => {
                                            leading = true;
                                            break;
                                        }
                                        Some(_) => return None,
                                    }
                                }
                                Some(Elem::Punct(punct)) if punct.starts_with(b":") => return None,
                                _ => break,
                            }
                        }
                        // T1: whatever can come before the path's first token, after
                        // flattening repetitions, must not extend it with another segment
                        // (`$($q ::)? std::stringify!` could be `fwd::std::stringify!`).
                        let first = if leading { at - 1 } else { at };
                        let joins = before[&nodes[first].id].iter().any(|next| match next {
                            Next::Punct(punct) => punct.as_slice() == b"::",
                            Next::Var(_) | Next::Crate | Next::Run => true,
                            Next::Edge | Next::Delimiter | Next::Literal | Next::Lifetime => false,
                            Next::Word(_) => leading,
                        });
                        if joins {
                            return None;
                        }
                        path.reverse();
                        let (&name, qualifiers) = path.split_last()?;
                        if NEVER_PROVED.contains(&name) {
                            return None;
                        }
                        let proved = document.proved(identity, qualifiers, name)
                            || (qualifiers.is_empty() && !leading && !listed(name) && local(name));
                        if !proved {
                            return None;
                        }
                    }
                    _ => {
                        // The prefix operator: after a keyword, punctuation other than `::`,
                        // or a group's start.
                        let operator = before[&node.id].iter().all(|next| match next {
                            Next::Edge => true,
                            Next::Punct(punct) => punct.as_slice() != b"::",
                            Next::Word(word) => keyword(word),
                            _ => false,
                        });
                        if !operator {
                            return None;
                        }
                    }
                }
            }
            Elem::Group(body) | Elem::Rep { body, .. } => {
                bangs(body, before, document, identity, local)?;
            }
            _ => {}
        }
    }
    Some(())
}
