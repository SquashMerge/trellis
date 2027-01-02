//! Whether each Rust module's file is indexed (#2154).
//!
//! rustc loads the file of a `mod name;` from one of a few paths. A caller list searches
//! indexed files only, so it may say nothing is missing only if the file rustc loads is among
//! them. For each `mod name;` this looks at every path it can mean. It is *clear* if each is
//! either an indexed Rust file or absent, and at least one is indexed. In doubt it's unclear.
//!
//! A capture looks before its files are measured, and again just before its publication writes
//! their rows. A folder on the way whose identity or change time differs between two looks may
//! have hidden a file from both.
//!
//! A look opens each folder once, from its parent and never through a link, and reads its
//! names once. So its cost follows the folders, not the modules.
use crate::{
    capture::{Stamp, stamp},
    model::{CancelFlag, SourceFile},
    source_dir::{Kind, OpenFolder},
    store::unmeasured::{Lexeme, Lexer, occurrences},
};
use anyhow::{Context, Result};
use icu_normalizer::DecomposingNormalizerBorrowed;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::CString,
    ops::Range,
    path::Path,
    sync::{Arc, Mutex, OnceLock, atomic::Ordering},
};
use tree_sitter::Node;

/// How many `mod name;` of one capture are looked up. A file with more, or past these, is
/// unclear at the first that isn't.
const DECLARATIONS: usize = 200_000;
/// The longest path looked up, in bytes.
const PATH_BYTES: usize = 4096;
/// How many folders below the root a path may lead. A look holds one handle for each.
const DEPTH: usize = 64;
/// How many places the candidates may have together, how many folders one look opens, and how
/// many names it reads. What is past these isn't looked up.
const LIMITS: Limits = Limits {
    places: 500_000,
    folders: 200_000,
    names: 2_000_000,
};
/// How often a look that differs from the one before is repeated.
const REPEATS: usize = 3;
/// How many files' declarations are remembered by content.
const REMEMBERED: usize = 200_000;

/// One `mod name;`: where it is, and the paths it can mean, relative to the folder `D` of its
/// file `D/s.rs`, or none if that isn't known.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Module {
    at: usize,
    /// The names of the inline modules around it, as a path.
    inline: Arc<str>,
    file: Option<File>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum File {
    /// The module's own name.
    Named(String),
    /// The value of its one plain `#[path = "…"]`.
    At(String),
}

/// A module's or file's `path` attributes.
enum PathAttribute {
    Absent,
    Plain(String),
    Other,
}

/// What `attribute`, with its `#` and brackets, says of a path.
fn path_attribute(attribute: &[u8]) -> PathAttribute {
    let mut lexer = Lexer::new(attribute);
    let tokens: Vec<_> = lexer
        .by_ref()
        .filter(|(.., lexeme)| *lexeme != Lexeme::Comment)
        .collect();
    let spelled = |index: usize| tokens.get(index).map(|&(at, end, _)| &attribute[at..end]);
    if let (Some(b"#"), Some(b"["), Some(b"path"), Some(b"="), Some(b"]"), None) = (
        spelled(0),
        spelled(1),
        spelled(2),
        spelled(3),
        spelled(5),
        spelled(6),
    ) && let Some(&(at, _, Lexeme::Str(from, to, false))) = tokens.get(4)
        && attribute[at] == b'"'
        && let Ok(path) = std::str::from_utf8(&attribute[from..to])
        && !path.starts_with('/')
        // Rust reads CRLF in a literal as LF, and decodes what follows a backslash.
        && !path.contains(['\\', '\0', '\r'])
    {
        return PathAttribute::Plain(path.to_owned());
    }
    let named = tokens.iter().any(|&(at, end, lexeme)| {
        lexeme == Lexeme::Word && matches!(&attribute[at..end], b"path" | b"r#path")
    });
    if named || lexer.uncertain() {
        PathAttribute::Other
    } else {
        PathAttribute::Absent
    }
}

/// Each word `mod` in `text` that may start a `mod name;`. Only a plain `mod name {` is left
/// out; what is in a comment, a string or a macro isn't told apart.
fn mods(text: &[u8]) -> impl Iterator<Item = usize> {
    let word = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric();
    occurrences(text, b"mod").filter(move |&at| {
        let rest = &text[at + 3..];
        if at > 0 && word(text[at - 1]) || rest.first().is_some_and(|&byte| word(byte)) {
            return false;
        }
        let name = rest.trim_ascii_start();
        let end = name.iter().position(|&byte| !word(byte));
        let after = end.map_or(&[][..], |end| name[end..].trim_ascii_start());
        end == Some(0) || after.first() != Some(&b'{')
    })
}

/// Where `text`, which the parser didn't read whole, may have a `mod name;`: each that the
/// tokenizer finds outside the `macros`, and the first `mod` after the place where it stops
/// unsure, in a macro or not.
fn spelled(text: &[u8], macros: &[Range<usize>]) -> Vec<usize> {
    let mut lexer = Lexer::new(text);
    let mut places = Vec::new();
    // The last `mod`, and whether a name follows it.
    let mut open: Option<(usize, bool)> = None;
    let mut read = 0;
    for (at, end, lexeme) in lexer.by_ref() {
        read = end;
        open = match (&text[at..end], lexeme) {
            (_, Lexeme::Comment) => open,
            (b"mod", Lexeme::Word) => Some((at, false)),
            (_, Lexeme::Word) => open.map(|(place, _)| (place, true)),
            // `r#name`, where the name isn't ASCII.
            (b"#", _) => open,
            (b";", _) => {
                places.extend(open.filter(|(_, named)| *named).map(|(place, _)| place));
                None
            }
            _ => None,
        };
    }
    places.retain(|&at| {
        let before = macros.partition_point(|range| range.start <= at);
        before == 0 || macros[before - 1].end <= at
    });
    if lexer.uncertain() {
        places.extend(mods(text).find(|&at| at >= read));
    }
    places
}

/// Every `mod name;` of a Rust file outside macros, in order.
fn declared(text: &str, cancel: &CancelFlag) -> Result<Vec<Module>> {
    let unclear = |at: usize| Module {
        at,
        inline: "".into(),
        file: None,
    };
    let places: Vec<_> = mods(text.as_bytes()).collect();
    if places.is_empty() {
        return Ok(Vec::new());
    }
    // A file that isn't read whole doesn't say what a `mod` in it is, except in a macro that
    // is.
    let tree = match crate::measured_parse::parse(text, Some(cancel))? {
        crate::measured_parse::Parse::Tree(tree) if !tree.root_node().has_error() => tree,
        crate::measured_parse::Parse::Cancelled => anyhow::bail!("indexing cancelled"),
        unread => {
            let macros = match &unread {
                crate::measured_parse::Parse::Tree(tree) => whole_macros(tree.root_node()),
                _ => Vec::new(),
            };
            let found = spelled(text.as_bytes(), &macros);
            return Ok(found.into_iter().map(unclear).collect());
        }
    };
    let mut found: BTreeMap<usize, Module> = BTreeMap::new();
    // Each node with the inline modules around it, if it is directly in the file or in an
    // inline module without a path attribute, and their path isn't too long.
    let mut nodes: Vec<(Node<'_>, Option<Arc<str>>)> = vec![(tree.root_node(), Some("".into()))];
    while let Some((node, inline)) = nodes.pop() {
        check(cancel)?;
        let bytes = |node: Node<'_>| &text.as_bytes()[node.byte_range()];
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        let own_path = inline.is_some()
            && children.iter().any(|child| {
                child.kind() == "inner_attribute_item"
                    && !matches!(path_attribute(&outer(bytes(*child))), PathAttribute::Absent)
            });
        let inline = inline.filter(|_| !own_path);
        let mut attributes = Vec::new();
        for child in children {
            match child.kind() {
                "attribute_item" => attributes.push(child),
                "line_comment" | "block_comment" => {}
                // Only tokens.
                "token_tree" | "macro_definition" => attributes.clear(),
                kind => {
                    let attributes = std::mem::take(&mut attributes);
                    let range = child.byte_range();
                    let next = places.partition_point(|&place| place < range.start);
                    if places.get(next).is_none_or(|&place| place >= range.end) {
                        continue;
                    }
                    if kind != "mod_item" {
                        nodes.push((child, None));
                        continue;
                    }
                    let mut paths = attributes
                        .into_iter()
                        .map(|attribute| path_attribute(bytes(attribute)))
                        .filter(|path| !matches!(path, PathAttribute::Absent));
                    let (path, more) = (paths.next(), paths.next());
                    let name = child
                        .child_by_field_name("name")
                        .and_then(|name| std::str::from_utf8(bytes(name)).ok())
                        .and_then(|name| crate::native_records::lookup("rust", name).ok());
                    if let Some(body) = child.child_by_field_name("body") {
                        let inside = inline
                            .as_deref()
                            .filter(|_| path.is_none())
                            .zip(name)
                            .filter(|(inline, name)| inline.len() + name.len() < PATH_BYTES)
                            .map(|(inline, name)| format!("{inline}/{name}").into());
                        nodes.push((body, inside));
                        continue;
                    }
                    let mut cursor = child.walk();
                    let at = child
                        .children(&mut cursor)
                        .find(|token| token.kind() == "mod")
                        .map_or(range.start, |token| token.start_byte());
                    let file = match (path, more) {
                        (None, None) => name.map(File::Named),
                        (Some(PathAttribute::Plain(path)), None) => Some(File::At(path)),
                        _ => None,
                    };
                    let module = match (inline.clone(), file) {
                        (Some(inline), Some(file)) => Module {
                            at,
                            inline,
                            file: Some(file),
                        },
                        _ => unclear(at),
                    };
                    found.insert(at, module);
                }
            }
        }
    }
    Ok(found.into_values().collect())
}

/// Where a tree with errors has macros without any.
fn whole_macros(root: Node<'_>) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        if matches!(node.kind(), "token_tree" | "macro_definition") && !node.has_error() {
            found.push(node.byte_range());
            continue;
        }
        let mut cursor = node.walk();
        nodes.extend(node.children(&mut cursor));
    }
    found.sort_unstable_by_key(|range| range.start);
    found
}

/// An inner attribute's text as the outer one it would be.
fn outer(attribute: &[u8]) -> Vec<u8> {
    let mut bytes = attribute.to_vec();
    if let Some(at) = bytes.iter().position(|&byte| byte == b'!') {
        bytes[at] = b' ';
    }
    bytes
}

/// [`declared`], remembered by content: a publication after an edit reads the edited files only.
fn remembered(file: &SourceFile, cancel: &CancelFlag) -> Result<Arc<Vec<Module>>> {
    static KNOWN: OnceLock<Mutex<HashMap<String, Arc<Vec<Module>>>>> = OnceLock::new();
    let known = || {
        KNOWN
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    if let Some(modules) = known().get(&file.hash) {
        return Ok(modules.clone());
    }
    let modules = Arc::new(declared(&file.text, cancel)?);
    let mut known = known();
    if known.len() >= REMEMBERED {
        known.clear();
    }
    known.insert(file.hash.clone(), modules.clone());
    Ok(modules)
}

fn check(cancel: &CancelFlag) -> Result<()> {
    anyhow::ensure!(!cancel.load(Ordering::Acquire), "indexing cancelled");
    Ok(())
}

/// A name in the form that two names share if they differ only in case or in Unicode form. Lower
/// case comes first too: only so do `ß` and its capital `ẞ` both become `ss`.
fn folded(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let form = DecomposingNormalizerBorrowed::new_nfkd();
    let cased: String = form
        .normalize(name)
        .chars()
        .flat_map(char::to_lowercase)
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect();
    form.normalize(&cased).into_owned()
}

/// A path that some candidate has or leads through.
struct Place {
    name: String,
    /// The places looked for in this one, by their folded and then their exact names, so that
    /// each look goes through them in the same order.
    inside: BTreeMap<String, BTreeMap<String, usize>>,
    parent: usize,
    /// Whether a candidate leads through it.
    entered: bool,
    /// Whether an indexed Rust file has exactly this path.
    indexed: bool,
}

/// What one look found at a place.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Found {
    Absent,
    File,
    /// A real folder that was read.
    Folder(Box<Stamp>),
    /// A real folder that wasn't read, or couldn't be.
    Unread,
    /// Anything else, also what a look didn't come to.
    Other,
}

/// How a candidate's path goes: each folder that a `..` leaves again, then its file. What is
/// above each is on the way too.
type Way = Vec<usize>;

/// How many names and `..` the path has, or none if it leaves the checkout, doesn't end in a
/// name, or is too long or too deep.
fn parts(path: &str) -> Option<usize> {
    // After `/` or `/.` at its end, the path would need a folder there.
    let (folders, last) = path.rsplit_once('/').unwrap_or(("", path));
    if path.len() > PATH_BYTES || matches!(last, "" | "." | "..") {
        return None;
    }
    let (mut parts, mut depth) = (1, 0);
    for name in folders.split('/') {
        depth = match name {
            "" | "." => continue,
            ".." if depth == 0 => return None,
            ".." => depth - 1,
            _ if depth == DEPTH => return None,
            _ => depth + 1,
        };
        parts += 1;
    }
    Some(parts)
}

/// Every place a capture's modules can mean. The first is the root.
struct Places {
    all: Vec<Place>,
    /// How many more there may be. A folder that a `..` leaves counts each time.
    left: usize,
}

impl Places {
    fn new(left: usize) -> Self {
        let root = Place {
            name: String::new(),
            inside: BTreeMap::new(),
            parent: 0,
            entered: true,
            indexed: false,
        };
        let all = vec![root];
        Self { all, left }
    }

    /// The ways to `paths`. None, and nothing is added, if one of them leaves the checkout,
    /// doesn't end in a name, or is past a limit.
    fn ways(&mut self, paths: &[String], indexed: &BTreeSet<String>) -> Option<Vec<Way>> {
        let parts = paths
            .iter()
            .map(|path| parts(path))
            .sum::<Option<usize>>()?;
        if parts > self.left {
            return None;
        }
        Some(paths.iter().map(|path| self.way(path, indexed)).collect())
    }

    /// The way to `path`, which has passed [`parts`].
    fn way(&mut self, path: &str, indexed: &BTreeSet<String>) -> Way {
        let (folders, last) = path.rsplit_once('/').unwrap_or(("", path));
        let mut way = Vec::new();
        let mut at = 0;
        for name in folders.split('/') {
            match name {
                "" | "." => {}
                ".." => {
                    self.left -= 1;
                    way.push(at);
                    at = self.all[at].parent;
                }
                _ => {
                    at = self.inside(at, name);
                    self.all[at].entered = true;
                }
            }
        }
        let file = self.inside(at, last);
        self.all[file].indexed = indexed.contains(&self.path(file));
        way.push(file);
        way
    }

    /// The place `name` in `parent`.
    fn inside(&mut self, parent: usize, name: &str) -> usize {
        let key = folded(name);
        let known = self.all[parent].inside.get(&key);
        if let Some(&known) = known.and_then(|group| group.get(name)) {
            return known;
        }
        self.left -= 1;
        let at = self.all.len();
        self.all.push(Place {
            name: name.to_owned(),
            inside: BTreeMap::new(),
            parent,
            entered: false,
            indexed: false,
        });
        let group = self.all[parent].inside.entry(key).or_default();
        group.insert(name.to_owned(), at);
        at
    }

    /// The places from the root to `at`.
    fn down_to(&self, mut at: usize) -> Vec<usize> {
        let mut places = vec![at];
        while at != 0 {
            at = self.all[at].parent;
            places.push(at);
        }
        places.reverse();
        places
    }

    fn path(&self, at: usize) -> String {
        let places = self.down_to(at);
        let names: Vec<_> = places[1..].iter().map(|&at| &*self.all[at].name).collect();
        names.join("/")
    }
}

#[derive(Clone, Copy)]
struct Limits {
    places: usize,
    folders: usize,
    names: usize,
}

/// One look at the checkout.
struct Look<'a> {
    places: &'a Places,
    found: Vec<Found>,
    left: Limits,
    cancel: &'a CancelFlag,
}

impl<'a> Look<'a> {
    fn take(
        root: &Path,
        places: &'a Places,
        limits: Limits,
        cancel: &'a CancelFlag,
    ) -> Result<Vec<Found>> {
        let mut look = Look {
            places,
            found: vec![Found::Other; places.all.len()],
            left: limits,
            cancel,
        };
        look.folder(0, &|| OpenFolder::open(root))?;
        Ok(look.found)
    }

    /// Opens and reads the folder `at`, then those in it that a candidate leads through.
    fn folder(&mut self, at: usize, open: &dyn Fn() -> std::io::Result<OpenFolder>) -> Result<()> {
        check(self.cancel)?;
        self.found[at] = Found::Unread;
        if self.left.folders == 0 {
            return Ok(());
        }
        self.left.folders -= 1;
        #[cfg(test)]
        looked(&self.places.path(at));
        let Ok(mut folder) = open() else {
            return Ok(());
        };
        let read = self.read(at, &mut folder);
        check(self.cancel)?;
        let Some(read) = read else {
            return Ok(());
        };
        self.found[at] = Found::Folder(Box::new(read));
        for &inside in self.places.all[at]
            .inside
            .values()
            .flat_map(BTreeMap::values)
        {
            let place = &self.places.all[inside];
            if place.entered && self.found[inside] == Found::Unread {
                self.folder(inside, &|| folder.child(&place.name))?;
            }
        }
        Ok(())
    }

    /// Reads the names in the folder `at`: its stamp, or none if it can't be read, changes
    /// meanwhile, has more names than are left, or the look is cancelled.
    fn read(&mut self, at: usize, folder: &mut OpenFolder) -> Option<Stamp> {
        let before = stamp(&folder.metadata().ok()?);
        let inside = &self.places.all[at].inside;
        let mut found: HashMap<usize, Found> = HashMap::new();
        // The groups that the folder has a name of.
        let mut groups: HashSet<&str> = HashSet::new();
        if !inside.is_empty() {
            while let Some((entry, kind)) = folder.next_entry().ok()? {
                self.left.names = self.left.names.checked_sub(1)?;
                #[cfg(test)]
                if listed(&entry) {
                    continue;
                }
                check(self.cancel).ok()?;
                let Ok(name) = entry.to_str() else {
                    continue;
                };
                let Some((key, group)) = inside.get_key_value(&folded(name)) else {
                    continue;
                };
                groups.insert(key);
                if let Some(&place) = group.get(name) {
                    let kind = match kind.map_or_else(|| folder.kind(&entry), Ok).ok()? {
                        Kind::File => Found::File,
                        Kind::Folder => Found::Unread,
                        _ => Found::Other,
                    };
                    found.insert(place, kind);
                }
            }
            for (key, group) in inside {
                // The system may take one name of a group for another.
                let listed = groups.contains(key.as_str());
                for (name, &place) in group {
                    if listed {
                        found.entry(place).or_insert(Found::Other);
                        continue;
                    }
                    check(self.cancel).ok()?;
                    // It may also know the name by rules of its own, or not let it be looked up.
                    let missing = CString::new(name.as_str()).is_ok_and(|name| {
                        let kind = folder.kind(&name);
                        kind.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    });
                    let kind = if missing { Found::Absent } else { Found::Other };
                    found.insert(place, kind);
                }
            }
        }
        if stamp(&folder.metadata().ok()?) != before {
            return None;
        }
        for (place, found) in found {
            self.found[place] = found;
        }
        Some(before)
    }
}

/// A `mod name;` and the ways to its candidates, or none if they aren't known.
struct Candidates {
    at: usize,
    ways: Option<Vec<Way>>,
}

impl Candidates {
    /// Those of `module` in the file at `path`.
    fn new(
        path: &str,
        module: &Module,
        places: &mut Places,
        indexed: &BTreeSet<String>,
    ) -> Candidates {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let paths = name.strip_suffix(".rs").zip(module.file.as_ref());
        let paths = paths.map(|(stem, file)| {
            let inline = &module.inline;
            let own = format!("{folder}/{inline}");
            let below = format!("{folder}/{stem}/{inline}");
            match file {
                File::Named(name) => vec![
                    format!("{own}/{name}.rs"),
                    format!("{own}/{name}/mod.rs"),
                    format!("{below}/{name}.rs"),
                    format!("{below}/{name}/mod.rs"),
                ],
                File::At(path) if inline.is_empty() => vec![format!("{folder}/{path}")],
                File::At(path) => vec![format!("{own}/{path}"), format!("{below}/{path}")],
            }
        });
        Candidates {
            at: module.at,
            ways: paths.and_then(|paths| places.ways(&paths, indexed)),
        }
    }

    /// Whether both looks found every candidate indexed or absent, and one indexed, and the
    /// same folders on the way.
    fn clear(&self, places: &Places, before: &[Found], now: &[Found]) -> bool {
        let mut indexed = false;
        for way in self.ways.as_deref().unwrap_or_default() {
            let stops = way.iter().enumerate().flat_map(|(index, &stop)| {
                let last = index + 1 == way.len();
                let places = places.down_to(stop).into_iter();
                places.map(move |at| (at, last && at == stop))
            });
            for (at, file) in stops {
                if before[at] != now[at] {
                    return false;
                }
                match now[at] {
                    Found::Absent => break,
                    Found::Folder(_) if !file => {}
                    Found::File if file && places.all[at].indexed => indexed = true,
                    _ => return false,
                }
            }
        }
        indexed
    }
}

/// A capture's looks at its modules' files.
#[derive(Default)]
pub(crate) struct ModuleFiles(Mutex<Option<State>>);

struct State {
    places: Places,
    /// Each file's modules, for the files that have any.
    modules: Vec<(String, Vec<Candidates>)>,
    limits: Limits,
    /// The last look.
    found: Vec<Found>,
    /// Where each file's first unclear `mod name;` is, once two looks are compared.
    unclear: Option<BTreeMap<String, usize>>,
}

impl ModuleFiles {
    fn state(&self) -> std::sync::MutexGuard<'_, Option<State>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first look, if there was none.
    pub(crate) fn look(
        &self,
        root: &Path,
        files: &[SourceFile],
        cancel: &CancelFlag,
    ) -> Result<()> {
        self.look_within(root, files, LIMITS, cancel)
    }

    fn look_within(
        &self,
        root: &Path,
        files: &[SourceFile],
        limits: Limits,
        cancel: &CancelFlag,
    ) -> Result<()> {
        let mut state = self.state();
        if state.is_some() {
            return Ok(());
        }
        let rust: Vec<_> = files
            .iter()
            .filter(|file| file.language == "rust")
            .collect();
        let indexed: BTreeSet<_> = rust.iter().map(|file| file.path.clone()).collect();
        let declared = crate::parallel::map_ordered(
            &rust,
            crate::parallel::default_workers(),
            cancel,
            |_, file| remembered(file, cancel),
        );
        check(cancel)?;
        let mut count = 0;
        let mut places = Places::new(limits.places);
        let mut modules = Vec::new();
        for (file, declared) in rust.iter().zip(declared) {
            let declared = declared.ok_or_else(|| anyhow::anyhow!("indexing cancelled"))??;
            count += declared.len();
            let candidates: Vec<_> = if count > DECLARATIONS {
                let first = declared.iter().take(1);
                first
                    .map(|module| Candidates {
                        at: module.at,
                        ways: None,
                    })
                    .collect()
            } else {
                let all = declared.iter().map(|module| {
                    check(cancel)?;
                    let places = &mut places;
                    Ok(Candidates::new(&file.path, module, places, &indexed))
                });
                all.collect::<Result<_>>()?
            };
            if !candidates.is_empty() {
                modules.push((file.path.clone(), candidates));
            }
        }
        let found = if modules.is_empty() {
            Vec::new()
        } else {
            Look::take(root, &places, limits, cancel)?
        };
        *state = Some(State {
            places,
            modules,
            limits,
            found,
            unclear: None,
        });
        Ok(())
    }

    /// Looks again and compares with the first look, a few times if they differ.
    pub(crate) fn settle(&self, root: &Path, cancel: &CancelFlag) -> Result<()> {
        let mut state = self.state();
        let state = state
            .as_mut()
            .context("module files were not looked up before publication")?;
        if state.modules.is_empty() {
            state.unclear = Some(BTreeMap::new());
            return Ok(());
        }
        let now = Look::take(root, &state.places, state.limits, cancel)?;
        let mut before = std::mem::replace(&mut state.found, now);
        for _ in 0..REPEATS {
            if before == state.found {
                break;
            }
            before = std::mem::replace(
                &mut state.found,
                Look::take(root, &state.places, state.limits, cancel)?,
            );
        }
        let mut unclear = BTreeMap::new();
        for (path, modules) in &state.modules {
            for module in modules {
                check(cancel)?;
                if !module.clear(&state.places, &before, &state.found) {
                    unclear.insert(path.clone(), module.at);
                    break;
                }
            }
        }
        state.unclear = Some(unclear);
        Ok(())
    }

    /// Where the file at `path` has its first unclear `mod name;`, by the last two looks.
    pub(crate) fn unclear(&self, path: &str) -> Result<Option<usize>> {
        let state = self.state();
        let unclear = state.as_ref().and_then(|state| state.unclear.as_ref());
        Ok(unclear
            .context("module files were not settled before publication")?
            .get(path)
            .copied())
    }
}

#[cfg(test)]
type LookHook = Box<dyn FnMut(&str)>;
#[cfg(test)]
thread_local! {
    static LOOK_HOOK: std::cell::RefCell<Option<LookHook>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
type ListHook = Box<dyn FnMut(&str) -> bool>;
#[cfg(test)]
thread_local! {
    static LIST_HOOK: std::cell::RefCell<Option<ListHook>> = const { std::cell::RefCell::new(None) };
}
/// Runs the thread's hook when a folder lists `name`, and returns whether the look shall miss it.
#[cfg(test)]
fn listed(name: &std::ffi::CStr) -> bool {
    LIST_HOOK.with(|hook| {
        let mut hook = hook.borrow_mut();
        hook.as_mut()
            .is_some_and(|hook| hook(&name.to_string_lossy()))
    })
}

/// Runs the thread's hook before the folder at `path` is opened.
#[cfg(test)]
fn looked(path: &str) {
    LOOK_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(path);
        }
    });
}

#[cfg(test)]
#[path = "module_files_tests.rs"]
mod tests;
