//! Whether each Rust module's file is indexed (#2154).
//!
//! rustc loads the file of a `mod name;` from one of a few paths. A caller list searches
//! indexed files only, so it may say nothing is missing only if the file rustc loads is among
//! them. For each `mod name;` this looks at every path it can mean. It is *clear* if each is
//! either an indexed Rust file or absent, and at least one is indexed. In doubt it's unclear.
//!
//! A capture looks before its files are measured, and again while it is verified before its
//! publication. A folder on the way whose identity or change time differs between two looks
//! may have hidden a file from both.
use crate::{
    capture::{Stamp, metadata},
    model::{CancelFlag, SourceFile},
    store::unmeasured::{Lexeme, Lexer},
};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex, OnceLock, atomic::Ordering},
};
use tree_sitter::Node;

/// How many `mod name;` of one capture are looked up. A file with more, or past these, is
/// unclear at the first that isn't.
const DECLARATIONS: usize = 200_000;
/// The longest path looked up, in bytes.
const PATH_BYTES: usize = 4096;
/// How often a look that differs from the one before is repeated.
const REPEATS: usize = 3;
/// How many files' declarations are remembered by content.
const REMEMBERED: usize = 200_000;

/// One `mod name;`: where it is, and the paths it can mean, relative to the folder `D` of its
/// file `D/s.rs`, or none if that isn't known.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Module {
    at: usize,
    /// The names of the inline modules around it.
    folders: Vec<String>,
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
        && !path.contains(['\\', '\0'])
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

/// Where `text` has the tokens `mod`, a word and `;`, comments aside. Where the tokenizer stops
/// unsure, a `mod` in the rest counts there.
fn spelled(text: &[u8]) -> Vec<usize> {
    let mut lexer = Lexer::new(text);
    let mut places = Vec::new();
    let mut window: [Option<(usize, usize, Lexeme)>; 2] = [None, None];
    let mut read = 0;
    for token in lexer.by_ref() {
        let (at, end, lexeme) = token;
        read = end;
        if lexeme == Lexeme::Comment {
            continue;
        }
        if &text[at..end] == b";"
            && let [
                Some((first, first_end, Lexeme::Word)),
                Some((_, _, Lexeme::Word)),
            ] = window
            && &text[first..first_end] == b"mod"
        {
            places.push(first);
        }
        window = [window[1], Some(token)];
    }
    if lexer.uncertain() && text[read..].windows(3).any(|word| word == b"mod") {
        places.push(read);
    }
    places
}

/// Every `mod name;` of a Rust file outside macros, in order.
fn declared(text: &str, cancel: &CancelFlag) -> Result<Vec<Module>> {
    let places = spelled(text.as_bytes());
    let unclear = |at: usize| Module {
        at,
        folders: Vec::new(),
        file: None,
    };
    if places.is_empty() {
        return Ok(Vec::new());
    }
    let tree = match crate::measured_parse::parse(text, Some(cancel))? {
        crate::measured_parse::Parse::Tree(tree) if !tree.root_node().has_error() => tree,
        crate::measured_parse::Parse::Cancelled => anyhow::bail!("indexing cancelled"),
        // Not read whole: no `mod` in it is known for what it is.
        _ => return Ok(places.into_iter().map(unclear).collect()),
    };
    let mut found: BTreeMap<usize, Module> = BTreeMap::new();
    // Each node with the folders of the inline modules around it, if it is directly in the
    // file or in an inline module without a path attribute.
    let mut nodes: Vec<(Node<'_>, Option<Vec<String>>)> = vec![(tree.root_node(), Some(vec![]))];
    let mut macros: Vec<std::ops::Range<usize>> = Vec::new();
    while let Some((node, folders)) = nodes.pop() {
        let bytes = |node: Node<'_>| &text.as_bytes()[node.byte_range()];
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        let own_path = children.iter().any(|child| {
            child.kind() == "inner_attribute_item"
                && !matches!(path_attribute(&outer(bytes(*child))), PathAttribute::Absent)
        });
        let folders = folders.filter(|_| !own_path);
        let mut attributes = Vec::new();
        for child in children {
            match child.kind() {
                "attribute_item" => {
                    attributes.push(path_attribute(bytes(child)));
                    macros.push(child.byte_range());
                }
                "line_comment" | "block_comment" => {}
                "token_tree" | "macro_definition" => {
                    attributes.clear();
                    macros.push(child.byte_range());
                }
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
                        .filter(|path| !matches!(path, PathAttribute::Absent));
                    let (path, more) = (paths.next(), paths.next());
                    let name = child
                        .child_by_field_name("name")
                        .and_then(|name| std::str::from_utf8(bytes(name)).ok())
                        .and_then(|name| crate::native_records::lookup("rust", name).ok());
                    if let Some(body) = child.child_by_field_name("body") {
                        let inside = folders.clone().filter(|_| path.is_none()).zip(name).map(
                            |(mut folders, name)| {
                                folders.push(name);
                                folders
                            },
                        );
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
                    let module = match (folders.clone(), file) {
                        (Some(folders), Some(file)) => Module {
                            at,
                            folders,
                            file: Some(file),
                        },
                        _ => unclear(at),
                    };
                    found.insert(at, module);
                }
            }
        }
    }
    // A `mod name;` outside macros that the walk didn't meet has a form it doesn't know.
    macros.sort_unstable_by_key(|range| range.start);
    for at in places {
        let before = macros.partition_point(|range| range.start <= at);
        if before == 0 || macros[before - 1].end <= at {
            found.entry(at).or_insert_with(|| unclear(at));
        }
    }
    Ok(found.into_values().collect())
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

/// What is at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Indexed,
    Absent,
    Other,
}

/// What one look found for one `mod name;`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    clear: bool,
    /// The stamps of the folders on the way to its candidates.
    folders: Vec<Stamp>,
}

/// One look at the checkout. Each entry is read once.
struct Look<'a> {
    root: &'a Path,
    indexed: &'a BTreeSet<String>,
    entries: HashMap<String, Option<Option<Stamp>>>,
}

impl Look<'_> {
    /// The entry at the normal relative path `path`, without following a link there. `None` if
    /// the system gives no answer.
    fn entry(&mut self, path: &str) -> Option<Option<Stamp>> {
        if let Some(entry) = self.entries.get(path) {
            return entry.clone();
        }
        #[cfg(test)]
        looked(path);
        let entry = metadata(&self.root.join(path)).ok();
        self.entries.insert(path.to_owned(), entry.clone());
        entry
    }

    /// What is at `path` from the root, folder by folder, never through a link or out of the
    /// checkout. Adds each folder on the way to `folders`.
    fn find(&mut self, path: &str, folders: &mut Vec<Stamp>) -> Entry {
        let parts: Vec<_> = path
            .split('/')
            .filter(|part| !matches!(*part, "" | "."))
            .collect();
        let mut at = String::new();
        match self.entry("") {
            Some(Some(root)) if root.is_folder() => folders.push(root),
            _ => return Entry::Other,
        }
        for (index, part) in parts.iter().enumerate() {
            if *part == ".." {
                if at.is_empty() {
                    return Entry::Other;
                }
                at.truncate(at.rfind('/').unwrap_or(0));
                continue;
            }
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(part);
            if at.len() > PATH_BYTES {
                return Entry::Other;
            }
            match self.entry(&at) {
                None => return Entry::Other,
                Some(None) => return Entry::Absent,
                Some(Some(found)) if index + 1 == parts.len() => {
                    return if found.is_file() && self.indexed.contains(&at) {
                        Entry::Indexed
                    } else {
                        Entry::Other
                    };
                }
                Some(Some(found)) if found.is_folder() => folders.push(found),
                Some(Some(_)) => return Entry::Other,
            }
        }
        Entry::Other
    }

    /// What `module` of the file at `path` leads to.
    fn module(&mut self, path: &str, module: &Module) -> Seen {
        let mut seen = Seen {
            clear: false,
            folders: Vec::new(),
        };
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let (Some(stem), Some(file)) = (name.strip_suffix(".rs"), &module.file) else {
            return seen;
        };
        let inline = module.folders.join("/");
        let own = format!("{folder}/{inline}");
        let below = format!("{folder}/{stem}/{inline}");
        let candidates = match file {
            File::Named(name) => vec![
                format!("{own}/{name}.rs"),
                format!("{own}/{name}/mod.rs"),
                format!("{below}/{name}.rs"),
                format!("{below}/{name}/mod.rs"),
            ],
            File::At(path) if module.folders.is_empty() => vec![format!("{folder}/{path}")],
            File::At(path) => vec![format!("{own}/{path}"), format!("{below}/{path}")],
        };
        let mut indexed = false;
        for candidate in candidates {
            match self.find(&candidate, &mut seen.folders) {
                Entry::Indexed => indexed = true,
                Entry::Absent => {}
                Entry::Other => return seen,
            }
        }
        // Without an identity and a change time, no later look could tell that nothing moved.
        seen.clear = indexed && cfg!(unix);
        seen
    }
}

/// A capture's looks at its modules' files.
#[derive(Default)]
pub(crate) struct ModuleFiles(Mutex<State>);

#[derive(Default)]
struct State {
    /// Each file's modules, for the files that have any.
    modules: Vec<(String, Arc<Vec<Module>>)>,
    indexed: BTreeSet<String>,
    /// The last look, by file and module. None before the first.
    seen: Option<Vec<Vec<Seen>>>,
    /// Where each file's first unclear `mod name;` is, once two looks are compared.
    unclear: Option<BTreeMap<String, usize>>,
}

impl State {
    fn look(&self, root: &Path) -> Vec<Vec<Seen>> {
        let mut look = Look {
            root,
            indexed: &self.indexed,
            entries: HashMap::new(),
        };
        self.modules
            .iter()
            .map(|(path, modules)| {
                modules
                    .iter()
                    .map(|module| look.module(path, module))
                    .collect()
            })
            .collect()
    }
}

impl ModuleFiles {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first look, if there was none.
    pub(crate) fn look(
        &self,
        root: &Path,
        files: &[SourceFile],
        cancel: &CancelFlag,
    ) -> Result<()> {
        let mut state = self.state();
        if state.seen.is_some() {
            return Ok(());
        }
        let rust: Vec<_> = files
            .iter()
            .filter(|file| file.language == "rust")
            .collect();
        state.indexed = rust.iter().map(|file| file.path.clone()).collect();
        let found = crate::parallel::map_ordered(
            &rust,
            crate::parallel::default_workers(),
            cancel,
            |_, file| remembered(file, cancel),
        );
        anyhow::ensure!(!cancel.load(Ordering::Acquire), "indexing cancelled");
        let mut count = 0;
        state.modules = Vec::new();
        for (file, modules) in rust.iter().zip(found) {
            let mut modules = modules.ok_or_else(|| anyhow::anyhow!("indexing cancelled"))??;
            if modules.is_empty() {
                continue;
            }
            count += modules.len();
            if count > DECLARATIONS {
                modules = Arc::new(vec![Module {
                    at: modules[0].at,
                    folders: Vec::new(),
                    file: None,
                }]);
            }
            state.modules.push((file.path.clone(), modules));
        }
        state.seen = Some(state.look(root));
        Ok(())
    }

    /// Looks again and compares, if there was a first look.
    pub(crate) fn look_again(&self, root: &Path) {
        let mut state = self.state();
        let Some(mut before) = state.seen.take() else {
            return;
        };
        let mut now = state.look(root);
        for _ in 0..REPEATS {
            if before == now {
                break;
            }
            before = now;
            now = state.look(root);
        }
        let unclear = state
            .modules
            .iter()
            .zip(before.iter().zip(&now))
            .filter_map(|((path, modules), (before, now))| {
                modules
                    .iter()
                    .zip(before.iter().zip(now))
                    .find(|(_, (before, now))| !now.clear || before != now)
                    .map(|(module, _)| (path.clone(), module.at))
            })
            .collect();
        state.unclear = Some(unclear);
        state.seen = Some(now);
    }

    /// Where the file at `path` has its first unclear `mod name;`, by the last two looks. It
    /// takes the second if nothing has verified the capture since the first.
    pub(crate) fn unclear(&self, root: &Path, path: &str) -> Result<Option<usize>> {
        if self.state().unclear.is_none() {
            self.look_again(root);
        }
        let state = self.state();
        let unclear = state.unclear.as_ref();
        Ok(unclear
            .context("module files were not looked up before publication")?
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
/// Runs the thread's hook before the entry at `path` is read.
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
