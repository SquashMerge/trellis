//! Bounded, captured-syntax Rust name and module proofs, not compiler bindings.
//! Foreign-block items and derive-generated sibling names are not modeled.
use super::shared::DeclarationId;
use super::*;

mod digest;
pub(super) mod kept;
pub(super) mod reach;

type RouteKey = (usize, String);
type Route = BTreeSet<RouteKey>;

#[derive(Clone, Copy)]
struct ResolveContext<'a, 'b> {
    packages: &'a external::RustPackages,
    docs: &'a [&'b DocumentInput],
    waive_external: bool,
    /// The lookup reached this crate from another workspace member (#772), so `pub(crate)`
    /// names are not visible.
    foreign: bool,
}
#[derive(Default)]
struct ExportTrace {
    consulted: Route,
    cycle: bool,
}
struct ExportMemo {
    names: std::sync::Arc<Names>,
    consulted: Route,
    /// Its computation stopped at [`FOLLOW`] somewhere (#1712), reported again on a hit.
    cut: bool,
}
#[derive(Clone)]
struct ScopeIndex {
    ranges: Vec<(usize, usize, usize)>,
    max_ends: Vec<usize>,
}
impl ScopeIndex {
    fn build(
        &mut self,
        left: usize,
        right: usize,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<usize> {
        if left == right {
            return Ok(0);
        }
        owner_step(work, check)?;
        let mid = left + (right - left) / 2;
        let end = self.ranges[mid]
            .2
            .max(self.build(left, mid, work, check)?)
            .max(self.build(mid + 1, right, work, check)?);
        self.max_ends[mid] = end;
        Ok(end)
    }
    fn enclosing(
        &self,
        start: usize,
        end: usize,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<usize>> {
        let mut found: Option<(usize, usize)> = None;
        let mut pending = vec![(0, self.ranges.len())];
        while let Some((left, right)) = pending.pop() {
            if left == right {
                continue;
            }
            owner_step(work, check)?;
            let mid = left + (right - left) / 2;
            if self.ranges[left].1 > start || self.max_ends[mid] < end {
                continue;
            }
            let (id, scope_start, scope_end) = self.ranges[mid];
            if scope_start <= start && scope_end >= end {
                let candidate = (scope_end - scope_start, std::cmp::Reverse(id));
                if found.is_none_or(|(size, old)| candidate < (size, std::cmp::Reverse(old))) {
                    found = Some((scope_end - scope_start, id));
                }
            }
            pending.push((mid + 1, right));
            pending.push((left, mid));
        }
        Ok(found.map(|(_, id)| id))
    }
}
type Name = (u8, String);
/// What a lookup's caller reads of its answer, so the lookup leaves the rest out (#2120). A
/// glob's own path is looked up through the other globs of its scope, and theirs through it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Every name, in both namespaces.
    All,
    /// The type namespace, and whether the name is bound at all: what a glob's path names, or
    /// the module or enum a path goes on from.
    Type,
}
/// The declarations of the Rust files, by document and range.
type DeclarationsByRange<'a> = BTreeMap<(usize, usize, usize), Vec<&'a Declaration>>;
const TYPE: u8 = 0;
const VALUE: u8 = 1;

#[derive(Clone)]
struct Candidate {
    declaration: DeclarationId,
    module: Option<usize>,
    follow: usize,
    proof: BTreeSet<usize>,
}
#[derive(Clone, Default)]
struct Bucket {
    candidates: BTreeMap<DeclarationId, Candidate>,
    unknown: bool,
    /// One of the items it was read from is a `mod name;` (#1959).
    file_module: bool,
}
#[derive(Default)]
struct Names {
    names: BTreeMap<Name, Bucket>,
    unknown_set: bool,
}
/// What a glob's path names, as its expansion read it (#1717): the one module, if any, and
/// whether it is unproved, and whether the walk stopped at [`FOLLOW`].
#[derive(Default)]
struct StarSource {
    module: Option<(usize, bool)>,
    cut: bool,
}
#[derive(Clone)]
struct Import {
    start: usize,
    end: usize,
    path: Vec<String>,
    /// A leading `::`: read through the extern prelude, not local bindings.
    global: bool,
    alias: Option<String>,
    /// A `self` in a use list: it imports the path before it from the type namespace only,
    /// so never a function, constant, static or macro of that name (#1959).
    module_only: bool,
    star: bool,
    public: bool,
    /// `pub(crate)`: visible in its own crate only.
    crate_only: bool,
    uncertain: bool,
    /// Uncertain only through the `use` item's own outer `#[cfg(..)]` attributes (#1717).
    conditional: bool,
}
/// A scope's imports in source order. Named imports are also indexed by binding name and star
/// imports listed, so a name lookup reads only the imports that can bind it (#894).
#[derive(Clone, Default)]
struct Imports {
    all: Vec<Import>,
    named: BTreeMap<String, Vec<usize>>,
    stars: Vec<usize>,
}
impl Imports {
    fn push(&mut self, import: Import) {
        let index = self.all.len();
        if import.star {
            self.stars.push(index);
        } else if let Some(name) = import.binding_name() {
            self.named.entry(name.to_owned()).or_default().push(index);
        }
        self.all.push(import);
    }
    /// The named imports binding `name`, in source order.
    fn named(&self, name: &str) -> impl Iterator<Item = &Import> {
        self.named
            .get(name)
            .into_iter()
            .flatten()
            .map(|&index| &self.all[index])
    }
    /// The star imports, in source order.
    fn stars(&self) -> impl Iterator<Item = &Import> {
        self.stars.iter().map(|&index| &self.all[index])
    }
}
#[derive(Clone)]
struct Binding {
    candidate: Option<Candidate>,
    public: bool,
    /// `pub(crate)`: visible in its own crate only.
    crate_only: bool,
    /// `pub(self)`, `pub(super)` or `pub(in path)`: the path of the module the item is
    /// visible in, read from the item's own module (#1209).
    restricted: Option<Vec<String>>,
    uncertain: bool,
    /// Uncertain only through the item's own outer `#[cfg(..)]` attributes (#1717): not a
    /// `#[cfg_attr(..)]`, which could give a `mod` another file, or anything else.
    conditional: bool,
    /// An `extern crate name;` that keeps the crate's own name (#1166).
    own_crate: bool,
    /// A `mod name;`, whose module is another file (#1959).
    file_module: bool,
}
impl Binding {
    fn visible(&self, context: ResolveContext<'_, '_>) -> bool {
        self.public && !(self.crate_only && context.foreign)
    }
}
/// How the crate root reads the first segment of a `use` path under edition 2015, where
/// such a path starts at the crate root and not in its own scope (#1166).
#[derive(Clone, Copy, PartialEq, Eq)]
enum RootReading {
    /// Both editions read the path alike: the crate is proved to be of edition 2018 or
    /// later, the `use` is in the root's own scope, or the root binds nothing of that name,
    /// where the 2015 reading would not compile.
    Same,
    /// The root binds the name only by an `extern crate` of that very name: the crate the
    /// edition 2018 reading reaches through the extern prelude when no nearer scope binds it.
    OwnCrate,
    /// Anything else, or a root scope that cannot rule the name out.
    Other,
}
#[derive(Clone)]
struct Scope {
    document: usize,
    start: usize,
    end: usize,
    parent: Option<usize>,
    module: usize,
    directory: String,
    explicit: BTreeMap<Name, Vec<Binding>>,
    imports: Imports,
    opaque: bool,
    /// Something past the walk bounds was skipped here, so even an explicit name can collide.
    cut: bool,
}
#[derive(Clone)]
struct ModuleEdge {
    scope: usize,
    name: String,
    start: usize,
    end: usize,
    child: Option<usize>,
}
#[derive(Clone)]
pub(super) struct Catalog {
    scopes: Vec<Scope>,
    scope_indexes: BTreeMap<usize, ScopeIndex>,
    files: BTreeMap<usize, usize>,
    file_declarations: BTreeMap<usize, DeclarationId>,
    roots: BTreeMap<usize, BTreeSet<usize>>,
    ambiguous: BTreeSet<usize>,
    /// The extern crate names each crate root scope binds to proved Cargo workspace member
    /// libraries (#772): the library root's file scope, or `None` when bound but unproved.
    externs: BTreeMap<usize, BTreeMap<String, Option<usize>>>,
    extern_conflicts: BTreeMap<usize, BTreeSet<String>>,
    /// Implicit standard-library names shadowed by newly elected cross-workspace libraries.
    shadowed_stdlib: BTreeMap<usize, BTreeSet<String>>,
    /// The crate root scopes whose crate is proved to be of edition 2018 or later, where a
    /// `use` path starts in its own module (#1162). Any other crate may be edition 2015.
    uniform: BTreeSet<usize>,
    /// The Rust documents under the directory of a nested Cargo workspace root that is not
    /// disjoint from every other root (#1569): a site there with no crate root is unknown
    /// with `rust_nested_workspace_overlap`.
    refused: BTreeSet<usize>,
    /// The items under a known attribute macro whose scope stays transparent until the
    /// macro's path is proved to reach its own package, after the scan.
    proofs: Vec<MacroProof>,
    /// The variants each enum declaration spells, by the declaration's document and range
    /// (#1200).
    variants: BTreeMap<(usize, usize, usize), BTreeMap<String, Variant>>,
    /// What across the checkout could give a statement macro's bare name another meaning
    /// (#1210).
    shadows: MacroShadows,
    /// The statement macro calls, the standard library's (#1210) and dependencies' (#1223),
    /// read as binding nothing until a proof fails.
    statement_macros: Vec<StatementMacro>,
    /// The names an `as` in some import could give a `macro_rules!` macro of the checkout,
    /// also in several steps (#1959).
    macro_aliases: BTreeSet<String>,
}

/// Accounting and lookup state for one build, not resolution-semantic identity.
pub(super) struct RustExecution {
    export_memo: BTreeMap<(usize, usize, bool, bool), std::sync::Arc<ExportMemo>>,
    export_traces: Vec<ExportTrace>,
    /// Whether a nearer binding blocks the extern prelude for a first segment, by the scope
    /// `external_target`'s walk reaches, the segment and strictness (#1210): the walk from
    /// that scope up reads the same scopes for every lookup with no import excluded.
    prelude_memo: BTreeMap<(usize, String, bool), bool>,
    /// A site's own path's names, by the first scope that could bind its first segment and
    /// the path (#1210): every site whose scope climbs to it reads the same answer.
    path_memo: BTreeMap<(usize, Vec<String>), std::sync::Arc<Names>>,
    /// Whether a dependency's statement macro's import reads its package, by the import's
    /// scope and start (#1223), within one pass of `prove_known_macros`.
    import_memo: BTreeMap<(usize, usize), bool>,
    /// Tests read without the two memos above, to compare the answers.
    #[cfg(test)]
    memos: bool,
    /// While `scan` is inside an expression statement whose macro calls are all
    /// statement macros: the scope of the outermost such statement.
    statement_owner: Option<usize>,
    /// The private glob a site's resolution read in its tree, recorded for a later build
    /// that resolves the site again without the tree (#1315).
    glob: Option<GlobUse>,
    /// Every name a named import binds, in any scope, and whether any glob is `pub`: which
    /// paths could pass through a re-export (#1270). Read from the catalog on first use.
    imported: Option<(BTreeSet<String>, bool)>,
    /// `import_target`'s answers, by the import's scope and start and the imports followed
    /// (#1270).
    import_targets: BTreeMap<(usize, usize, usize), Option<ExternalPath>>,
    /// The names that could name a module somewhere (#2120): those of the modules and of the
    /// named imports of one. A glob passes a name on unchanged, so it offers no other module.
    module_names: Option<BTreeSet<String>>,
    /// Whether a glob's path is into an external package, by the glob's scope and range, and
    /// whether that lookup stopped at [`FOLLOW`], reported again on a hit (#2120).
    external_stars: BTreeMap<(usize, usize, usize), (bool, bool)>,
    /// How many lookups stopped at [`FOLLOW`] (#1712): a re-export whose chain is unknown
    /// after a cut is past the chain bound, not otherwise unproved.
    follow_cuts: usize,
    pub(super) work: Work,
}

/// Where a site's resolution reads its source's syntax: the tree, or, for a clean source
/// resolved again without it (#1315), what an earlier resolution read there.
#[derive(Clone, Copy)]
pub(super) enum SiteSyntax<'a> {
    Tree(&'a Tree),
    Recorded(Option<&'a GlobUse>),
    /// The source's tree, parsed only if its resolution reads it (#1321).
    Lazy(&'a super::LazySyntax),
}

/// What [`RustResolver::drop_unused`] read in a site's syntax tree, for the number of names
/// it was given (#1315). A clean source of a later build, whose catalog has the same digest,
/// is given the same names, so its resolution reads this instead of the tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub(crate) struct GlobUse {
    names: usize,
    /// The names themselves (#1681): a build over a changed catalog may give the same number
    /// of other names.
    digest: u64,
    outcome: GlobOutcome,
}

impl Names {
    /// Which names a private glob was given, for [`GlobUse`] (#1681).
    fn digest(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for name in self.names.keys() {
            name.hash(&mut hasher);
        }
        hasher.finish()
    }
}

#[cfg(test)]
impl GlobUse {
    /// A recorded glob read for plan tests (#1313).
    pub(crate) fn for_tests(names: usize) -> Self {
        Self {
            names,
            digest: 0,
            outcome: GlobOutcome::NoRoot,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
enum GlobOutcome {
    /// No node spans the scope.
    NoRoot,
    /// The scope's syntax has an error.
    Error,
    /// The walk passed its bounds.
    Bounded,
    /// The walk ended: the names the scope never spells, `r#` removed, sorted.
    Unseen(Vec<String>),
}

pub(super) struct RustResolver<'a> {
    catalog: &'a mut Catalog,
    execution: &'a mut RustExecution,
}

impl std::ops::Deref for RustResolver<'_> {
    type Target = Catalog;
    fn deref(&self) -> &Catalog {
        self.catalog
    }
}

impl std::ops::DerefMut for RustResolver<'_> {
    fn deref_mut(&mut self) -> &mut Catalog {
        self.catalog
    }
}

impl RustExecution {
    /// What the last site's resolution read in its syntax tree, if anything.
    pub(super) fn take_glob(&mut self) -> Option<GlobUse> {
        self.glob.take()
    }
    fn new(work: Work) -> Self {
        Self {
            export_memo: BTreeMap::new(),
            export_traces: Vec::new(),
            prelude_memo: BTreeMap::new(),
            path_memo: BTreeMap::new(),
            import_memo: BTreeMap::new(),
            #[cfg(test)]
            memos: true,
            statement_owner: None,
            glob: None,
            imported: None,
            import_targets: BTreeMap::new(),
            module_names: None,
            external_stars: BTreeMap::new(),
            follow_cuts: 0,
            work,
        }
    }
}

impl Catalog {
    pub(super) fn resolver<'a>(&'a mut self, execution: &'a mut RustExecution) -> RustResolver<'a> {
        RustResolver {
            catalog: self,
            execution,
        }
    }
}
/// A crate root: a conventional root of the checkout's package, or a library or binary
/// root of a proved Cargo workspace member (#772). Its modules live in its directory.
fn crate_root(
    workspace: &super::cargo_workspace::Workspace,
    doc: &DocumentInput,
) -> Option<String> {
    let path = doc.key.path.as_str();
    if matches!(path, "src/lib.rs" | "src/main.rs") {
        return Some("src".to_owned());
    }
    workspace.crate_root(&doc.key.source_set_id, path)?;
    // A root at the checkout's top level (`[lib] path = "lib.rs"`) has the checkout
    // directory, `""`, as its module directory.
    Some(path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned())
}

impl Scope {
    /// Gives the scope's lists their lengths as capacity (#1406).
    fn shrink_to_fit(&mut self) {
        self.directory.shrink_to_fit();
        for bindings in self.explicit.values_mut() {
            bindings.shrink_to_fit();
            for binding in bindings {
                if let Some(path) = &mut binding.restricted {
                    path.shrink_to_fit();
                }
            }
        }
        let imports = &mut self.imports;
        imports.all.shrink_to_fit();
        for import in &mut imports.all {
            import.path.shrink_to_fit();
        }
        imports.named.values_mut().for_each(Vec::shrink_to_fit);
        imports.stars.shrink_to_fit();
    }

    #[cfg(all(test, feature = "test-support"))]
    fn spare_capacity(&self) -> usize {
        let bindings = self.explicit.values().map(|bindings| {
            bindings.capacity() - bindings.len()
                + bindings
                    .iter()
                    .filter_map(|binding| binding.restricted.as_ref())
                    .map(|path| path.capacity() - path.len())
                    .sum::<usize>()
        });
        let imports = &self.imports;
        bindings.sum::<usize>() + imports.all.capacity() - imports.all.len()
            + imports
                .all
                .iter()
                .map(|import| import.path.capacity() - import.path.len())
                .sum::<usize>()
            + imports
                .named
                .values()
                .map(|indexes| indexes.capacity() - indexes.len())
                .sum::<usize>()
            + imports.stars.capacity()
            - imports.stars.len()
    }
}

impl Catalog {
    /// Gives the catalog's scope lists their lengths as capacity, once a build keeps it
    /// (#1406).
    pub(super) fn shrink_to_fit(&mut self) {
        self.scopes.shrink_to_fit();
        self.scopes.iter_mut().for_each(Scope::shrink_to_fit);
        self.proofs.shrink_to_fit();
        self.statement_macros.shrink_to_fit();
    }

    /// Unused slots in the catalog's scope lists.
    #[cfg(all(test, feature = "test-support"))]
    pub(super) fn spare_capacity(&self) -> usize {
        self.scopes.capacity() - self.scopes.len()
            + self.scopes.iter().map(Scope::spare_capacity).sum::<usize>()
            + self.proofs.capacity()
            - self.proofs.len()
            + self.statement_macros.capacity()
            - self.statement_macros.len()
    }

    /// Each document a unique, witnessed module chain reaches from one crate root, with that
    /// root's document (#1274): the crate whose extern prelude the document's file scope
    /// reads, as `external_binding` reads it. The flag says whether that crate is proved to be
    /// of edition 2018 or later.
    pub(super) fn crate_roots(&self) -> Vec<(usize, usize, bool)> {
        self.files
            .iter()
            .filter_map(|(&document, &scope)| {
                let module = self.scopes[scope].module;
                if self.ambiguous.contains(&module) {
                    return None;
                }
                let roots = self.roots.get(&module)?;
                let (Some(&root), 1) = (roots.first(), roots.len()) else {
                    return None;
                };
                Some((
                    document,
                    self.scopes[root].document,
                    self.uniform.contains(&root),
                ))
            })
            .collect()
    }

    fn empty() -> Self {
        Self {
            scopes: Vec::new(),
            scope_indexes: BTreeMap::new(),
            files: BTreeMap::new(),
            file_declarations: BTreeMap::new(),
            roots: BTreeMap::new(),
            ambiguous: BTreeSet::new(),
            externs: BTreeMap::new(),
            extern_conflicts: BTreeMap::new(),
            shadowed_stdlib: BTreeMap::new(),
            uniform: BTreeSet::new(),
            refused: BTreeSet::new(),
            proofs: Vec::new(),
            variants: BTreeMap::new(),
            shadows: MacroShadows::default(),
            statement_macros: Vec::new(),
            macro_aliases: BTreeSet::new(),
        }
    }

    /// Every file's own phases, then the phases that read across files (#1315 splits them so
    /// that a later build can keep the first).
    #[cfg(test)]
    pub(super) fn new(
        docs: &[&DocumentInput],
        trees: &[Tree],
        documents: &BTreeMap<DocumentKey, usize>,
        workspace: &super::cargo_workspace::Workspace,
        packages: &external::RustPackages,
        work: Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<(Self, RustExecution)> {
        let (prepared, execution) = kept::Prepared::build(docs, trees, workspace, work, check)?;
        prepared.finish_owned(docs, documents, workspace, packages, execution, check)
    }
}

impl RustResolver<'_> {
    /// The phases that read across documents, after every file was indexed and scanned and
    /// its scopes marked for a parser error. `has_error` is by document.
    #[allow(clippy::too_many_arguments)] // The catalog's captured inputs stay explicit.
    fn finish(
        &mut self,
        docs: &[&DocumentInput],
        has_error: &[bool],
        documents: &BTreeMap<DocumentKey, usize>,
        workspace: &super::cargo_workspace::Workspace,
        packages: &external::RustPackages,
        edges: &mut [ModuleEdge],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.link_module_edges(docs, documents, edges, check)?;
        self.assign_parents(edges, check)?;
        self.mark_roots(docs, documents, workspace, packages, edges, check)?;
        self.keep_lost_owners_unknown(docs, has_error, edges, check)?;
        self.prove_known_macros(docs, packages, check)?;
        self.follow_macro_aliases(check)?;
        self.build_scope_indexes(check)
    }
    /// Fills `macro_aliases`: from the names `macro_rules!` definitions could take, through
    /// every import that renames one of them or a name already found (#1959).
    fn follow_macro_aliases(&mut self, check: &mut impl FnMut() -> Result<()>) -> Result<()> {
        let mut renamed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for scope in 0..self.scopes.len() {
            self.charge(self.scopes[scope].imports.all.len(), check)?;
            for import in &self.catalog.scopes[scope].imports.all {
                if let (Some(alias), Some(name), false) =
                    (&import.alias, import.path.last(), import.module_only)
                {
                    let aliases = renamed.entry(name.clone()).or_default();
                    aliases.push(alias.clone());
                }
            }
        }
        let mut queue: Vec<String> = renamed
            .keys()
            .filter(|name| self.shadows.rules.contains(*name))
            .cloned()
            .collect();
        while let Some(name) = queue.pop() {
            for alias in renamed.remove(&name).into_iter().flatten() {
                self.step(check)?;
                if self.macro_aliases.insert(alias.clone()) {
                    queue.push(alias);
                }
            }
        }
        Ok(())
    }
}

impl RustResolver<'_> {
    /// One Rust file's declarations by range, and its module scope.
    fn index_file<'a>(
        &mut self,
        document: usize,
        doc: &'a DocumentInput,
        tree: &Tree,
        workspace: &super::cargo_workspace::Workspace,
        declarations: &mut DeclarationsByRange<'a>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for declaration in &doc.declarations {
            self.step(check)?;
            // The file module can span exactly the same bytes as its sole item.
            if declaration.kind == "module" && declaration.ancestors.is_empty() {
                continue;
            }
            declarations
                .entry((document, declaration.range.start, declaration.range.end))
                .or_default()
                .push(declaration);
        }
        if let Some(declaration) = doc
            .declarations
            .iter()
            .find(|d| d.kind == "module" && d.ancestors.is_empty())
        {
            self.file_declarations.insert(
                document,
                DeclarationId {
                    document,
                    start: declaration.range.start,
                    end: declaration.range.end,
                    sid: declaration.syntax_id.clone(),
                },
            );
        }
        let path = &doc.key.path;
        let directory = if let Some(directory) = crate_root(workspace, doc) {
            directory
        } else if let Some(prefix) = path.strip_suffix("/mod.rs") {
            prefix.to_owned()
        } else {
            path.strip_suffix(".rs").unwrap_or(path).to_owned()
        };
        let scope = self.add_scope(document, tree.root_node(), None, directory, true, check)?;
        self.files.insert(document, scope);
        Ok(())
    }
    /// A `mod name;` finds its file, and the binding of every `mod` learns its module scope.
    fn link_module_edges(
        &mut self,
        docs: &[&DocumentInput],
        documents: &BTreeMap<DocumentKey, usize>,
        edges: &mut [ModuleEdge],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for edge in edges {
            self.step(check)?;
            if edge.child.is_none() {
                let scope = &self.scopes[edge.scope];
                let doc = docs[scope.document];
                let prefix = child_path(&scope.directory, &edge.name);
                let candidates = find(
                    doc,
                    &[format!("{prefix}.rs"), format!("{prefix}/mod.rs")],
                    documents,
                );
                if let [document] = candidates.as_slice() {
                    edge.child = self.files.get(document).copied();
                }
            }
            if let Some(child) = edge.child {
                let key = (TYPE, edge.name.clone());
                if let Some(bindings) = self.scopes[edge.scope].explicit.get_mut(&key) {
                    for binding in bindings {
                        if let Some(candidate) = &mut binding.candidate
                            && candidate.declaration.start == edge.start
                            && candidate.declaration.end == edge.end
                        {
                            candidate.module = Some(child);
                        }
                    }
                }
            }
        }
        Ok(())
    }
    /// A module with one declaring scope has it as its parent; with several it is ambiguous.
    fn assign_parents(
        &mut self,
        edges: &[ModuleEdge],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let mut parents: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for edge in edges {
            self.step(check)?;
            if let Some(child) = edge.child {
                parents.entry(child).or_default().insert(edge.scope);
            }
        }
        for (child, parents) in parents {
            if parents.len() == 1 {
                self.scopes[child].parent = parents.first().copied();
            } else {
                self.ambiguous.insert(child);
            }
        }
        Ok(())
    }
    /// A file is owned only by a unique, witnessed chain from a conventional root.
    fn mark_roots(
        &mut self,
        docs: &[&DocumentInput],
        documents: &BTreeMap<DocumentKey, usize>,
        workspace: &super::cargo_workspace::Workspace,
        packages: &external::RustPackages,
        edges: &[ModuleEdge],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for (&document, &scope) in &self.files.clone() {
            let key = &docs[document].key;
            if workspace.refused(&key.source_set_id, &key.path) {
                self.refused.insert(document);
            }
            if crate_root(workspace, docs[document]).is_none() {
                continue;
            }
            self.bind_externs(documents, workspace, packages, key, scope, check)?;
            self.reach_from_root(scope, edges, check)?;
        }
        Ok(())
    }
    /// The extern crate names a workspace member's root binds (#772).
    fn bind_externs(
        &mut self,
        documents: &BTreeMap<DocumentKey, usize>,
        workspace: &super::cargo_workspace::Workspace,
        packages: &external::RustPackages,
        key: &DocumentKey,
        scope: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        if let Some(root) = workspace.crate_root(&key.source_set_id, &key.path) {
            let declared_external =
                |name: &str| packages.has_declared_binding(&key.source_set_id, &key.path, name);
            let mut externs = BTreeMap::new();
            for (name, library, elected_cross) in
                workspace.externs(&key.source_set_id, root, declared_external)
            {
                self.step(check)?;
                if elected_cross && external::RustPackages::is_implicit_stdlib(&name) {
                    self.shadowed_stdlib
                        .entry(scope)
                        .or_default()
                        .insert(name.clone());
                }
                let library = library.and_then(|path| {
                    let document = documents.get(&DocumentKey {
                        source_set_id: key.source_set_id.clone(),
                        language: "rust".into(),
                        path: path.to_owned(),
                    })?;
                    self.files.get(document).copied()
                });
                externs.insert(name, library);
            }
            self.externs.insert(scope, externs);
            self.extern_conflicts.insert(
                scope,
                workspace.extern_conflicts(&key.source_set_id, root, declared_external),
            );
            if workspace.uniform_paths(&key.source_set_id, &key.path) {
                self.uniform.insert(scope);
            }
        }
        Ok(())
    }
    /// Every scope the root `scope` reaches through singly bound `mod` items has it as a root.
    fn reach_from_root(
        &mut self,
        scope: usize,
        edges: &[ModuleEdge],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let mut pending = vec![(scope, BTreeSet::new())];
        while let Some((current, mut route)) = pending.pop() {
            self.step(check)?;
            if !route.insert(current) {
                continue;
            }
            self.roots.entry(current).or_default().insert(scope);
            for edge in edges {
                self.step(check)?;
                if edge.scope != current {
                    continue;
                }
                let bindings = self.scopes[current]
                    .explicit
                    .get(&(TYPE, edge.name.clone()));
                if bindings.is_some_and(|b| b.len() == 1)
                    && let Some(child) = edge.child
                {
                    pending.push((child, route.clone()));
                }
            }
        }
        Ok(())
    }
    /// One interval index per file over its scopes, for `scope_at`.
    fn build_scope_indexes(&mut self, check: &mut impl FnMut() -> Result<()>) -> Result<()> {
        for id in 0..self.scopes.len() {
            self.step(check)?;
            let scope = &self.catalog.scopes[id];
            self.catalog
                .scope_indexes
                .entry(scope.document)
                .or_insert_with(|| ScopeIndex {
                    ranges: Vec::new(),
                    max_ends: Vec::new(),
                })
                .ranges
                .push((id, scope.start, scope.end));
        }
        for index in self.catalog.scope_indexes.values_mut() {
            index.ranges.sort_by_key(|&(id, start, _)| (start, id));
            check()?;
            index.max_ends.resize(index.ranges.len(), 0);
            index.build(0, index.ranges.len(), &mut self.execution.work, check)?;
        }
        Ok(())
    }
    /// A parser error can hide a `mod` from its file, and a file with two owners has no proved
    /// crate. So a file a broken module could declare, because its text names it, has no root
    /// unless that broken file still declares it, and neither has anything below it.
    fn keep_lost_owners_unknown(
        &mut self,
        docs: &[&DocumentInput],
        has_error: &[bool],
        edges: &[ModuleEdge],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let mut pending = Vec::new();
        for (&document, &owner) in &self.files.clone() {
            if !has_error[document] {
                continue;
            }
            let file = &docs[document].file;
            // A skipped file's placeholder names nothing, but the file could declare any module.
            let (names, unnamed) = match crate::skipped_source::skipped(&file.language, &file.text)
            {
                Some(_) => (BTreeSet::new(), true),
                None => possible_module_names(&file.text),
            };
            let below = match self.scopes[owner].directory.as_str() {
                "" => String::new(),
                directory => format!("{directory}/"),
            };
            for (&other, &child) in &self.files.clone() {
                self.step(check)?;
                let path = &docs[other].key.path;
                let name = path
                    .strip_suffix("/mod.rs")
                    .or_else(|| path.strip_suffix(".rs"))
                    .and_then(|module| module.rsplit('/').next());
                if other != document
                    && path.starts_with(&below)
                    && (unnamed || name.is_some_and(|name| names.contains(name)))
                    && !edges
                        .iter()
                        .any(|edge| edge.scope == owner && edge.child == Some(child))
                {
                    pending.push(child);
                }
            }
        }
        let mut visited = BTreeSet::new();
        while let Some(scope) = pending.pop() {
            self.step(check)?;
            if visited.insert(scope) {
                self.ambiguous.insert(scope);
                pending.extend(
                    edges
                        .iter()
                        .filter(|edge| edge.scope == scope)
                        .filter_map(|edge| edge.child),
                );
            }
        }
        Ok(())
    }
    fn step(&mut self, check: &mut impl FnMut() -> Result<()>) -> Result<()> {
        check()?;
        ensure!(
            self.execution.work.charge(1),
            "bounded_work: reference Rust resolution"
        );
        Ok(())
    }
    fn charge(&mut self, count: usize, check: &mut impl FnMut() -> Result<()>) -> Result<()> {
        for _ in 0..count {
            self.step(check)?;
        }
        Ok(())
    }
    fn scope_imports(
        &mut self,
        scope: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<Import>> {
        self.charge(self.scopes[scope].imports.all.len(), check)?;
        Ok(self.scopes[scope].imports.all.clone())
    }
    fn add_scope(
        &mut self,
        document: usize,
        node: Node<'_>,
        parent: Option<usize>,
        directory: String,
        module: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<usize> {
        self.step(check)?;
        let id = self.scopes.len();
        let module = if module {
            id
        } else {
            self.scopes[parent.expect("block parent")].module
        };
        self.scopes.push(Scope {
            document,
            start: node.start_byte(),
            end: node.end_byte(),
            parent,
            module,
            directory,
            explicit: BTreeMap::new(),
            imports: Imports::default(),
            opaque: false,
            cut: false,
        });
        Ok(id)
    }
    #[allow(clippy::too_many_arguments)] // Recursive scan keeps its captured inputs and budget explicit.
    fn scan<'a>(
        &mut self,
        docs: &[&DocumentInput],
        node: Node<'a>,
        scope: usize,
        declarations: &BTreeMap<(usize, usize, usize), Vec<&Declaration>>,
        edges: &mut Vec<ModuleEdge>,
        depth: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.step(check)?;
        // A skipped item could bind any name here, as an unknown attribute could.
        if depth > DEPTH {
            self.scopes[scope].opaque = true;
            self.scopes[scope].cut = true;
            return Ok(());
        }
        let document = self.scopes[scope].document;
        let doc = docs[document];
        let mut cursor = node.walk();
        let mut pending = Pending::default();
        let mut scope_uncertain = false;
        for child in node.named_children(&mut cursor) {
            self.step(check)?;
            if matches!(child.kind(), "line_comment" | "block_comment") {
                continue;
            }
            if matches!(child.kind(), "attribute_item" | "inner_attribute_item") {
                self.note_macro_use(doc, child, check)?;
                self.note_attribute(doc, child, scope, &mut pending, &mut scope_uncertain);
                continue;
            }
            // A `static` or `const` initializer is an expression, which binds no item in
            // the scope holding it (#1191): a macro call there makes only its own scope
            // opaque.
            let scope = if matches!(node.kind(), "const_item" | "static_item")
                && node.child_by_field_name("value") == Some(child)
            {
                let directory = self.scopes[scope].directory.clone();
                self.add_scope(document, child, Some(scope), directory, false, check)?
            } else {
                scope
            };
            let Pending {
                uncertain,
                unconditional,
                custom_path: item_custom,
                known,
                ..
            } = std::mem::take(&mut pending);
            let mut item_uncertain = uncertain || scope_uncertain;
            let mut item_conditional = uncertain && !unconditional && !scope_uncertain;
            // A known attribute macro keeps the scope transparent only on an item its
            // expansion is read for, and only until its proof fails after the scan.
            let mut proof = None;
            if !known.is_empty() {
                if self.known_macros_fit(doc, child, &known, check)? {
                    proof = Some(MacroProof {
                        scope,
                        macros: known,
                        bindings: Vec::new(),
                        failed: false,
                    });
                } else {
                    self.scopes[scope].opaque = true;
                    item_uncertain = true;
                    item_conditional = false;
                }
            }
            let item = Item {
                doc,
                document,
                scope,
                child,
                item_uncertain,
                item_conditional,
                item_custom,
            };
            if child.kind() == "extern_crate_declaration" {
                self.bind_extern_crate(item);
                continue;
            }
            if child.kind() == "use_declaration" {
                self.bind_use(item, check)?;
                continue;
            }
            // A macro call could bind any name in this scope (#1163: the syntax decides),
            // unless it is a statement macro (#1210, #1223), held for its proof.
            if matches!(child.kind(), "macro_invocation" | "expression_statement") {
                match self.macro_calls(doc, child, check)? {
                    MacroCalls::None => {}
                    MacroCalls::Other => {
                        self.scopes[scope].opaque = true;
                        continue;
                    }
                    MacroCalls::Statement if child.kind() == "macro_invocation" => {
                        self.hold_statement_macro(doc, child, scope, check)?;
                        continue;
                    }
                    MacroCalls::Statement => {
                        // Read as any other statement, its nested blocks scopes of their own;
                        // its calls are held as `scan` reaches them, each failed proof making
                        // this scope opaque too, as the statement's macro call did before.
                        let outer = self.execution.statement_owner;
                        self.execution.statement_owner = Some(outer.unwrap_or(scope));
                        self.proofs.extend(proof);
                        let descended = self.descend(docs, item, declarations, edges, depth, check);
                        self.execution.statement_owner = outer;
                        descended?;
                        continue;
                    }
                }
            }
            if opaque(child) {
                continue;
            }
            let namespaces = item_namespaces(child);
            if !namespaces.is_empty()
                && let Some(name) = child.child_by_field_name("name")
            {
                let name = self.bind_item(item, name, namespaces, declarations, check)?;
                if child.kind() == "enum_item" {
                    self.record_variants(doc, document, child, check)?;
                }
                if let Some(proof) = &mut proof {
                    for &namespace in namespaces {
                        let key = (namespace, name.clone());
                        let at = self.scopes[scope].explicit[&key].len() - 1;
                        proof.bindings.push((key, at));
                    }
                }
                if child.kind() == "mod_item" {
                    self.enter_module(docs, item, name, declarations, edges, depth, check)?;
                    continue;
                }
            }
            self.proofs.extend(proof);
            self.descend(docs, item, declarations, edges, depth, check)?;
        }
        Ok(())
    }
    /// Which macro calls lie anywhere below a statement, nested blocks included: none, only
    /// statement macros (#1210, #1223), or another. Every macro call spells `!`,
    /// so a statement without one needs no walk; `!=`, a unary `!` and a `!` in a literal do.
    /// A call's own arguments are tokens, not read.
    fn macro_calls(
        &mut self,
        doc: &DocumentInput,
        statement: Node<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<MacroCalls> {
        if !text(doc, statement).contains('!') {
            return Ok(MacroCalls::None);
        }
        let mut found = MacroCalls::None;
        let mut pending = vec![statement];
        while let Some(node) = pending.pop() {
            self.step(check)?;
            if node.kind() == "macro_invocation" {
                if statement_macro(doc, node).is_none() {
                    return Ok(MacroCalls::Other);
                }
                found = MacroCalls::Statement;
                continue;
            }
            let mut cursor = node.walk();
            pending.extend(node.named_children(&mut cursor));
        }
        Ok(found)
    }
    /// Holds a statement macro call in `scope` for its proof. A
    /// `thread_local!` declares each `static` it spells, as a constant this catalog does not
    /// follow: an uncertain value binding.
    fn hold_statement_macro(
        &mut self,
        doc: &DocumentInput,
        call: Node<'_>,
        scope: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.step(check)?;
        let Some((source, path, global)) = statement_macro(doc, call) else {
            self.scopes[scope].opaque = true;
            return Ok(());
        };
        if path.last().is_some_and(|name| name == "thread_local") {
            let mut cursor = call.walk();
            let arguments = call
                .named_children(&mut cursor)
                .find(|node| node.kind() == "token_tree");
            let children: Vec<Node<'_>> = arguments
                .map(|node| node.children(&mut node.walk()).collect())
                .unwrap_or_default();
            self.charge(children.len(), check)?;
            // Comments are trivia between the tokens (#1229 review).
            let tokens: Vec<Node<'_>> = children
                .into_iter()
                .filter(|node| !matches!(node.kind(), "line_comment" | "block_comment"))
                .collect();
            for (at, token) in tokens.iter().enumerate() {
                self.step(check)?;
                // `static NAME:`, and not the `static` of a `'static` lifetime.
                let declares = at >= 1
                    && token.kind() == "identifier"
                    && text(doc, tokens[at - 1]) == "static"
                    && (at < 2 || text(doc, tokens[at - 2]) != "'");
                if declares {
                    // `r#NAME` and `NAME` are one name.
                    let name = text(doc, *token);
                    let name = name.strip_prefix("r#").unwrap_or(name);
                    self.scopes[scope]
                        .explicit
                        .entry((VALUE, name.to_owned()))
                        .or_default()
                        .push(Binding {
                            candidate: None,
                            public: true,
                            crate_only: false,
                            restricted: None,
                            uncertain: true,
                            conditional: false,
                            own_crate: false,
                            file_module: false,
                        });
                }
            }
        }
        self.catalog.statement_macros.push(StatementMacro {
            scope,
            owner: self.execution.statement_owner.unwrap_or(scope),
            source,
            path,
            global,
            settled: false,
            failed: false,
        });
        Ok(())
    }
    /// Reads, from every Rust file's text, each name a `macro_rules!` definition could take
    /// (#1210). The reading is textual, so a definition inside another macro's arguments, a
    /// comment or a string counts too; a file whose text was not read, or a definition whose
    /// name lies past `RULES_TRIVIA` bytes of trivia, could define any. Every step is charged.
    fn read_macro_rules(
        &mut self,
        docs: &[&DocumentInput],
        has_error: &[bool],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for (document, doc) in docs.iter().enumerate() {
            if doc.key.language != "rust" {
                continue;
            }
            self.step(check)?;
            let text = doc.file.text.as_str();
            if crate::skipped_source::skipped(&doc.file.language, text).is_some() {
                self.shadows.unread = true;
                continue;
            }
            let rules = macro_rules_names(text);
            self.charge(rules.read, check)?;
            self.shadows.unread |= rules.unbounded;
            self.shadows.rules.extend(rules.names);
            // An attribute a parser error hides is read from the text instead.
            if has_error[document] && (text.contains("macro_use") || text.contains("decl_macro")) {
                self.shadows.unread = true;
            }
        }
        Ok(())
    }
    /// Whether an attribute could be `macro_use`, which could give a statement macro's bare
    /// name another meaning (#1210): the identifier `macro_use`, `r#` removed, anywhere in
    /// its parsed syntax outside comments and literals, so in its path
    /// or in a `cfg_attr`'s arguments too. One the parser could not read counts when its text
    /// spells the name. Each node read is charged.
    fn note_macro_use(
        &mut self,
        doc: &DocumentInput,
        attribute: Node<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        if self.shadows.macro_use || !text(doc, attribute).contains("macro_use") {
            return Ok(());
        }
        if attribute.has_error() {
            self.shadows.macro_use = true;
            return Ok(());
        }
        let mut pending = vec![attribute];
        while let Some(node) = pending.pop() {
            self.step(check)?;
            match node.kind() {
                "line_comment" | "block_comment" | "string_literal" | "raw_string_literal"
                | "char_literal" => continue,
                "identifier" => {
                    let name = text(doc, node);
                    if name.strip_prefix("r#").unwrap_or(name) == "macro_use" {
                        self.shadows.macro_use = true;
                        return Ok(());
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            pending.extend(node.named_children(&mut cursor));
        }
        Ok(())
    }
    /// What an attribute says about the item after it, or with `#!` about the whole scope.
    /// An attribute this catalog does not read could be a macro that binds any name, so it
    /// makes the scope opaque. A built-in inert attribute cannot be a macro: a macro of the
    /// same name is an ambiguity error. A derive helper is inert only after a derive on the
    /// same item that registers it; before that, or without one, the name is an ordinary
    /// attribute macro. A known attribute macro (`KnownMacro`) is held for the item after it
    /// instead: `scan` checks the item and `prove_known_macros` the macro's package.
    fn note_attribute(
        &mut self,
        doc: &DocumentInput,
        child: Node<'_>,
        scope: usize,
        pending: &mut Pending,
        scope_uncertain: &mut bool,
    ) {
        let attribute: String = text(doc, child)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let inner = child.kind() == "inner_attribute_item";
        let name = attribute_name(&attribute);
        // The `decl_macro` feature allows a `macro` item, which could give a statement
        // macro's bare name another meaning (#1210).
        self.shadows.decl_macro |= inner && spells_identifier(&attribute, "decl_macro");
        if attribute.starts_with("#![cfg(") || attribute.starts_with("#![cfg_attr(") {
            *scope_uncertain = true;
        } else if attribute.starts_with("#[cfg(") {
            pending.uncertain = true;
        } else if attribute.starts_with("#[cfg_attr(") || attribute == "#[test]" {
            pending.uncertain = true;
            pending.unconditional = true;
        } else if attribute.starts_with("#[path=") {
            pending.custom_path = true;
        } else if !inner && attribute.starts_with("#[derive(") {
            if let Some(list) = attribute
                .strip_prefix("#[derive(")
                .and_then(|rest| rest.strip_suffix(")]"))
            {
                for derive in list.split(',') {
                    let derive = derive.rsplit("::").next().unwrap_or(derive);
                    pending.helpers.extend(derive_helpers(derive));
                }
            }
        } else if !inner && let Some(known) = known_macro(name) {
            // tokio-macros adds `#[::core::prelude::v1::test]` to a `#[tokio::test]`
            // function, which then exists in test builds only, as under `#[test]`.
            if matches!(known, KnownMacro::Tokio { test: true, .. }) {
                pending.uncertain = true;
                pending.unconditional = true;
            }
            pending.known.push(known);
        } else if !(INERT_ATTRIBUTES.contains(&name)
            || name.starts_with("rustfmt::")
            || name.starts_with("clippy::")
            || (!inner && pending.helpers.contains(name)))
        {
            self.scopes[scope].opaque = true;
            if inner {
                *scope_uncertain = true;
            } else {
                pending.uncertain = true;
                pending.unconditional = true;
            }
        }
    }
    /// Whether the item after known attribute macros is one their expansions are read for:
    /// for tokio a function whose body has no inner attribute, for async-trait a trait or a
    /// trait impl that spells no `__self`.
    fn known_macros_fit(
        &mut self,
        doc: &DocumentInput,
        child: Node<'_>,
        macros: &[KnownMacro],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        // Each shape is read once per item, however many attributes ask for it; the walk
        // over the body's statements is charged per statement.
        let tokio = macros
            .iter()
            .any(|known| matches!(known, KnownMacro::Tokio { .. }));
        let async_trait = macros
            .iter()
            .any(|known| matches!(known, KnownMacro::AsyncTrait { .. }));
        self.charge(macros.len(), check)?;
        if tokio {
            if child.kind() != "function_item" {
                return Ok(false);
            }
            let Some(body) = child.child_by_field_name("body") else {
                return Ok(false);
            };
            let mut cursor = body.walk();
            for statement in body.named_children(&mut cursor) {
                self.step(check)?;
                if statement.kind() == "inner_attribute_item" {
                    return Ok(false);
                }
            }
        }
        if async_trait
            && !((child.kind() == "trait_item"
                || (child.kind() == "impl_item" && child.child_by_field_name("trait").is_some()))
                && !spells_identifier(text(doc, child), "__self"))
        {
            return Ok(false);
        }
        Ok(true)
    }
    /// Proves each known attribute macro's path reaches its own package, and each held
    /// statement macro call reaches its source's (#1210, #1223). An item whose proof
    /// fails is read as under an attribute this catalog does not read: its scope opaque and
    /// its names uncertain; a failed call makes its own scope and its outermost statement's
    /// opaque, as any other macro call. That can change how another proof reads (a glob over
    /// the now opaque scope), so the proofs are rechecked until none fails; each scope only
    /// turns opaque, so this ends, and every step is charged to the work budget. The memos
    /// read the scopes before they turned opaque and are cleared after each pass.
    fn prove_known_macros(
        &mut self,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        loop {
            let mut failed = false;
            for index in 0..self.proofs.len() {
                self.step(check)?;
                if self.proofs[index].failed {
                    continue;
                }
                let scope = self.proofs[index].scope;
                let mut proved = true;
                for known in self.proofs[index].macros.clone() {
                    if !self.proves_known_macro(scope, known, docs, packages, check)? {
                        proved = false;
                        break;
                    }
                }
                if !proved {
                    failed = true;
                    let proof = &mut self.proofs[index];
                    proof.failed = true;
                    let bindings = std::mem::take(&mut proof.bindings);
                    self.scopes[scope].opaque = true;
                    for (key, at) in bindings {
                        self.step(check)?;
                        if let Some(binding) = self.scopes[scope]
                            .explicit
                            .get_mut(&key)
                            .and_then(|bindings| bindings.get_mut(at))
                        {
                            binding.uncertain = true;
                            binding.conditional = false;
                        }
                    }
                }
            }
            for index in 0..self.statement_macros.len() {
                self.step(check)?;
                let held = &self.statement_macros[index];
                if held.failed || held.settled {
                    continue;
                }
                let (scope, owner) = (held.scope, held.owner);
                if !self.proves_statement_macro(index, docs, packages, check)? {
                    failed = true;
                    self.statement_macros[index].failed = true;
                    self.scopes[scope].opaque = true;
                    self.scopes[owner].opaque = true;
                }
            }
            self.forget_reads();
            if !failed {
                return Ok(());
            }
        }
    }
    /// Drops every memo of what the scopes read, once a scope has changed.
    fn forget_reads(&mut self) {
        self.execution.export_memo.clear();
        self.execution.prelude_memo.clear();
        self.execution.path_memo.clear();
        self.execution.import_memo.clear();
        self.execution.imported = None;
        self.execution.import_targets.clear();
        self.execution.module_names = None;
        self.execution.external_stars.clear();
    }
    fn proves_known_macro(
        &mut self,
        scope: usize,
        known: KnownMacro,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let path = |a: &str, b: &str| [a.to_owned(), b.to_owned()];
        match known {
            KnownMacro::Tokio { test, global } => {
                let name = if test { "test" } else { "main" };
                let path = path("tokio", name);
                self.proves_package(scope, &path, global, None, "tokio", docs, packages, check)
            }
            KnownMacro::AsyncTrait {
                bare: false,
                global,
            } => {
                let path = path("async_trait", "async_trait");
                self.proves_package(
                    scope,
                    &path,
                    global,
                    None,
                    "async_trait",
                    docs,
                    packages,
                    check,
                )
            }
            KnownMacro::AsyncTrait { bare: true, .. } => {
                // The nearest scope that binds `async_trait` must do so by exactly one
                // certain `use async_trait::async_trait;`: no item, glob or opaque scope
                // before it, whose binding a re-export (`use axum::async_trait;`) or another
                // macro could be.
                let mut current = Some(scope);
                while let Some(at) = current {
                    self.step(check)?;
                    let key = |namespace| (namespace, "async_trait".to_owned());
                    if self.scopes[at].opaque
                        || self.scopes[at].explicit.contains_key(&key(TYPE))
                        || self.scopes[at].explicit.contains_key(&key(VALUE))
                    {
                        return Ok(false);
                    }
                    let (import, more) = {
                        let mut named = self.scopes[at].imports.named("async_trait");
                        (named.next().cloned(), named.next().is_some())
                    };
                    if let Some(import) = import {
                        if more
                            || import.uncertain
                            || import.path != path("async_trait", "async_trait")
                        {
                            return Ok(false);
                        }
                        return self.proves_package(
                            at,
                            &import.path,
                            import.global,
                            Some((import.start, import.end)),
                            "async_trait",
                            docs,
                            packages,
                            check,
                        );
                    }
                    if self.scopes[at].imports.stars().next().is_some() {
                        return Ok(false);
                    }
                    current = if at == self.scopes[at].module {
                        None
                    } else {
                        self.scopes[at].parent
                    };
                }
                Ok(false)
            }
        }
    }
    /// Whether the first segment of `path`, read from `scope`, is the Cargo dependency of the
    /// package `package`, as `proved_dependency` proves it.
    #[allow(clippy::too_many_arguments)] // The proof's scope, path and captured context.
    fn proves_package(
        &mut self,
        scope: usize,
        path: &[String],
        global: bool,
        excluding: Option<(usize, usize)>,
        package: &str,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let target =
            self.proved_dependency(scope, path, global, excluding, docs, packages, check)?;
        // crates.io treats `-` and `_` in a package name as the same name.
        Ok(target.is_some_and(|target| {
            !target.identity.standard_library
                && target.identity.package.replace('-', "_") == package
        }))
    }
    /// The package the first segment of `path`, read from `scope`, is proved to name:
    /// `external_target`, strictly, finds no nearer item, import or glob that binds it or
    /// could (a glob over another dependency could export a module of that name), and the
    /// crate root has no `extern crate .. as` of that name, which would take its place in the
    /// extern prelude. A manifest dependency of that name is the package it binds, and `std`,
    /// `core` or `alloc` otherwise the standard library. `global` is a leading `::`, which
    /// edition 2015 reads from the crate root. `excluding` is the import whose own path this
    /// is.
    #[allow(clippy::too_many_arguments)] // The proof's scope, path and captured context.
    fn proved_dependency(
        &mut self,
        scope: usize,
        path: &[String],
        global: bool,
        excluding: Option<(usize, usize)>,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<external::ExternalPackage>> {
        self.step(check)?;
        let Some(root) = self.root(scope) else {
            return Ok(None);
        };
        let first = (TYPE, path[0].clone());
        if self.scopes[root].cut
            || self.scopes[root]
                .explicit
                .get(&first)
                .is_some_and(|bindings| bindings.iter().any(|b| !b.own_crate))
            || (global && self.root_reading(scope, &path[0], check)? == RootReading::Other)
        {
            return Ok(None);
        }
        self.external_target(scope, path, packages, docs, excluding, true, check)
    }
    /// Whether a held statement macro call reaches its source's macro (#1210), by the
    /// source and the path written. A proof that reads nothing a failed proof changes marks
    /// the call settled, proved once.
    fn proves_statement_macro(
        &mut self,
        index: usize,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let held = &self.statement_macros[index];
        let (scope, global, source) = (held.scope, held.global, held.source);
        let path = held.path.clone();
        match (source, path.as_slice()) {
            (MacroSource::StandardLibrary, [name]) => {
                // Read from imports and facts no pass changes.
                let proved = self.proves_bare_statement_macro(scope, name, check)?;
                self.statement_macros[index].settled = proved;
                Ok(proved)
            }
            (MacroSource::StandardLibrary, _) => Ok(self
                .proved_dependency(scope, &path, global, None, docs, packages, check)?
                .is_some_and(|target| target.identity.standard_library)),
            // `proves_package` reads which scopes are opaque, so these are rechecked each pass.
            (MacroSource::Package(package), [name]) => {
                self.proves_bare_package_macro(scope, package, name, docs, packages, check)
            }
            (MacroSource::Package(package), _) => {
                self.proves_package(scope, &path, global, None, package, docs, packages, check)
            }
        }
    }
    /// Whether a dependency's statement macro's bare name, called in `scope`, reaches the
    /// package's macro (#1223). Nothing checkout-wide may shadow the name, as for a
    /// standard-library macro, and the nearest scope from the call's up to its module that
    /// imports the name by name must do so by exactly one certain `use package::name;`,
    /// proved to read the package. With none, one glob in those scopes over an ancestor
    /// module (`super::*`, `super::super::*`, `crate::*`) may bring in that module's own
    /// such import. On a checkout that compiles nothing else can take the name's place: a
    /// macro of the name that another glob, an outer scope's import or an import another
    /// macro's expansion writes brings in is ambiguous (E0659), and a `macro_rules!` that
    /// another macro's expansion defines does not shadow the import (rustc probes on editions
    /// 2021 and 2024, recorded with #1223). A chain of two globs or more is not followed.
    fn proves_bare_package_macro(
        &mut self,
        scope: usize,
        package: &str,
        name: &str,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if self.shadows.shadow(name) {
            return Ok(false);
        }
        let wanted = [package.to_owned(), name.to_owned()];
        let mut chain = Vec::new();
        let mut current = Some(scope);
        while let Some(at) = current {
            self.step(check)?;
            if self.scopes[at].cut {
                return Ok(false);
            }
            if self.scopes[at].imports.named(name).next().is_some() {
                return match self.sole_import(at, name, &wanted) {
                    Some(import) => {
                        self.proves_import(at, import, &wanted, package, docs, packages, check)
                    }
                    None => Ok(false),
                };
            }
            chain.push(at);
            current = if at == self.scopes[at].module {
                None
            } else {
                self.scopes[at].parent
            };
        }
        // Every glob read is charged, uncertain ones too, and so is each segment of its path:
        // the scan of a scope's globs repeats for every bare call that reaches it.
        for at in chain {
            for star in 0..self.scopes[at].imports.stars.len() {
                self.step(check)?;
                let index = self.scopes[at].imports.stars[star];
                let glob = &self.scopes[at].imports.all[index];
                if glob.uncertain {
                    continue;
                }
                self.charge(glob.path.len(), check)?;
                let glob = &self.scopes[at].imports.all[index];
                let Some(module) = self.ancestor_module(at, &glob.path) else {
                    continue;
                };
                if self.scopes[module].cut {
                    continue;
                }
                if let Some(import) = self.sole_import(module, name, &wanted) {
                    return self
                        .proves_import(module, import, &wanted, package, docs, packages, check);
                }
            }
        }
        Ok(false)
    }
    /// The range of scope `at`'s named import of `name` when it is the only one, certain,
    /// and imports `wanted`.
    fn sole_import(&self, at: usize, name: &str, wanted: &[String]) -> Option<(usize, usize)> {
        let mut named = self.scopes[at].imports.named(name);
        let import = named.next()?;
        (named.next().is_none() && !import.uncertain && import.path == wanted)
            .then_some((import.start, import.end))
    }
    /// Whether the import of `path` at `import` in scope `at` reads `package`, by
    /// `proves_package`. Every call through one import reads the same answer, so within a
    /// pass of `prove_known_macros` it is remembered; a hit is charged its step.
    #[allow(clippy::too_many_arguments)] // As `proves_package`.
    fn proves_import(
        &mut self,
        at: usize,
        import: (usize, usize),
        path: &[String],
        package: &str,
        docs: &[&DocumentInput],
        packages: &external::RustPackages,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.step(check)?;
        let key = (at, import.0);
        if self.memos()
            && let Some(&proved) = self.execution.import_memo.get(&key)
        {
            return Ok(proved);
        }
        let proved = self.proves_package(
            at,
            path,
            false,
            Some(import),
            package,
            docs,
            packages,
            check,
        )?;
        self.execution.import_memo.insert(key, proved);
        Ok(proved)
    }
    /// The module a glob's path names when it is an ancestor of `scope`'s module, read as
    /// `path` reads it: `crate`, or one or more `super`, in a module of one proved root.
    fn ancestor_module(&self, scope: usize, path: &[String]) -> Option<usize> {
        let root = self.root(scope)?;
        if path == ["crate"] {
            return Some(root);
        }
        if path.is_empty() || path.iter().any(|segment| segment != "super") {
            return None;
        }
        let mut at = self.scopes[scope].module;
        for _ in path {
            at = self.parent_module(at)?;
        }
        Some(at)
    }
    /// Whether a standard-library statement macro's bare name, called in `scope`, reaches
    /// the standard library's macro (#1210). On a checkout that compiles, only a literal
    /// `macro_rules!` of the name, `#[macro_use]`, a `macro` item (the `decl_macro` feature)
    /// or a named import of it can silently take its place; a glob import, or an import that
    /// a macro's expansion writes, is an ambiguity error (E0659), and a `macro_rules!` that
    /// another macro's expansion defines does not shadow it. So: no `macro_rules!` anywhere
    /// could define the name, no `#[macro_use]` or `decl_macro` is read, every file was
    /// read, and no scope from the call's up to its module has a named import of it or
    /// skipped anything.
    fn proves_bare_statement_macro(
        &mut self,
        scope: usize,
        name: &str,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if self.shadows.shadow(name) {
            return Ok(false);
        }
        let mut current = Some(scope);
        while let Some(at) = current {
            self.step(check)?;
            if self.scopes[at].cut || self.scopes[at].imports.named(name).next().is_some() {
                return Ok(false);
            }
            current = if at == self.scopes[at].module {
                None
            } else {
                self.scopes[at].parent
            };
        }
        Ok(true)
    }
    /// `extern crate name;` binds a name this catalog does not follow.
    fn bind_extern_crate(&mut self, item: Item<'_, '_>) {
        let Item {
            doc, scope, child, ..
        } = item;
        if let Some(name) = child
            .child_by_field_name("alias")
            .or_else(|| child.child_by_field_name("name"))
        {
            self.scopes[scope]
                .explicit
                .entry((TYPE, plain_name(doc, name)))
                .or_default()
                .push(Binding {
                    candidate: None,
                    public: visibility(doc, child).is_some(),
                    crate_only: false,
                    restricted: None,
                    uncertain: true,
                    conditional: false,
                    own_crate: child.child_by_field_name("alias").is_none(),
                    file_module: false,
                });
        }
    }
    /// The imports of one `use` declaration, indexed in their scope.
    fn bind_use(
        &mut self,
        item: Item<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let Item {
            doc,
            scope,
            child,
            item_uncertain,
            item_conditional,
            ..
        } = item;
        let public = visibility(doc, child).is_some();
        let crate_only = crate_visibility(doc, child);
        let restricted = visibility(doc, child).is_some_and(|v| v != "pub") && !crate_only;
        if let Some(argument) = child.child_by_field_name("argument") {
            let (imports, cut) = imports(
                doc,
                argument,
                (public, crate_only),
                item_uncertain || restricted,
                &mut self.execution.work,
                check,
            )?;
            // Indexed once here; a name lookup then reads only its matches (#894).
            self.charge(imports.len(), check)?;
            for mut import in imports {
                import.conditional = item_conditional && !restricted;
                self.scopes[scope].imports.push(import);
            }
            // A skipped import could bind any name, so nothing here is proved absent.
            self.scopes[scope].opaque |= cut;
            self.scopes[scope].cut |= cut;
        }
        Ok(())
    }
    /// Binds a named item in each of its namespaces and returns its name.
    fn bind_item(
        &mut self,
        item: Item<'_, '_>,
        name: Node<'_>,
        namespaces: &[u8],
        declarations: &BTreeMap<(usize, usize, usize), Vec<&Declaration>>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<String> {
        let Item {
            doc,
            document,
            scope,
            child,
            item_uncertain,
            item_conditional,
            item_custom,
            ..
        } = item;
        let name = plain_name(doc, name);
        let declaration = declarations
            .get(&(document, child.start_byte(), child.end_byte()))
            .and_then(|d| (d.len() == 1).then(|| d[0]));
        let candidate = declaration.map(|d| Candidate {
            declaration: DeclarationId {
                document,
                start: d.range.start,
                end: d.range.end,
                sid: d.syntax_id.clone(),
            },
            module: None,
            follow: 0,
            proof: BTreeSet::from([document]),
        });
        let public = visibility(doc, child).is_some();
        // `pub(crate)` is visible throughout its crate (#828); another restricted visibility
        // is visible in the module its path names (#1209), and one whose path is not read
        // is not modeled.
        let crate_only = crate_visibility(doc, child);
        let restricted = visibility(doc, child)
            .filter(|v| *v != "pub" && !crate_only)
            .map(restriction_path);
        let unread = restricted.as_ref().is_some_and(Option::is_none);
        let test = declaration.is_some_and(|d| d.role == DeclarationRole::Test);
        for &namespace in namespaces {
            self.step(check)?;
            self.scopes[scope]
                .explicit
                .entry((namespace, name.clone()))
                .or_default()
                .push(Binding {
                    candidate: candidate.clone(),
                    public,
                    crate_only,
                    restricted: restricted.clone().flatten(),
                    uncertain: item_uncertain || unread || item_custom || test,
                    conditional: item_conditional && !unread && !item_custom && !test,
                    own_crate: false,
                    file_module: false,
                });
        }
        Ok(name)
    }
    /// An inline `mod` gets its scope and is scanned; every `mod` without a custom path is an edge.
    #[allow(clippy::too_many_arguments)] // Shares the same captured scan inputs and depth budget.
    fn enter_module(
        &mut self,
        docs: &[&DocumentInput],
        item: Item<'_, '_>,
        name: String,
        declarations: &BTreeMap<(usize, usize, usize), Vec<&Declaration>>,
        edges: &mut Vec<ModuleEdge>,
        depth: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let Item {
            document,
            scope,
            child,
            item_custom,
            ..
        } = item;
        let directory = child_path(&self.scopes[scope].directory, &name);
        let child_scope = if let Some(body) = child.child_by_field_name("body") {
            let child_scope =
                self.add_scope(document, body, Some(scope), directory, true, check)?;
            self.scan(
                docs,
                body,
                child_scope,
                declarations,
                edges,
                depth + 1,
                check,
            )?;
            Some(child_scope)
        } else {
            let bindings = self.scopes[scope].explicit.get_mut(&(TYPE, name.clone()));
            if let Some(binding) = bindings.and_then(|bindings| bindings.last_mut()) {
                binding.file_module = true;
            }
            None
        };
        if !item_custom {
            edges.push(ModuleEdge {
                scope,
                name,
                start: child.start_byte(),
                end: child.end_byte(),
                child: child_scope,
            });
        }
        Ok(())
    }
    /// The scopes below an item that is not a module: the bodies of a type's members, a block,
    /// or whatever the node holds.
    fn descend(
        &mut self,
        docs: &[&DocumentInput],
        item: Item<'_, '_>,
        declarations: &BTreeMap<(usize, usize, usize), Vec<&Declaration>>,
        edges: &mut Vec<ModuleEdge>,
        depth: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let Item {
            document,
            scope,
            child,
            ..
        } = item;
        if matches!(
            child.kind(),
            "impl_item" | "trait_item" | "enum_item" | "struct_item" | "union_item"
        ) {
            // Members are not module exports; their nested bodies still have lexical scopes.
            self.scan_bodies(docs, child, scope, declarations, edges, depth + 1, check)?;
        } else if child.kind() == "block" {
            let block = self.add_scope(
                document,
                child,
                Some(scope),
                self.scopes[scope].directory.clone(),
                false,
                check,
            )?;
            self.bind_parameters(docs, child, block, check)?;
            self.scan(docs, child, block, declarations, edges, depth + 1, check)?;
        } else {
            self.scan(docs, child, scope, declarations, edges, depth + 1, check)?;
        }
        Ok(())
    }
    fn bind_parameters(
        &mut self,
        docs: &[&DocumentInput],
        body: Node<'_>,
        scope: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let doc = docs[self.scopes[scope].document];
        let mut ancestor = body.parent();
        let mut depth = 0;
        while let Some(node) = ancestor {
            self.step(check)?;
            depth += 1;
            if depth > DEPTH {
                self.scopes[scope].opaque = true;
                self.scopes[scope].cut = true;
                break;
            }
            if node.kind() == "mod_item" || node.kind() == "source_file" {
                break;
            }
            if let Some(parameters) = node.child_by_field_name("type_parameters") {
                let mut cursor = parameters.walk();
                for parameter in parameters.named_children(&mut cursor) {
                    self.step(check)?;
                    if let Some(name) = parameter.child_by_field_name("name") {
                        let namespace = if parameter.kind() == "const_parameter" {
                            VALUE
                        } else {
                            TYPE
                        };
                        self.scopes[scope]
                            .explicit
                            .entry((namespace, plain_name(doc, name)))
                            .or_default()
                            .push(Binding {
                                candidate: None,
                                public: false,
                                crate_only: false,
                                restricted: None,
                                uncertain: true,
                                conditional: false,
                                own_crate: false,
                                file_module: false,
                            });
                    }
                }
            }
            ancestor = node.parent();
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)] // Shares the same captured scan inputs and depth budget.
    fn scan_bodies(
        &mut self,
        docs: &[&DocumentInput],
        node: Node<'_>,
        scope: usize,
        declarations: &BTreeMap<(usize, usize, usize), Vec<&Declaration>>,
        edges: &mut Vec<ModuleEdge>,
        depth: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.step(check)?;
        // A skipped item could bind any name here, as an unknown attribute could.
        if depth > DEPTH {
            self.scopes[scope].opaque = true;
            self.scopes[scope].cut = true;
            return Ok(());
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "block" {
                let block = self.add_scope(
                    self.scopes[scope].document,
                    child,
                    Some(scope),
                    self.scopes[scope].directory.clone(),
                    false,
                    check,
                )?;
                self.bind_parameters(docs, child, block, check)?;
                self.scan(docs, child, block, declarations, edges, depth + 1, check)?;
            } else if !opaque(child) {
                self.scan_bodies(docs, child, scope, declarations, edges, depth + 1, check)?;
            }
        }
        Ok(())
    }

    fn scope_at(
        &mut self,
        document: usize,
        start: usize,
        end: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<usize>> {
        self.step(check)?;
        let Some(index) = self.catalog.scope_indexes.get(&document) else {
            return Ok(None);
        };
        index.enclosing(start, end, &mut self.execution.work, check)
    }
    fn root(&self, scope: usize) -> Option<usize> {
        let module = self.scopes[scope].module;
        if self.ambiguous.contains(&module) {
            return None;
        }
        let roots = self.roots.get(&module)?;
        (roots.len() == 1).then(|| *roots.first().expect("one root"))
    }
    fn parent_module(&self, module: usize) -> Option<usize> {
        self.scopes[module].parent.map(|p| self.scopes[p].module)
    }
    /// The names `scope` binds as `name`. `exported` says the lookup comes from outside the
    /// module of `scope`, from `site` when that is known: an export set has no one site.
    /// `need` leaves out what the caller does not read: a proved type the scope binds itself
    /// hides every glob's (#2120).
    #[allow(clippy::too_many_arguments)] // Captured context and route remain explicit.
    fn binding(
        &mut self,
        scope: usize,
        name: &str,
        exported: bool,
        site: Option<usize>,
        depth: usize,
        need: Need,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        self.step(check)?;
        let mut result = Names::default();
        if depth > FOLLOW {
            self.execution.follow_cuts += 1;
            result.unknown_set = true;
            return Ok(result);
        }
        if !self.enter_route(route, (scope, name.to_owned()), check)? {
            result.unknown_set = true;
            return Ok(result);
        }
        let mut direct = Vec::new();
        for namespace in [TYPE, VALUE] {
            self.step(check)?;
            let key = (namespace, name.to_owned());
            if let Some(bindings) = self.scopes[scope].explicit.get(&key) {
                let count = bindings.len();
                self.charge(count, check)?;
                direct.push((
                    key,
                    self.scopes[scope].explicit[&(namespace, name.to_owned())].clone(),
                ));
            }
        }
        let mut explicit_namespaces = BTreeSet::new();
        for (key, bindings) in direct {
            explicit_namespaces.insert(key.0);
            let bucket = result.names.entry(key).or_default();
            for binding in bindings {
                self.step(check)?;
                if exported && !binding.visible(context) {
                    continue;
                }
                let hidden = match &binding.restricted {
                    Some(path) if exported => !self.restriction_admits(scope, path, site, check)?,
                    _ => false,
                };
                bucket.file_module |= binding.file_module;
                if binding.uncertain || hidden {
                    bucket.unknown = true;
                } else if let Some(mut candidate) = binding.candidate {
                    candidate.follow = candidate.follow.max(depth);
                    bucket
                        .candidates
                        .insert(candidate.declaration.clone(), candidate);
                } else {
                    bucket.unknown = true;
                }
            }
        }
        // Only the imports that can bind `name`: its named imports and every star (#894),
        // unless the scope settles what the caller reads (#2120).
        let named: Vec<Import> = self.scopes[scope].imports.named(name).cloned().collect();
        self.charge(named.len(), check)?;
        for import in &named {
            // An import the caller may not see still hides the globs' names, in each
            // namespace it binds.
            let need = if exported && !import.visible(context) {
                Need::All
            } else {
                need
            };
            let namespaces: &[u8] = if import.module_only {
                &[TYPE]
            } else {
                &[TYPE, VALUE]
            };
            // Absolute imports cannot supply local candidates, even when their extern
            // prelude target is unproved (including under the edition-2015 guard).
            let mut resolved = if import.uncertain || import.global {
                Names {
                    unknown_set: true,
                    ..Names::default()
                }
            } else {
                // The import's own path resolves in its defining crate; whether the caller
                // may see the import is checked against the caller's context below.
                self.path(
                    scope,
                    &import.path,
                    true,
                    depth + 1,
                    need,
                    route,
                    ResolveContext {
                        foreign: false,
                        ..context
                    },
                    check,
                )?
            };
            if resolved.unknown_set && (!exported || import.visible(context)) {
                // An unproved named import has a known spelling but unproved namespace.
                for &namespace in namespaces {
                    result
                        .names
                        .entry((namespace, name.to_owned()))
                        .or_default()
                        .unknown = true;
                    explicit_namespaces.insert(namespace);
                }
            }
            if resolved.unknown_set {
                explicit_namespaces.extend(namespaces);
            }
            for ((namespace, _), bucket) in std::mem::take(&mut resolved.names) {
                if !namespaces.contains(&namespace) {
                    continue;
                }
                explicit_namespaces.insert(namespace);
                if exported && !import.visible(context) {
                    continue;
                }
                self.merge_bucket(
                    result
                        .names
                        .entry((namespace, name.to_owned()))
                        .or_default(),
                    bucket,
                    check,
                )?;
            }
        }
        explicit_namespaces.extend(
            result
                .names
                .iter()
                .filter(|(_, b)| b.unknown || !b.candidates.is_empty())
                .map(|((ns, _), _)| *ns),
        );
        let mut star_names = Names::default();
        let types = (TYPE, name.to_owned());
        let settled = need == Need::Type
            && self.memos()
            && result
                .names
                .get(&types)
                .is_some_and(|b| !b.unknown && !b.candidates.is_empty());
        let stars: Vec<Import> = if settled {
            Vec::new()
        } else {
            self.scopes[scope].imports.stars().cloned().collect()
        };
        self.charge(stars.len(), check)?;
        for import in stars.iter().filter(|i| !exported || i.visible(context)) {
            if self.waived_star(scope, import, context, check)? {
                continue;
            }
            let expanded =
                self.expand(scope, import, depth + 1, route, context, Some(name), check)?;
            star_names.unknown_set |= expanded.unknown_set;
            for (key, bucket) in expanded
                .names
                .into_iter()
                .filter(|((_, spelling), _)| spelling == name)
            {
                self.merge_bucket(star_names.names.entry(key).or_default(), bucket, check)?;
            }
        }
        for (key, mut bucket) in star_names.names {
            if explicit_namespaces.contains(&key.0) {
                continue;
            }
            bucket.unknown |= star_names.unknown_set;
            result.names.insert(key, bucket);
        }
        if star_names.unknown_set {
            for namespace in [TYPE, VALUE] {
                if !explicit_namespaces.contains(&namespace) {
                    result
                        .names
                        .entry((namespace, name.to_owned()))
                        .or_default()
                        .unknown = true;
                }
            }
        }
        if self.scopes[scope].opaque {
            for namespace in [TYPE, VALUE] {
                if self.scopes[scope].cut || !explicit_namespaces.contains(&namespace) {
                    result
                        .names
                        .entry((namespace, name.to_owned()))
                        .or_default()
                        .unknown = true;
                }
            }
        }
        let document = self.scopes[scope].document;
        for bucket in result.names.values_mut() {
            for candidate in bucket.candidates.values_mut() {
                candidate.proof.insert(document);
            }
        }
        route.remove(&(scope, name.to_owned()));
        Ok(result)
    }
    fn merge_bucket(
        &mut self,
        into: &mut Bucket,
        from: Bucket,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        into.unknown |= from.unknown;
        into.file_module |= from.file_module;
        for (identity, candidate) in from.candidates {
            self.step(check)?;
            self.charge(candidate.proof.len(), check)?;
            if let Some(existing) = into.candidates.get_mut(&identity) {
                existing.follow = existing.follow.min(candidate.follow);
                existing.proof.extend(candidate.proof);
            } else {
                into.candidates.insert(identity, candidate);
            }
        }
        Ok(())
    }
    /// Whether a restricted item of `declaring`'s module, visible in the module `path` names
    /// (`pub(in path)`, with `pub(self)` and `pub(super)` read as `pub(in self)` and
    /// `pub(in super)`), is visible at `site` (#1209). A lookup that has private access to
    /// the item's module needs no proof; this is for one from outside it. The path is read
    /// from the item's module: `crate`, `self` or `super`s, then the names of single `mod`
    /// items down to the module the item is visible in, which must be the item's module or
    /// one of its ancestors, as the compiler requires. The site is inside when its own
    /// module is that module or below it. Anything else, a lookup with no one site
    /// included, is not proved.
    fn restriction_admits(
        &mut self,
        declaring: usize,
        path: &[String],
        site: Option<usize>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.step(check)?;
        let Some(site) = site else {
            return Ok(false);
        };
        let module = self.scopes[declaring].module;
        let (mut current, mut rest) = match path.split_first() {
            Some((first, rest)) if first == "crate" => match self.root(module) {
                Some(root) => (root, rest),
                None => return Ok(false),
            },
            Some((first, rest)) if first == "self" => (module, rest),
            _ => (module, path),
        };
        while let Some((first, tail)) = rest.split_first()
            && first == "super"
        {
            let Some(parent) = self.parent_module(current) else {
                return Ok(false);
            };
            current = parent;
            rest = tail;
        }
        for name in rest {
            self.step(check)?;
            let Some([binding]) = self.scopes[current]
                .explicit
                .get(&(TYPE, name.clone()))
                .map(Vec::as_slice)
            else {
                return Ok(false);
            };
            let Some(child) = binding.candidate.as_ref().and_then(|c| c.module) else {
                return Ok(false);
            };
            current = child;
        }
        Ok(self.private_access(module, current, check)?
            && self.private_access(site, current, check)?)
    }
    fn private_access(
        &mut self,
        site: usize,
        target: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let mut current = Some(self.scopes[site].module);
        let target = self.scopes[target].module;
        let mut seen = BTreeSet::new();
        while let Some(module) = current {
            self.step(check)?;
            if module == target {
                return Ok(true);
            }
            if !seen.insert(module) {
                break;
            }
            current = self.parent_module(module);
        }
        Ok(false)
    }
    /// How the crate root of `scope` reads `first`, the first segment of a `use` path in
    /// `scope`, under edition 2015 (#1166). Only a crate whose manifest proves edition 2018
    /// or later is read the 2018 way alone. The root binds the name by an item, `extern
    /// crate` included, by a named import or possibly by a glob, or, when it cannot be read
    /// whole, by anything. The root's `std` and `core` are the crates of those names, as the
    /// `extern crate` the compiler adds to a 2015 crate root binds them, even in a root that
    /// cannot be read whole: a macro there defining another item of either name is not
    /// detected.
    fn root_reading(
        &mut self,
        scope: usize,
        first: &str,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<RootReading> {
        self.step(check)?;
        let Some(root) = self.root(scope) else {
            return Ok(RootReading::Same);
        };
        if scope == root || self.uniform.contains(&root) {
            return Ok(RootReading::Same);
        }
        let types = (TYPE, first.to_owned());
        let values = (VALUE, first.to_owned());
        let root_scope = &self.scopes[root];
        if root_scope.explicit.contains_key(&types) || root_scope.explicit.contains_key(&values) {
            let bindings = root_scope.explicit.get(&types).map_or(0, Vec::len);
            let own = !root_scope.cut
                && !root_scope.explicit.contains_key(&values)
                && root_scope.explicit[&types].iter().all(|b| b.own_crate);
            self.charge(bindings, check)?;
            return Ok(if own {
                RootReading::OwnCrate
            } else {
                RootReading::Other
            });
        }
        if root_scope.imports.named(first).next().is_some()
            || root_scope.imports.stars().next().is_some()
        {
            return Ok(RootReading::Other);
        }
        if matches!(first, "std" | "core") {
            return Ok(RootReading::OwnCrate);
        }
        Ok(if root_scope.opaque {
            RootReading::Other
        } else {
            RootReading::Same
        })
    }
    /// The names `path` resolves to from `scope`. `import` says it is the path of a `use`
    /// item, which edition 2015 starts at the crate root (#1166).
    #[allow(clippy::too_many_arguments)] // The lookup's captured context and route, as `binding`.
    fn path(
        &mut self,
        scope: usize,
        path: &[String],
        import: bool,
        depth: usize,
        need: Need,
        route: &mut Route,
        mut context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        self.step(check)?;
        if depth > FOLLOW || path.is_empty() || self.root(scope).is_none() {
            if depth > FOLLOW {
                self.execution.follow_cuts += 1;
            }
            return Ok(Names {
                unknown_set: true,
                ..Names::default()
            });
        }
        let mut depth = depth;
        let mut index = 0;
        let mut current = self.scopes[scope].module;
        let mut lexical = false;
        let mut crate_root = self.root(scope).expect("proved root");
        match path[0].as_str() {
            "crate" => {
                current = self.root(scope).expect("proved root");
                index = 1;
            }
            "self" => {
                index = 1;
            }
            "super" => {
                while path.get(index).is_some_and(|s| s == "super") {
                    if let Some(parent) = self.parent_module(current) {
                        current = parent;
                        index += 1;
                    } else {
                        return Ok(Names {
                            unknown_set: true,
                            ..Names::default()
                        });
                    }
                }
            }
            _ => {
                current = scope;
                lexical = true;
            }
        }
        // A 2015 `use` path starts at the crate root: where the 2018 reading finds its first
        // segment elsewhere and the root binds it too, the two editions can differ.
        let reading = if import && lexical {
            self.root_reading(scope, &path[0], check)?
        } else {
            RootReading::Same
        };
        if index == path.len() {
            return Ok(self.module_name(current, &path[index - 1], depth));
        }
        let mut proof = BTreeSet::new();
        loop {
            self.step(check)?;
            proof.insert(self.scopes[current].document);
            let exported = current == self.scopes[current].module
                && !self.private_access(scope, current, check)?;
            let declared = self.declared_module(
                current,
                &path[index..],
                exported,
                scope,
                depth,
                route,
                context,
                check,
            )?;
            let mut found = match declared {
                Some(found) => found,
                None => self.binding(
                    current,
                    &path[index],
                    exported,
                    Some(scope),
                    depth,
                    if index + 1 == path.len() {
                        need
                    } else {
                        Need::Type
                    },
                    route,
                    context,
                    check,
                )?,
            };
            if lexical
                && current != self.scopes[current].module
                && found
                    .names
                    .values()
                    .all(|b| b.candidates.is_empty() && !b.unknown)
                && !found.unknown_set
                && let Some(parent) = self.scopes[current].parent
            {
                current = parent;
                continue;
            }
            // An unbound first segment can name a workspace member crate the importing crate
            // depends on (#772); local names shadow it, as in the extern prelude.
            if lexical
                && index == 0
                && !found.unknown_set
                && found
                    .names
                    .values()
                    .all(|b| b.candidates.is_empty() && !b.unknown)
                && let Some(library) = self
                    .externs
                    .get(&crate_root)
                    .and_then(|externs| externs.get(&path[0]))
                    .copied()
            {
                // Under edition 2015 the root's own binding of the name answers instead.
                let Some(library) =
                    library.filter(|_| reading != RootReading::Other || current == crate_root)
                else {
                    return Ok(Names {
                        unknown_set: true,
                        ..Names::default()
                    });
                };
                lexical = false;
                context.foreign = true;
                crate_root = library;
                current = library;
                index = 1;
                if index == path.len() {
                    return Ok(self.module_name(current, &path[0], depth));
                }
                continue;
            }
            // The 2018 reading found the first segment in a scope below the crate root, where
            // the 2015 one takes the root's binding.
            if lexical && reading != RootReading::Same && current != crate_root {
                return Ok(Names {
                    unknown_set: true,
                    ..Names::default()
                });
            }
            lexical = false;
            for bucket in found.names.values_mut() {
                for candidate in bucket.candidates.values_mut() {
                    candidate.proof.extend(proof.iter().copied());
                }
            }
            index += 1;
            if index == path.len() {
                if found
                    .names
                    .values()
                    .all(|b| b.candidates.is_empty() && !b.unknown)
                {
                    found.unknown_set = true;
                }
                return Ok(found);
            }
            let modules = found.names.get(&(TYPE, path[index - 1].clone()));
            let next = modules
                .filter(|b| !b.unknown && b.candidates.len() == 1)
                .and_then(|b| b.candidates.values().next());
            if found.unknown_set || next.and_then(|c| c.module).is_none() {
                // Only an enum's variant (#1200) goes on from a candidate that is no module.
                let enumeration = next.filter(|_| !found.unknown_set).cloned();
                return self.variant(enumeration.as_ref(), &path[index..], check);
            }
            let next = next.expect("proved module candidate");
            proof.extend(next.proof.iter().copied());
            depth = depth.max(next.follow);
            current = next.module.expect("proved module");
            // A proved binding (such as `use member::model as alias;`) can name a module of
            // another workspace member: the rest of the path continues in that crate, with
            // its foreign visibility.
            match self.root(current) {
                Some(root) if root == crate_root => {}
                Some(root) => {
                    crate_root = root;
                    context.foreign = self.root(scope) != Some(root);
                }
                None => {
                    return Ok(Names {
                        unknown_set: true,
                        ..Names::default()
                    });
                }
            }
        }
    }
    /// The module a path prefix names when the lookup of that same name in that same scope is
    /// already under way: `mod parse; pub use parse::parse;` asks for the prefix `parse`
    /// while binding `parse`. Only a module continues a path, and from edition 2018 a `use`
    /// path starts in its own scope, whose `mod` item is that module whatever the import
    /// under way binds, so the prefix is proved without the import. In edition 2015 the
    /// same `use` path starts at the crate root and can name another module. So only a
    /// single unconditional `mod`, in a scope read whole, of a crate whose manifest proves
    /// edition 2018 or later qualifies; for anything else `binding` answers the re-entry
    /// with unknown.
    #[allow(clippy::too_many_arguments)] // The lookup's captured context and route, as `binding`.
    fn declared_module(
        &mut self,
        scope: usize,
        rest: &[String],
        exported: bool,
        site: usize,
        depth: usize,
        route: &Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<Names>> {
        // A prefix has a segment after it; the last segment is always `binding`'s.
        let [name, _, ..] = rest else {
            return Ok(None);
        };
        if !route.contains(&(scope, name.clone())) {
            return Ok(None);
        }
        self.step(check)?;
        let key = (TYPE, name.clone());
        let declaring = &self.scopes[scope];
        let Some([binding]) = declaring.explicit.get(&key).map(Vec::as_slice) else {
            return Ok(None);
        };
        let restricted = binding.restricted.clone();
        if exported
            && let Some(path) = &restricted
            && !self.restriction_admits(scope, path, Some(site), check)?
        {
            return Ok(None);
        }
        let declaring = &self.scopes[scope];
        let binding = &declaring.explicit[&key][0];
        if declaring.cut
            || binding.uncertain
            || (exported && !binding.visible(context))
            || !self
                .root(scope)
                .is_some_and(|root| self.uniform.contains(&root))
        {
            return Ok(None);
        }
        let Some(mut candidate) = binding.candidate.clone().filter(|c| c.module.is_some()) else {
            return Ok(None);
        };
        candidate.follow = candidate.follow.max(depth);
        candidate.proof.insert(declaring.document);
        // The answer depends on the route, as a refused re-entry does: no export set
        // computed around it is cached.
        self.charge(self.execution.export_traces.len(), check)?;
        for trace in &mut self.execution.export_traces {
            trace.consulted.insert((scope, name.clone()));
            trace.cycle = true;
        }
        let mut names = Names::default();
        names
            .names
            .entry(key)
            .or_default()
            .candidates
            .insert(candidate.declaration.clone(), candidate);
        Ok(Some(names))
    }
    /// The variants an enum item spells (#1200). An enum body holds no macro call, and an
    /// attribute macro cannot apply to a variant, so its text lists every variant there is;
    /// only `cfg` and `cfg_attr` can leave one out. A variant is certain only when every
    /// attribute on it is a known inert one (`inert_variant_attribute`), so no spelling of
    /// a conditional (`#[cfg /* .. */ (..)]`, `#[r#cfg(..)]`) proves it. A variant written
    /// twice, or in a body the parser could not read, is not certain.
    fn record_variants(
        &mut self,
        doc: &DocumentInput,
        document: usize,
        item: Node<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let Some(body) = item.child_by_field_name("body") else {
            return Ok(());
        };
        let readable = !body.has_error();
        let mut variants = BTreeMap::new();
        let mut conditional = false;
        let mut cursor = body.walk();
        for child in body.named_children(&mut cursor) {
            self.step(check)?;
            match child.kind() {
                // Any attribute but a known inert one could be a `cfg`, however spelled.
                "attribute_item" => conditional |= !inert_variant_attribute(doc, child),
                "enum_variant" => {
                    if let Some(name) = child.child_by_field_name("name") {
                        let braced = child
                            .child_by_field_name("body")
                            .is_some_and(|b| b.kind() == "field_declaration_list");
                        variants
                            .entry(plain_name(doc, name))
                            .and_modify(|v: &mut Variant| v.certain = false)
                            .or_insert(Variant {
                                certain: readable && !conditional,
                                braced,
                            });
                    }
                    conditional = false;
                }
                _ => {}
            }
        }
        self.variants
            .insert((document, item.start_byte(), item.end_byte()), variants);
        Ok(())
    }
    /// `Enum::Variant`: the names of the variant, which lives in the enum's own declaration,
    /// when `enumeration` is the one proved candidate before `rest`, an enum, and `rest` is
    /// one variant its body certainly spells (#1200). A variant is found before any
    /// associated item of the same name, so no `impl` or trait can take its place. A braced
    /// variant (`V { x: u8 }`) has no value constructor: it binds only the type namespace,
    /// as a braced struct does, so a value path `Enum::V` can name an associated item `V`
    /// and is not proved here. Anything
    /// else (an inherent or trait item, a type alias, a conditional variant, a path that
    /// goes on past the variant) is an unknown set.
    fn variant(
        &mut self,
        enumeration: Option<&Candidate>,
        rest: &[String],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        self.step(check)?;
        let unknown = Names {
            unknown_set: true,
            ..Names::default()
        };
        let (Some(enumeration), [name]) = (enumeration, rest) else {
            return Ok(unknown);
        };
        let declaration = &enumeration.declaration;
        let Some(&Variant {
            certain: true,
            braced,
        }) = self
            .variants
            .get(&(declaration.document, declaration.start, declaration.end))
            .and_then(|variants| variants.get(name))
        else {
            return Ok(unknown);
        };
        let mut names = Names::default();
        let namespaces: &[u8] = if braced { &[TYPE] } else { &[TYPE, VALUE] };
        for &namespace in namespaces {
            names
                .names
                .entry((namespace, name.to_owned()))
                .or_default()
                .candidates
                .insert(declaration.clone(), enumeration.clone());
        }
        Ok(names)
    }
    /// A module prefix alone, useful as an expansion target, not a synthetic declaration.
    fn module_name(&self, module: usize, name: &str, depth: usize) -> Names {
        let mut names = Names::default();
        let document = self.scopes[module].document;
        let candidate = Candidate {
            declaration: self.file_declarations[&document].clone(),
            module: Some(module),
            follow: depth,
            proof: BTreeSet::from([document]),
        };
        names
            .names
            .entry((TYPE, name.to_owned()))
            .or_default()
            .candidates
            .insert(candidate.declaration.clone(), candidate);
        names
    }
    #[allow(clippy::too_many_arguments)] // Select a spelling without copying the full export set.
    #[allow(clippy::too_many_arguments)] // `expand` with no source wanted.
    fn expand(
        &mut self,
        scope: usize,
        import: &Import,
        depth: usize,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        spelling: Option<&str>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        let mut source = StarSource::default();
        self.expand_from(
            scope,
            import,
            depth,
            route,
            context,
            spelling,
            &mut source,
            check,
        )
    }
    /// [`Self::expand`], also giving what the glob's path names in `source` (#1717): what
    /// the glob's own resolution already reads, with no further work.
    #[allow(clippy::too_many_arguments)] // `expand`'s inputs and the source it reads.
    fn expand_from(
        &mut self,
        scope: usize,
        import: &Import,
        depth: usize,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        spelling: Option<&str>,
        source: &mut StarSource,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        self.step(check)?;
        if import.uncertain || import.global || depth > FOLLOW {
            if depth > FOLLOW {
                self.execution.follow_cuts += 1;
            }
            return Ok(Names {
                unknown_set: true,
                ..Names::default()
            });
        }
        if !self.may_name_module(&import.path, check)? {
            return Ok(Names {
                unknown_set: true,
                ..Names::default()
            });
        }
        // The glob's path resolves in its defining crate; the caller's context still filters
        // the names the target exports.
        let cuts = self.execution.follow_cuts;
        let target = self.path(
            scope,
            &import.path,
            true,
            depth,
            Need::Type,
            route,
            ResolveContext {
                foreign: false,
                ..context
            },
            check,
        )?;
        source.cut = self.execution.follow_cuts > cuts;
        let mut modules = Vec::new();
        let mut unknown = target.unknown_set;
        for ((namespace, _), bucket) in target.names {
            if namespace != TYPE {
                continue;
            }
            unknown |= bucket.unknown || bucket.candidates.len() != 1;
            for candidate in bucket.candidates.values() {
                if let Some(module) = candidate.module {
                    modules.push((module, candidate.proof.clone(), depth.max(candidate.follow)));
                } else {
                    unknown = true;
                }
            }
        }
        if modules.len() != 1 {
            return Ok(Names {
                unknown_set: true,
                ..Names::default()
            });
        }
        let (module, mut proof, depth) = modules.pop().expect("one module");
        source.module = Some((module, unknown));
        proof.insert(self.scopes[module].document);
        let exported = self.exports(module, depth, route, context, check)?;
        let mut result = self.copy_names(&exported, spelling, check)?;
        result.unknown_set |= unknown;
        for bucket in result.names.values_mut() {
            for candidate in bucket.candidates.values_mut() {
                self.charge(proof.len(), check)?;
                candidate.proof.extend(proof.iter().copied());
            }
        }
        Ok(result)
    }
    fn enter_route(
        &mut self,
        route: &mut Route,
        key: RouteKey,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.step(check)?;
        let inserted = route.insert(key.clone());
        self.charge(self.execution.export_traces.len(), check)?;
        for trace in &mut self.execution.export_traces {
            trace.consulted.insert(key.clone());
            trace.cycle |= !inserted;
        }
        Ok(inserted)
    }
    fn waived_star(
        &mut self,
        scope: usize,
        import: &Import,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if !context.waive_external || import.uncertain {
            return Ok(false);
        }
        if import.global {
            return Ok(matches!(
                self.global_package(
                    scope,
                    &import.path[0],
                    context.packages,
                    context.docs,
                    check,
                )?,
                Some(external::RustBinding::Package(_))
            ));
        }
        self.external_star(scope, import, context.packages, context.docs, check)
    }
    /// Whether the glob `import` of `scope` is over a path into an external package, as
    /// `external_target` reads it. No caller's route or depth changes the answer, so it is
    /// remembered (#2120), and a later read is charged a step.
    fn external_star(
        &mut self,
        scope: usize,
        import: &Import,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let key = (scope, import.start, import.end);
        if self.memos()
            && let Some(&(external, cut)) = self.execution.external_stars.get(&key)
        {
            self.step(check)?;
            self.execution.follow_cuts += usize::from(cut);
            return Ok(external);
        }
        let cuts = self.execution.follow_cuts;
        let external = self
            .external_target(
                scope,
                &import.path,
                packages,
                docs,
                Some((import.start, import.end)),
                false,
                check,
            )?
            .is_some();
        let cut = self.execution.follow_cuts > cuts;
        self.execution.external_stars.insert(key, (external, cut));
        Ok(external)
    }
    /// Whether the glob path `path` could name a module of the checkout (#2120): its first
    /// segment is one of [`Self::possible_modules`]. No lookup finds a module for any other,
    /// however many globs it goes through.
    fn may_name_module(
        &mut self,
        path: &[String],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if !self.memos() {
            return Ok(true);
        }
        self.step(check)?;
        if self.execution.module_names.is_none() {
            self.execution.module_names = Some(self.possible_modules(check)?);
        }
        let names = self.execution.module_names.as_ref();
        Ok(path
            .first()
            .is_some_and(|first| names.is_some_and(|names| names.contains(first))))
    }
    /// The names that could name a module, whatever the scope: the keywords, every module and
    /// workspace member's library, and what a named import binds if each segment of its path
    /// is such a name, as a path that ends in a module goes through modules only.
    fn possible_modules(
        &mut self,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<BTreeSet<String>> {
        let mut names = BTreeSet::from(["crate", "self", "super"].map(str::to_owned));
        let count = self.externs.values().map(BTreeMap::len).sum();
        self.charge(count, check)?;
        names.extend(self.externs.values().flat_map(BTreeMap::keys).cloned());
        // The name each import binds, with the number of its segments not yet among `names`,
        // and the imports that wait for a name, once per segment.
        let mut imports: Vec<(String, usize)> = Vec::new();
        let mut waiting: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for scope in 0..self.scopes.len() {
            self.step(check)?;
            let at = &self.scopes[scope];
            let items = at.explicit.values().map(Vec::len).sum::<usize>();
            let segments = at.imports.all.iter().map(|i| 1 + i.path.len());
            let count = items + segments.sum::<usize>();
            self.charge(count, check)?;
            let at = &self.catalog.scopes[scope];
            let module = |b: &Binding| b.candidate.as_ref().is_some_and(|c| c.module.is_some());
            let modules = at.explicit.iter().filter(|(_, b)| b.iter().any(module));
            names.extend(modules.map(|((_, name), _)| name.clone()));
            for import in &at.imports.all {
                if let Some(name) = import.binding_name() {
                    for segment in &import.path {
                        let waits = waiting.entry(segment.clone()).or_default();
                        waits.push(imports.len());
                    }
                    imports.push((name.to_owned(), import.path.len()));
                }
            }
        }
        let mut found: Vec<String> = names.iter().cloned().collect();
        while let Some(name) = found.pop() {
            for index in waiting.remove(&name).unwrap_or_default() {
                let (binds, left) = &mut imports[index];
                *left -= 1;
                if *left == 0 && names.insert(binds.clone()) {
                    found.push(binds.clone());
                }
            }
        }
        Ok(names)
    }
    fn copy_names(
        &mut self,
        names: &Names,
        spelling: Option<&str>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        let mut copied = Names {
            names: BTreeMap::new(),
            unknown_set: names.unknown_set,
        };
        if let Some(spelling) = spelling {
            for namespace in [TYPE, VALUE] {
                self.step(check)?;
                let key = (namespace, spelling.to_owned());
                if let Some(bucket) = names.names.get(&key) {
                    self.copy_bucket(&mut copied, key, bucket, check)?;
                }
            }
        } else {
            for (key, bucket) in &names.names {
                self.step(check)?;
                self.copy_bucket(&mut copied, key.clone(), bucket, check)?;
            }
        }
        Ok(copied)
    }
    fn copy_bucket(
        &mut self,
        into: &mut Names,
        key: Name,
        bucket: &Bucket,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.step(check)?;
        for candidate in bucket.candidates.values() {
            self.step(check)?;
            self.charge(candidate.proof.len(), check)?;
        }
        into.names.insert(key, bucket.clone());
        Ok(())
    }
    fn exports(
        &mut self,
        module: usize,
        depth: usize,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<std::sync::Arc<Names>> {
        self.step(check)?;
        if depth > FOLLOW {
            self.execution.follow_cuts += 1;
            return Ok(std::sync::Arc::new(Names {
                unknown_set: true,
                ..Names::default()
            }));
        }
        // Depth and waiver mode affect unknown sets. Cached computations are valid only
        // when none of their consulted route keys is already visiting in this caller.
        let key = (module, depth, context.waive_external, context.foreign);
        if let Some(memo) = self.execution.export_memo.get(&key).cloned() {
            self.charge(memo.consulted.len(), check)?;
            if memo.consulted.is_disjoint(route) {
                self.execution.follow_cuts += usize::from(memo.cut);
                for consulted in &memo.consulted {
                    self.charge(self.execution.export_traces.len(), check)?;
                    for trace in &mut self.execution.export_traces {
                        trace.consulted.insert(consulted.clone());
                    }
                }
                return Ok(memo.names.clone());
            }
        }
        self.execution.export_traces.push(ExportTrace::default());
        let cuts = self.execution.follow_cuts;
        let route_key = (module, "*".to_owned());
        let already_visiting = route.contains(&route_key);
        let resolved = (|| {
            if !self.enter_route(route, route_key.clone(), check)? {
                return Ok(Names {
                    unknown_set: true,
                    ..Names::default()
                });
            }
            self.compute_exports(module, depth, route, context, check)
        })();
        // Only remove our own insertion; a rejected insertion belongs to the caller.
        let trace = self.execution.export_traces.pop().expect("export trace");
        if !already_visiting {
            route.remove(&route_key);
        }
        let names = std::sync::Arc::new(resolved?);
        if !trace.cycle {
            self.charge(trace.consulted.len(), check)?;
            self.execution.export_memo.insert(
                key,
                std::sync::Arc::new(ExportMemo {
                    names: names.clone(),
                    consulted: trace.consulted,
                    cut: self.execution.follow_cuts > cuts,
                }),
            );
        }
        Ok(names)
    }
    fn compute_exports(
        &mut self,
        module: usize,
        depth: usize,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        self.step(check)?;
        let mut spellings = BTreeSet::new();
        self.charge(self.scopes[module].explicit.len(), check)?;
        let keys: Vec<_> = self.scopes[module].explicit.keys().cloned().collect();
        for key in keys {
            self.step(check)?;
            let count = self.scopes[module].explicit[&key].len();
            self.charge(count, check)?;
            if self.scopes[module].explicit[&key]
                .iter()
                .any(|b| b.visible(context))
            {
                spellings.insert(key.1);
            }
        }
        let imports = self.scope_imports(module, check)?;
        let mut result = Names {
            unknown_set: self.scopes[module].opaque,
            ..Names::default()
        };
        for import in imports.iter().filter(|i| i.visible(context)) {
            self.step(check)?;
            if import.star {
                if self.waived_star(module, import, context, check)? {
                    continue;
                }
                let expanded =
                    self.expand(module, import, depth + 1, route, context, None, check)?;
                result.unknown_set |= expanded.unknown_set;
                self.charge(expanded.names.len(), check)?;
                spellings.extend(expanded.names.into_keys().map(|(_, name)| name));
            } else if let Some(name) = import.binding_name() {
                spellings.insert(name.to_owned());
            }
        }
        for name in spellings {
            self.step(check)?;
            let resolved = self.binding(
                module,
                &name,
                true,
                None,
                depth,
                Need::All,
                route,
                context,
                check,
            )?;
            result.unknown_set |= resolved.unknown_set;
            for (key, bucket) in resolved.names {
                result.names.insert(key, bucket);
            }
        }
        Ok(result)
    }
    /// The dependency the first segment of `path` names from `scope`, when no nearer scope
    /// binds it. A glob whose exports are unknown could bind it; for external attribution
    /// such a glob over a declared dependency is waived. `strict` waives nothing: a known
    /// attribute macro's proof must rule out every glob, since a dependency's glob can
    /// export a module of the same name that shadows the extern prelude.
    #[allow(clippy::too_many_arguments)] // The lookup's scope, path, waiver and captured context.
    fn external_target(
        &mut self,
        scope: usize,
        path: &[String],
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        excluding: Option<(usize, usize)>,
        strict: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<external::ExternalPackage>> {
        Ok(
            match self.external_binding(scope, path, packages, docs, excluding, strict, check)? {
                Some(external::RustBinding::Package(package)) => Some(package),
                Some(external::RustBinding::Conflict) | None => None,
            },
        )
    }
    /// What the first segment of `path` binds in the extern prelude from `scope`, as
    /// `external_target` reads it: a package, or a name its crate's manifest binds to two
    /// identities (#1265).
    #[allow(clippy::too_many_arguments)] // As `external_target`.
    fn external_binding(
        &mut self,
        scope: usize,
        path: &[String],
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        excluding: Option<(usize, usize)>,
        strict: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<external::RustBinding>> {
        self.step(check)?;
        let Some(first) = path.first() else {
            return Ok(None);
        };
        if matches!(first.as_str(), "crate" | "self" | "super") || self.root(scope).is_none() {
            return Ok(None);
        }
        // `excluding` is the import whose path this is: a `use` path, which edition 2015
        // starts at the crate root (#1166). The walk below reads the scopes of its module,
        // which in the root module include the root's own.
        if excluding.is_some()
            && self.root(scope) != Some(self.scopes[scope].module)
            && self.root_reading(scope, first, check)? == RootReading::Other
        {
            return Ok(None);
        }
        if self.prelude_blocked(scope, first, packages, docs, excluding, strict, check)? {
            return Ok(None);
        }
        Ok(self.prelude_binding(scope, first, packages, docs))
    }
    /// Whether a scope from `scope` up to its module binds `first`, or could, before the
    /// extern prelude, as `external_target` reads it. A walk with no import excluded reads
    /// the same scopes from each scope it passes, so its verdict is remembered for every one
    /// of them (#1210) and a later walk stops at the first it reaches. The verdict is
    /// recorded only once the walk that found it was charged; a hit is charged its step.
    #[allow(clippy::too_many_arguments)] // As `external_target`.
    fn prelude_blocked(
        &mut self,
        scope: usize,
        first: &str,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        excluding: Option<(usize, usize)>,
        strict: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let remember = excluding.is_none() && self.memos();
        let mut visited = Vec::new();
        let mut current = Some(scope);
        let blocked = loop {
            let Some(at) = current else {
                break false;
            };
            self.step(check)?;
            if remember {
                if let Some(&blocked) =
                    self.execution
                        .prelude_memo
                        .get(&(at, first.to_owned(), strict))
                {
                    break blocked;
                }
                visited.push(at);
            }
            let excluded = excluding.filter(|_| at == scope);
            if self.blocks_prelude(at, first, packages, docs, excluded, strict, check)? {
                break true;
            }
            current = if at == self.scopes[at].module {
                None
            } else {
                self.scopes[at].parent
            };
        };
        for at in visited {
            self.execution
                .prelude_memo
                .insert((at, first.to_owned(), strict), blocked);
        }
        Ok(blocked)
    }
    /// Whether scope `at` itself binds `first`, or could: by an item, a named import other
    /// than `excluded`, or a glob that offers it or, unless waived, exports unknown names.
    #[allow(clippy::too_many_arguments)] // As `external_target`.
    fn blocks_prelude(
        &mut self,
        at: usize,
        first: &str,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        excluded: Option<(usize, usize)>,
        strict: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if self.scopes[at].opaque
            || self.scopes[at]
                .explicit
                .contains_key(&(TYPE, first.to_owned()))
        {
            return Ok(true);
        }
        let imports = self.scope_imports(at, check)?;
        for import in imports {
            self.step(check)?;
            if excluded == Some((import.start, import.end)) {
                continue;
            }
            if !import.star && import.binding_name() == Some(first) {
                return Ok(true);
            }
            if import.star {
                let expanded = self.expand(
                    at,
                    &import,
                    1,
                    &mut BTreeSet::new(),
                    ResolveContext {
                        packages,
                        docs,
                        waive_external: false,
                        foreign: false,
                    },
                    Some(first),
                    check,
                )?;
                if expanded
                    .names
                    .get(&(TYPE, first.to_owned()))
                    .is_some_and(|b| b.unknown || !b.candidates.is_empty())
                {
                    return Ok(true);
                }
                if expanded.unknown_set {
                    if strict {
                        return Ok(true);
                    }
                    let Some(name) = import.path.first().filter(|_| !import.uncertain) else {
                        return Ok(true);
                    };
                    let declared_external = if import.global {
                        matches!(
                            self.global_package(at, name, packages, docs, check)?,
                            Some(external::RustBinding::Package(_))
                        )
                    } else {
                        // The outer `use` can start at the crate root in edition 2015.
                        // Proving a lexical alias's own target doesn't settle that reading.
                        if self.root_reading(at, name, check)? == RootReading::Other {
                            return Ok(true);
                        }
                        let explicit = |name: &String| {
                            self.scopes[at].explicit.contains_key(&(TYPE, name.clone()))
                        };
                        // #1569: the extern prelude as elected, so a cross-workspace library
                        // shadows the implicit standard-library name it takes.
                        let package = |name: &String| {
                            !explicit(name)
                                && matches!(
                                    self.prelude_binding(at, name, packages, docs),
                                    Some(external::RustBinding::Package(_))
                                )
                        };
                        // #1270: follow at most one named import in this scope. An absolute
                        // alias must obey the same root rule as an absolute glob.
                        let alias = {
                            let mut named = self.scopes[at].imports.named(name);
                            match (named.next(), named.next()) {
                                (Some(alias), None) => Some(alias),
                                _ => None,
                            }
                        };
                        match alias {
                            Some(alias) if alias.global => {
                                let first = alias
                                    .path
                                    .first()
                                    .filter(|_| !explicit(name) && !alias.uncertain && !alias.star)
                                    .cloned();
                                match first {
                                    Some(first) => matches!(
                                        self.global_package(at, &first, packages, docs, check)?,
                                        Some(external::RustBinding::Package(_))
                                    ),
                                    None => false,
                                }
                            }
                            alias => {
                                package(name)
                                    || alias.is_some_and(|alias| {
                                        !alias.uncertain
                                            && !alias.star
                                            && alias.path.first().is_some_and(package)
                                    })
                            }
                        }
                    };
                    if !declared_external {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    /// Removes from a private glob's `names` those its scope never spells, and says whether it
    /// removed any (#986). A use is an identifier anywhere in the scope outside the glob,
    /// macro arguments and nested items included, so a shadowed or unrelated identifier of the
    /// same spelling still counts. Syntax the walk cannot read proves no name unused.
    fn drop_unused(
        &mut self,
        doc: &DocumentInput,
        syntax: SiteSyntax<'_>,
        scope: usize,
        import: &Import,
        names: &mut Names,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.step(check)?;
        if names.names.is_empty() {
            return Ok(false);
        }
        let lazy;
        let syntax = match syntax {
            SiteSyntax::Lazy(source) => {
                lazy = source.tree(check)?;
                SiteSyntax::Tree(lazy)
            }
            syntax => syntax,
        };
        let outcome = match syntax {
            SiteSyntax::Lazy(_) => unreachable!("lazy syntax was parsed"),
            SiteSyntax::Tree(tree) => {
                let outcome = self.unseen(doc, tree, scope, import, names, check)?;
                self.execution.glob = Some(GlobUse {
                    names: names.names.len(),
                    digest: names.digest(),
                    outcome: outcome.clone(),
                });
                outcome
            }
            SiteSyntax::Recorded(recorded) => {
                let recorded = recorded.context("incremental glob without its syntax")?;
                ensure!(
                    recorded.names == names.names.len() && recorded.digest == names.digest(),
                    "incremental glob names changed"
                );
                if !matches!(recorded.outcome, GlobOutcome::NoRoot | GlobOutcome::Error) {
                    self.charge(names.names.len(), check)?;
                }
                self.execution.glob = Some(recorded.clone());
                recorded.outcome.clone()
            }
        };
        let GlobOutcome::Unseen(unseen) = outcome else {
            return Ok(false);
        };
        let plain = |name: &str| name.strip_prefix("r#").unwrap_or(name).to_owned();
        names
            .names
            .retain(|(_, name), _| unseen.binary_search(&plain(name)).is_err());
        Ok(!unseen.is_empty())
    }
    /// Which of a private glob's names its scope never spells (#986), read in the tree.
    fn unseen(
        &mut self,
        doc: &DocumentInput,
        tree: &Tree,
        scope: usize,
        import: &Import,
        names: &Names,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<GlobOutcome> {
        let (start, end) = (self.scopes[scope].start, self.scopes[scope].end);
        let Some(root) = tree.root_node().descendant_for_byte_range(start, end) else {
            return Ok(GlobOutcome::NoRoot);
        };
        if root.has_error() {
            return Ok(GlobOutcome::Error);
        }
        self.charge(names.names.len(), check)?;
        // `r#name` and `name` are one identifier, whichever side spells the prefix.
        let plain = |name: &str| name.strip_prefix("r#").unwrap_or(name).to_owned();
        let mut unseen: BTreeSet<String> =
            names.names.keys().map(|(_, name)| plain(name)).collect();
        let mut stack = vec![(root, 0)];
        let mut visits = 0;
        while let Some((node, depth)) = stack.pop() {
            if unseen.is_empty() {
                return Ok(GlobOutcome::Unseen(Vec::new()));
            }
            check()?;
            visits += 1;
            if visits > VISITS || depth > DEPTH {
                return Ok(GlobOutcome::Bounded);
            }
            if node.start_byte() == import.start && node.end_byte() == import.end {
                continue;
            }
            if matches!(
                node.kind(),
                "identifier" | "type_identifier" | "shorthand_field_identifier"
            ) {
                unseen.remove(&plain(text(doc, node)));
                continue;
            }
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                stack.push((child, depth + 1));
            }
        }
        Ok(GlobOutcome::Unseen(unseen.into_iter().collect()))
    }
    #[allow(clippy::too_many_arguments)] // Captured inputs and the site's own syntax stay explicit.
    pub(super) fn resolve(
        &mut self,
        document: usize,
        site: &RawSite,
        packages: &external::RustPackages,
        external_packages: &mut BTreeMap<external::ExternalIdentity, external::ExternalPackage>,
        docs: &[&DocumentInput],
        syntax: SiteSyntax<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<SiteResolution> {
        self.execution.glob = None;
        self.step(check)?;
        let Some(scope) = self.scope_at(document, site.start, site.end, check)? else {
            return Ok(SiteResolution::unknown("rust_scope_unproved"));
        };
        if self.root(scope).is_none() {
            // A refused nested workspace root adds nothing; the reason makes that visible.
            return Ok(SiteResolution::unknown(
                if self.refused.contains(&document) {
                    "rust_nested_workspace_overlap"
                } else {
                    "rust_module_ownership_unproved"
                },
            ));
        }
        let import = self.find_import_at(scope, site, check)?;
        // A leading `::` (#1270) names a crate of the extern prelude, never a local name.
        let (path, global) = match &import {
            Some(import) => (Some(import.path.clone()), import.global),
            None => match site.spelling.trim_start().strip_prefix("::") {
                Some(rest) => (parts(rest), true),
                None => (parts(&site.spelling), false),
            },
        };
        let excluding = import.as_ref().map(|i| (i.start, i.end));
        let star = import.as_ref().is_some_and(|i| i.star);
        let mut reason = None;
        if let Some(path) = &path
            && !import.as_ref().is_some_and(|i| i.uncertain)
        {
            let found = if global {
                self.global_package(scope, &path[0], packages, docs, check)?
                    .map(|binding| ExternalPath::of(binding, path))
            } else {
                self.external_path(scope, path, excluding, 0, packages, docs, check)?
            };
            match found {
                Some(ExternalPath::Package(package, segments)) => {
                    let item = ItemPath { segments, star };
                    return self.record_external(package, item, external_packages, check);
                }
                Some(ExternalPath::Conflict) => {
                    return Ok(SiteResolution::unknown("rust_dependency_conflict"));
                }
                Some(ExternalPath::Unknown(why)) => reason = Some(why),
                None => {}
            }
        }
        if global {
            return Ok(SiteResolution::unknown(
                reason.unwrap_or("rust_path_unsupported"),
            ));
        }
        let context = ResolveContext {
            packages,
            docs,
            waive_external: true,
            foreign: false,
        };
        let mut route = BTreeSet::new();
        let mut shadowed = false;
        let mut unused = false;
        let mut reexport = None;
        let mut glob = None;
        let names = if let Some(import) = &import {
            if import.uncertain {
                let mut result = SiteResolution::unknown("rust_conditional_export");
                if import.conditional {
                    let modules = self.conditional_glob_modules(scope, import, check)?;
                    result.glob_reexport = self.glob_site(scope, import, modules, check)?;
                }
                return Ok(result);
            }
            if import.star {
                let mut source = StarSource::default();
                let names = self.star_names(
                    document,
                    scope,
                    import,
                    syntax,
                    &mut route,
                    context,
                    &mut shadowed,
                    &mut unused,
                    &mut source,
                    check,
                )?;
                let resolution = match source {
                    StarSource {
                        module: Some((module, false)),
                        ..
                    } => GlobResolution::Modules(BTreeSet::from([module])),
                    StarSource { cut: true, .. } => GlobResolution::Bounded,
                    _ => GlobResolution::Unproved,
                };
                glob = self.glob_site(scope, import, resolution, check)?;
                names
            } else {
                let cuts = self.execution.follow_cuts;
                let mut names = self.path(
                    scope,
                    &import.path,
                    true,
                    1,
                    Need::All,
                    &mut route,
                    context,
                    check,
                )?;
                if import.module_only {
                    names.names.retain(|(namespace, _), _| *namespace == TYPE);
                }
                let cut = self.execution.follow_cuts > cuts;
                reexport = self.reexport_site(document, scope, import, &names, cut);
                names
            }
        } else {
            match &path {
                Some(path) => self.site_path(scope, path.clone(), &mut route, context, check)?,
                None => return Ok(SiteResolution::unknown("rust_path_unsupported")),
            }
        };
        let mut result = self.publish_names(site, &import, names, shadowed, unused, check)?;
        result.reexport = reexport;
        result.glob_reexport = glob;
        // #1270: a path the resolver could not settle may reach a package through a glob, a
        // macro's expansion or a re-export; it stays unknown, under that named reason.
        if result.targets.is_empty()
            && result.residual.is_some()
            && let Some(path) = &path
        {
            let reason = match reason {
                Some(reason) => Some(reason),
                None => self.unsettled_reason(scope, path, excluding, context, check)?,
            };
            if let Some(reason) = reason {
                result.residual = Some(reason);
            }
        }
        Ok(result)
    }
    /// The document of a module's own scope and the inline modules from its file down to it
    /// (#1712), so `<document path>::<those>::Name` is the key of its item `Name`. `None`
    /// for any other scope: a block, or an inline module some block holds, which no path
    /// reaches.
    fn module_key(&self, scope: usize) -> Option<(usize, Vec<String>)> {
        let document = self.scopes[scope].document;
        // A file's scope has its parent module's as its parent, so the walk stops there.
        let file = *self.files.get(&document)?;
        let mut suffix = Vec::new();
        let mut current = scope;
        while current != file {
            let here = &self.scopes[current];
            if here.module != current {
                return None;
            }
            // An inline module's directory is its parent's, then its own name.
            suffix.push(here.directory.rsplit('/').next()?.to_owned());
            current = here.parent?;
        }
        suffix.reverse();
        Some((document, suffix))
    }
    /// A module's `pub` or `pub(crate)` glob re-export (#1717): its module's key below its
    /// file, the names that module binds without a declaration of its own (its named
    /// imports, of any visibility, and bindings such as `extern crate`), which shadow any
    /// glob's, and the glob's source modules, as keys below their files. `None` for any
    /// other import, and for one outside a module's own scope. A module a macro call or a
    /// cut walk leaves open could bind any name, so its globs are unproved; so is a source
    /// in another crate.
    fn glob_site(
        &mut self,
        scope: usize,
        import: &Import,
        resolution: GlobResolution<usize>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<GlobSite>> {
        if !import.public || !import.star || import.global {
            return Ok(None);
        }
        let Some((_, suffix)) = self.module_key(scope) else {
            return Ok(None);
        };
        let here = &self.scopes[scope];
        let resolution = match resolution {
            // An open module's globs are not followed, whatever their source (#1717).
            _ if here.opaque || here.cut => GlobResolution::Unproved,
            GlobResolution::Modules(modules) => {
                let root = self.root(scope);
                let mut keys = BTreeSet::new();
                for module in modules {
                    self.step(check)?;
                    // `pub use self::*` names its own module: nothing to follow.
                    if module == self.scopes[scope].module {
                        continue;
                    }
                    match self.module_key(module) {
                        Some((document, suffix)) if self.root(module) == root => {
                            keys.insert((document, suffix.join("::")));
                        }
                        _ => {
                            keys.clear();
                            break;
                        }
                    }
                }
                if keys.is_empty() {
                    GlobResolution::Unproved
                } else {
                    GlobResolution::Modules(keys)
                }
            }
            GlobResolution::Bounded => GlobResolution::Bounded,
            GlobResolution::Unproved => GlobResolution::Unproved,
        };
        let mut named = BTreeSet::new();
        if !matches!(resolution, GlobResolution::Unproved) {
            let count = self.scopes[scope].imports.named.len() + self.scopes[scope].explicit.len();
            self.charge(count, check)?;
            let here = &self.scopes[scope];
            named.extend(here.imports.named.keys().cloned());
            named.extend(
                here.explicit
                    .iter()
                    .filter(|(_, bindings)| bindings.iter().any(|b| b.candidate.is_none()))
                    .map(|((_, name), _)| name.clone()),
            );
        }
        Ok(Some(GlobSite {
            suffix: suffix.join("::"),
            named,
            resolution,
        }))
    }
    /// The modules a `#[cfg(..)]`-gated glob's path names, each `cfg` variant one (#1717):
    /// the one place the resolver reads through `cfg`. The path is `self`, `super`, `crate`
    /// or, in a crate proved to be of edition 2018 or later, a name in the glob's own
    /// module, then names each of which every scope on the way binds in the type namespace
    /// only by linked `mod` items, whatever their `cfg` but with no other attribute that
    /// makes them uncertain, such as a `#[cfg_attr(..)]`: no named import of it, and no
    /// macro call or cut walk that could bind it.
    fn conditional_glob_modules(
        &mut self,
        scope: usize,
        import: &Import,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<GlobResolution<usize>> {
        let unproved = Ok(GlobResolution::Unproved);
        if !import.star || !import.public || import.global || import.path.is_empty() {
            return unproved;
        }
        let Some(root) = self.root(scope) else {
            return unproved;
        };
        let module = self.scopes[scope].module;
        let mut index = 1;
        let start = match import.path[0].as_str() {
            "crate" => root,
            "self" => module,
            "super" => {
                let mut current = module;
                index = 0;
                while import.path.get(index).is_some_and(|s| s == "super") {
                    self.step(check)?;
                    let Some(parent) = self.parent_module(current) else {
                        return unproved;
                    };
                    current = parent;
                    index += 1;
                }
                current
            }
            _ if self.uniform.contains(&root) => {
                index = 0;
                module
            }
            _ => return unproved,
        };
        let mut current = BTreeSet::from([start]);
        for segment in &import.path[index..] {
            let mut next = BTreeSet::new();
            for &at in &current {
                self.step(check)?;
                let here = &self.scopes[at];
                if here.opaque || here.cut || here.imports.named(segment).next().is_some() {
                    return unproved;
                }
                let Some(bindings) = here.explicit.get(&(TYPE, segment.clone())) else {
                    return unproved;
                };
                // Only `cfg` may make the `mod` uncertain: a `#[cfg_attr(..)]` could give it
                // another file than the one it is linked to, so it is not reached.
                let modules: Vec<_> = bindings
                    .iter()
                    .map(|binding| {
                        (!binding.uncertain || binding.conditional)
                            .then(|| binding.candidate.as_ref().and_then(|c| c.module))
                            .flatten()
                    })
                    .collect();
                self.charge(modules.len(), check)?;
                for module in modules {
                    match module {
                        Some(module) => {
                            next.insert(module);
                        }
                        None => return unproved,
                    }
                }
            }
            current = next;
        }
        Ok(GlobResolution::Modules(current))
    }
    /// What a module's named `pub` or `pub(crate)` import re-exports (#1712), from the names
    /// its own path resolved to, `cut` when that walk stopped at [`FOLLOW`]. `None` for any
    /// other import, and for one outside a module's own scope: in a block, or in an inline
    /// module some block holds, no path reaches it. The key it spells below its file is the
    /// inline modules from the file down, then the name it binds (its alias, if any).
    fn reexport_site(
        &self,
        document: usize,
        scope: usize,
        import: &Import,
        names: &Names,
        cut: bool,
    ) -> Option<ReexportSite> {
        if !import.public || import.star || import.uncertain || import.global {
            return None;
        }
        let (own, mut suffix) = self.module_key(scope)?;
        if own != document {
            return None;
        }
        suffix.push(import.binding_name()?.to_owned());
        let unknown = names.unknown_set || names.names.values().any(|bucket| bucket.unknown);
        let resolution = if unknown {
            if cut {
                ReexportResolution::Bounded
            } else {
                ReexportResolution::Unproved
            }
        } else {
            let root = self.root(scope);
            let mut declarations = BTreeSet::new();
            let mut foreign = false;
            for candidate in names
                .names
                .values()
                .flat_map(|bucket| bucket.candidates.values())
            {
                let target = &candidate.declaration;
                foreign |= self
                    .files
                    .get(&target.document)
                    .and_then(|&file| self.root(file))
                    != root;
                declarations.insert((target.document, target.sid.clone()));
            }
            if foreign || declarations.is_empty() {
                ReexportResolution::Unproved
            } else {
                ReexportResolution::Proved(declarations)
            }
        };
        Some(ReexportSite {
            suffix: suffix.join("::"),
            alias: import.alias.is_some().then_some((import.start, import.end)),
            resolution,
        })
    }
    /// The package a path that starts with `::` names (#1270): its first segment read in the
    /// extern prelude alone, where no local name can take its place. Edition 2015 reads such
    /// a path from the crate root instead, so a crate not proved to be of edition 2018 or
    /// later needs its root to bind the name by nothing but an `extern crate` of that name,
    /// and to be read whole.
    fn global_package(
        &mut self,
        scope: usize,
        first: &str,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<external::RustBinding>> {
        self.step(check)?;
        let Some(root) = self.root(scope) else {
            return Ok(None);
        };
        if !self.uniform.contains(&root) {
            let at = &self.scopes[root];
            if at.cut
                || at.opaque
                || at
                    .explicit
                    .get(&(TYPE, first.to_owned()))
                    .is_some_and(|bindings| bindings.iter().any(|b| !b.own_crate))
                || at.imports.named(first).next().is_some()
                || at.imports.stars().next().is_some()
            {
                return Ok(None);
            }
        }
        Ok(self.prelude_binding(scope, first, packages, docs))
    }
    /// What the extern prelude binds as `first` for the crate of `scope`.
    fn prelude_binding(
        &self,
        scope: usize,
        first: &str,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
    ) -> Option<external::RustBinding> {
        let root = self.root(scope)?;
        if self
            .extern_conflicts
            .get(&root)
            .is_some_and(|names| names.contains(first))
        {
            return Some(external::RustBinding::Conflict);
        }
        let root_path = &docs[self.scopes[root].document].key.path;
        let source_set = &docs[self.scopes[scope].document].key.source_set_id;
        packages.binding(source_set, root_path, first).filter(|binding| {
            !matches!(binding, external::RustBinding::Package(package) if package.identity.standard_library)
                || !self.shadowed_stdlib.get(&root).is_some_and(|names| names.contains(first))
        })
    }
    /// What `path`, read from `scope`, reaches in an external package (#1270): directly
    /// through its first segment, as `external_binding` reads it, or through the one named
    /// import that binds its first segment in the nearest scope that binds it, from `scope`
    /// up to its module, whose own path is read the same way, for at most four imports in
    /// all. `excluding` is the import whose own path this is, `edges` the imports followed so
    /// far. A glob in a scope passed on the way that could bring in the first segment, or a
    /// scope a macro's expansion could bind it in, leaves a path that reaches a package
    /// unknown under that reason. `None` when the path reaches no package this way, such as
    /// a path into the checkout's own modules.
    #[allow(clippy::too_many_arguments)] // The lookup's scope, path and captured context.
    fn external_path(
        &mut self,
        scope: usize,
        path: &[String],
        excluding: Option<(usize, usize)>,
        edges: usize,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<ExternalPath>> {
        self.step(check)?;
        let Some(first) = path.first() else {
            return Ok(None);
        };
        if let Some(binding) =
            self.external_binding(scope, path, packages, docs, excluding, false, check)?
        {
            return Ok(Some(ExternalPath::of(binding, path)));
        }
        if matches!(first.as_str(), "crate" | "self" | "super") || self.root(scope).is_none() {
            return Ok(None);
        }
        // Edition 2015 reads a `use` path from the crate root: where the root binds the name
        // otherwise, the two readings can differ.
        if excluding.is_some()
            && self.root(scope) != Some(self.scopes[scope].module)
            && self.root_reading(scope, first, check)? == RootReading::Other
        {
            return Ok(None);
        }
        let Some(walk) = self.named_walk(scope, first, excluding, check)? else {
            return Ok(None);
        };
        let NamedWalk {
            at,
            named,
            macro_seen,
            passed,
        } = &walk;
        let (at, macro_seen) = (*at, *macro_seen);
        let [import] = named.as_slice() else {
            // No scope binds it by name: past a macro's scope, the extern prelude could name it,
            // which `external_binding` could not prove. Several named imports, or none, are
            // not read on.
            return Ok((named.is_empty()
                && macro_seen
                && self.prelude_binding(scope, first, packages, docs).is_some())
            .then_some(ExternalPath::Unknown(item_path::THROUGH_MACRO)));
        };
        if import.uncertain || edges >= FOLLOW {
            return Ok(None);
        }
        // A path into the checkout's own modules reaches no package this way.
        if import
            .path
            .first()
            .is_none_or(|first| matches!(first.as_str(), "crate" | "self" | "super"))
        {
            return Ok(None);
        }
        // A glob in a scope passed on the way binds before the import does.
        let mut glob_seen = false;
        for &passed in passed {
            let excluded = excluding.filter(|_| passed == scope);
            let stars: Vec<Import> = self.scopes[passed]
                .imports
                .stars()
                .filter(|import| excluded != Some((import.start, import.end)))
                .cloned()
                .collect();
            for star in stars {
                match self.glob_offers(passed, &star, first, edges, packages, docs, check)? {
                    GlobOffer::Nothing => {}
                    GlobOffer::Package => glob_seen = true,
                    GlobOffer::Other => return Ok(None),
                }
            }
        }
        // The import's own path reads the same for every path through it; the rest follows.
        let found = self
            .import_target(at, import, edges + 1, packages, docs, check)?
            .map(|found| match found {
                ExternalPath::Package(package, mut segments) => {
                    segments.extend_from_slice(&path[1..]);
                    ExternalPath::Package(package, segments)
                }
                other => other,
            });
        Ok(match found {
            Some(ExternalPath::Package(..)) if macro_seen => {
                Some(ExternalPath::Unknown(item_path::THROUGH_MACRO))
            }
            Some(ExternalPath::Package(..)) if glob_seen => {
                Some(ExternalPath::Unknown(item_path::THROUGH_GLOB))
            }
            found => found,
        })
    }
    /// The nearest scope, from `scope` up to its module, that binds `first` by an item or a
    /// named import (#1270), other than the import `excluding`: `None` for an item, which is
    /// the checkout's own, or a scope with something skipped; else the scope's named imports
    /// of it (none when no scope binds it by name), whether a scope on the way is opaque, and
    /// the scopes passed before it.
    fn named_walk(
        &mut self,
        scope: usize,
        first: &str,
        excluding: Option<(usize, usize)>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<NamedWalk>> {
        let mut macro_seen = false;
        let mut passed = Vec::new();
        let mut at = scope;
        loop {
            self.step(check)?;
            let current = &self.scopes[at];
            if current.cut || current.explicit.contains_key(&(TYPE, first.to_owned())) {
                return Ok(None);
            }
            macro_seen |= current.opaque;
            let excluded = excluding.filter(|_| at == scope);
            let named: Vec<Import> = current
                .imports
                .named(first)
                .filter(|import| excluded != Some((import.start, import.end)))
                .cloned()
                .collect();
            let parent = current.parent;
            let last = at == current.module || parent.is_none();
            if named.is_empty() {
                passed.push(at);
            }
            if !named.is_empty() || last {
                self.charge(named.len(), check)?;
                return Ok(Some(NamedWalk {
                    at,
                    named,
                    macro_seen,
                    passed,
                }));
            }
            at = parent.expect("a block has a parent");
        }
    }
    /// Whether the glob `import` of scope `at` could bring in `name` (#1270): a glob over a
    /// path into an external package could (its names are not known), a glob over a module of
    /// the checkout could when it exports the name or names it does not know.
    #[allow(clippy::too_many_arguments)] // The glob's scope and the lookup's captured context.
    fn glob_offers(
        &mut self,
        at: usize,
        import: &Import,
        name: &str,
        edges: usize,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<GlobOffer> {
        self.step(check)?;
        if import.uncertain {
            return Ok(GlobOffer::Other);
        }
        if self.glob_of_package(at, import, edges, packages, docs, check)? {
            return Ok(GlobOffer::Package);
        }
        let expanded = self.expand(
            at,
            import,
            1,
            &mut BTreeSet::new(),
            ResolveContext {
                packages,
                docs,
                waive_external: false,
                foreign: false,
            },
            Some(name),
            check,
        )?;
        let offered = expanded.unknown_set
            || expanded
                .names
                .get(&(TYPE, name.to_owned()))
                .is_some_and(|b| b.unknown || !b.candidates.is_empty());
        Ok(if offered {
            GlobOffer::Other
        } else {
            GlobOffer::Nothing
        })
    }
    /// Whether the glob `import` of scope `at` is over a path into an external package
    /// (#1270), read as `external_path` reads it.
    #[allow(clippy::too_many_arguments)] // The glob's scope and the lookup's captured context.
    fn glob_of_package(
        &mut self,
        at: usize,
        import: &Import,
        edges: usize,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        Ok(!import.uncertain
            && edges < FOLLOW
            && matches!(
                self.import_target(at, import, edges + 1, packages, docs, check)?,
                Some(ExternalPath::Package(..))
            ))
    }
    /// What the path of `import`, an import of scope `at`, reaches in an external package, as
    /// `external_path` reads it with `edges` imports followed (#1270). Every site that passes
    /// through the import reads the same answer, so it is remembered by the import and
    /// `edges`, and a later read is charged a step.
    #[allow(clippy::too_many_arguments)] // The import's scope and the lookup's captured context.
    fn import_target(
        &mut self,
        at: usize,
        import: &Import,
        edges: usize,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<ExternalPath>> {
        let key = (at, import.start, edges);
        if self.memos()
            && let Some(found) = self.execution.import_targets.get(&key).cloned()
        {
            self.step(check)?;
            return Ok(found);
        }
        let excluding = Some((import.start, import.end));
        let found = if import.global {
            self.global_package(at, &import.path[0], packages, docs, check)?
                .map(|binding| ExternalPath::of(binding, &import.path))
        } else {
            self.external_path(at, &import.path, excluding, edges, packages, docs, check)?
        };
        if self.memos() {
            self.execution.import_targets.insert(key, found.clone());
        }
        Ok(found)
    }
    /// Why a path the resolver could not settle stays unknown, when it may reach a package
    /// (#1270): a glob over a package's path in a scope of its lookup that binds the first
    /// segment by no item or named import (`use std::*; fs::read(..)`), or a path whose
    /// prefix names a module of the checkout that binds the next segment by an import of a
    /// package's path (a re-export, or a `crate::`, `self::` or `super::` path to an import).
    fn unsettled_reason(
        &mut self,
        scope: usize,
        path: &[String],
        excluding: Option<(usize, usize)>,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<&'static str>> {
        let ResolveContext { packages, docs, .. } = context;
        let first = &path[0];
        if !matches!(first.as_str(), "crate" | "self" | "super") {
            let mut at = scope;
            loop {
                self.step(check)?;
                let current = &self.scopes[at];
                let excluded = excluding.filter(|_| at == scope);
                if current.explicit.contains_key(&(TYPE, first.clone()))
                    || current
                        .imports
                        .named(first)
                        .any(|import| excluded != Some((import.start, import.end)))
                {
                    break;
                }
                let stars: Vec<Import> = current
                    .imports
                    .stars()
                    .filter(|import| excluded != Some((import.start, import.end)))
                    .cloned()
                    .collect();
                for import in stars {
                    if self.glob_of_package(at, &import, 0, packages, docs, check)? {
                        return Ok(Some(item_path::THROUGH_GLOB));
                    }
                }
                if at == self.scopes[at].module {
                    break;
                }
                match self.scopes[at].parent {
                    Some(parent) => at = parent,
                    None => break,
                }
            }
        }
        Ok(self
            .reexported(scope, path, excluding, 0, context, check)?
            .then_some(item_path::THROUGH_REEXPORT))
    }
    /// Whether a prefix of `path`, read from `scope`, names a module of the checkout that binds
    /// the next segment by an import of a package's path, through a `pub` glob over one, or by
    /// an import whose own path does so (#1270). A first segment bound by a named import is
    /// read through that import's path first. At most four imports are followed in all, and
    /// only a segment some module could re-export from a package is looked up.
    #[allow(clippy::too_many_arguments)] // The lookup's scope, path and captured context.
    fn reexported(
        &mut self,
        scope: usize,
        path: &[String],
        excluding: Option<(usize, usize)>,
        edges: usize,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.step(check)?;
        if path.len() < 2 || edges >= FOLLOW {
            return Ok(false);
        }
        if !matches!(path[0].as_str(), "crate" | "self" | "super")
            && let Some((at, import)) = self.named_binding(scope, &path[0], excluding, check)?
        {
            // Do not follow an absolute import into a checkout module. External paths
            // through this alias were already considered by `external_path`.
            if import.global {
                return Ok(false);
            }
            let mut full = import.path.clone();
            full.extend_from_slice(&path[1..]);
            let excluding = Some((import.start, import.end));
            return self.reexported(at, &full, excluding, edges + 1, context, check);
        }
        let ResolveContext { packages, docs, .. } = context;
        for end in 1..path.len() {
            // Only a segment some module could re-export from a package is looked up.
            if !self.may_reexport(&path[end], packages, docs, check)? {
                continue;
            }
            let mut route = BTreeSet::new();
            let import = excluding.is_some();
            let names = self.path(
                scope,
                &path[..end],
                import,
                1,
                Need::All,
                &mut route,
                context,
                check,
            )?;
            let module = names
                .names
                .get(&(TYPE, path[end - 1].clone()))
                .filter(|bucket| !names.unknown_set && !bucket.unknown)
                .filter(|bucket| bucket.candidates.len() == 1)
                .and_then(|bucket| bucket.candidates.values().next())
                .and_then(|candidate| candidate.module);
            let Some(module) = module else {
                continue;
            };
            let name = &path[end];
            let named: Vec<Import> = self.scopes[module]
                .imports
                .named(name)
                .filter(|import| !import.uncertain)
                .cloned()
                .collect();
            for found in &named {
                if found.global {
                    if self
                        .import_target(module, found, edges + 1, packages, docs, check)?
                        .is_some()
                    {
                        return Ok(true);
                    }
                    continue;
                }
                let mut full = found.path.clone();
                full.extend_from_slice(&path[end + 1..]);
                let excluding = Some((found.start, found.end));
                if self
                    .external_path(module, &full, excluding, edges + 1, packages, docs, check)?
                    .is_some()
                    || self.reexported(module, &full, excluding, edges + 1, context, check)?
                {
                    return Ok(true);
                }
            }
            if named.is_empty()
                && !self.scopes[module]
                    .explicit
                    .contains_key(&(TYPE, name.clone()))
            {
                let stars: Vec<Import> = self.scopes[module]
                    .imports
                    .stars()
                    .filter(|import| import.public)
                    .cloned()
                    .collect();
                for star in stars {
                    if self.glob_of_package(module, &star, edges, packages, docs, check)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    /// The one certain named import that binds `name` in the nearest scope, from `scope` up to
    /// its module, that binds it by an item or a named import, with that scope; `None` for an
    /// item, several imports, an uncertain one or a scope with something skipped.
    fn named_binding(
        &mut self,
        scope: usize,
        name: &str,
        excluding: Option<(usize, usize)>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<(usize, Import)>> {
        let mut at = scope;
        loop {
            self.step(check)?;
            let current = &self.scopes[at];
            if current.cut || current.explicit.contains_key(&(TYPE, name.to_owned())) {
                return Ok(None);
            }
            let excluded = excluding.filter(|_| at == scope);
            let mut named = current
                .imports
                .named(name)
                .filter(|import| excluded != Some((import.start, import.end)));
            match (named.next(), named.next()) {
                (None, _) => {}
                (Some(import), None) if !import.uncertain => return Ok(Some((at, import.clone()))),
                _ => return Ok(None),
            }
            if at == current.module {
                return Ok(None);
            }
            match current.parent {
                Some(parent) => at = parent,
                None => return Ok(None),
            }
        }
    }
    /// Whether some module could re-export `name` from a package (#1270), conservatively: a
    /// name some import binds whose path starts with a name its crate's extern prelude binds,
    /// or whose path spells a name already found, through aliases and re-exports of any
    /// length; or any name, once a `pub` glob's path starts with or spells such a name. Read
    /// from the catalog once per build: a worklist over the imports indexed by the names
    /// their paths spell, so each import and each found name is read once, each step charged.
    fn may_reexport(
        &mut self,
        name: &str,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        if self.execution.imported.is_none() {
            let imported = self.reexport_candidates(packages, docs, check)?;
            self.execution.imported = Some(imported);
        }
        let (names, public_glob) = self.execution.imported.as_ref().expect("computed");
        Ok(*public_glob || names.contains(name))
    }
    /// The names [`Self::may_reexport`] reads, and whether a `pub` glob makes every name one.
    fn reexport_candidates(
        &mut self,
        packages: &external::RustPackages,
        docs: &[&DocumentInput],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<(BTreeSet<String>, bool)> {
        // Each import that binds a name or is a `pub` glob: what it binds, whether it is such
        // a glob, and whether its path starts with a name the extern prelude binds.
        let mut imports: Vec<(Option<String>, bool, bool)> = Vec::new();
        // The imports that are no seed, by each distinct name their paths spell.
        let mut spelling: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for index in 0..self.catalog.scopes.len() {
            let count = self.catalog.scopes[index].imports.all.len();
            self.charge(count, check)?;
            for position in 0..count {
                let import = &self.catalog.scopes[index].imports.all[position];
                let Some(first) = import.path.first() else {
                    continue;
                };
                let bound = (!import.star)
                    .then(|| import.binding_name().map(str::to_owned))
                    .flatten();
                let glob = import.star && import.public;
                if bound.is_none() && !glob {
                    continue;
                }
                let seed = !matches!(first.as_str(), "crate" | "self" | "super")
                    && self.prelude_binding(index, first, packages, docs).is_some();
                let at = imports.len();
                if !seed {
                    let segments: BTreeSet<&String> = import.path.iter().collect();
                    for segment in segments {
                        spelling.entry(segment.clone()).or_default().push(at);
                    }
                }
                imports.push((bound, glob, seed));
            }
        }
        let mut names = BTreeSet::new();
        let mut public_glob = false;
        let mut done = vec![false; imports.len()];
        let mut queue = Vec::new();
        for (at, (bound, glob, seed)) in imports.iter().enumerate() {
            if !seed {
                continue;
            }
            self.step(check)?;
            done[at] = true;
            public_glob |= glob;
            if let Some(bound) = bound
                && names.insert(bound.clone())
            {
                queue.push(bound.clone());
            }
        }
        // A found name makes every import whose path spells it a candidate, once.
        while let Some(found) = queue.pop() {
            if public_glob {
                break;
            }
            for &at in spelling.get(&found).into_iter().flatten() {
                self.step(check)?;
                if std::mem::replace(&mut done[at], true) {
                    continue;
                }
                let (bound, glob, _) = &imports[at];
                public_glob |= glob;
                if let Some(bound) = bound
                    && names.insert(bound.clone())
                {
                    queue.push(bound.clone());
                }
            }
        }
        Ok((names, public_glob))
    }
    /// The names a site's own path reaches from `scope` (#1210). A block that cannot bind
    /// the first segment answers nothing there, so the lexical walk would climb past it: the
    /// answer is the one from the first scope that could bind it, the same for every site
    /// whose scope climbs there, and remembered by that scope and the path. It is recorded
    /// only once the walk that found it was charged; each read, the first included, is
    /// charged a step for each block climbed and its copy, as `copy_names` charges one.
    fn site_path(
        &mut self,
        scope: usize,
        path: Vec<String>,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        if !self.memos() {
            return self.path(scope, &path, false, 1, Need::All, route, context, check);
        }
        let mut start = scope;
        if let Some(first) = path.first() {
            while let Some(parent) = self.binds_nothing(start, first, route) {
                self.step(check)?;
                start = parent;
            }
        }
        let key = (start, path);
        let names = match self.execution.path_memo.get(&key).cloned() {
            Some(names) => names,
            None => {
                let names = self.path(start, &key.1, false, 1, Need::All, route, context, check)?;
                let names = std::sync::Arc::new(names);
                self.execution.path_memo.insert(key, names.clone());
                names
            }
        };
        self.step(check)?;
        self.copy_names(&names, None, check)
    }
    /// Whether the prelude and path memos are read: always.
    #[cfg(not(test))]
    fn memos(&self) -> bool {
        true
    }
    /// Whether the prelude and path memos are read: tests compare reads without them.
    #[cfg(test)]
    fn memos(&self) -> bool {
        self.execution.memos
    }
    /// The parent of block `scope` when the block cannot bind `name`: it declares nothing of
    /// that name in either namespace and imports nothing of it, has no glob, is read whole,
    /// and is not on the route. `binding` would find nothing there, and no export
    /// computation traces what it consults.
    fn binds_nothing(&self, scope: usize, name: &str, route: &Route) -> Option<usize> {
        let at = &self.scopes[scope];
        let key = |namespace| (namespace, name.to_owned());
        if scope == at.module
            || at.opaque
            || at.cut
            || !self.execution.export_traces.is_empty()
            || at.explicit.contains_key(&key(TYPE))
            || at.explicit.contains_key(&key(VALUE))
            || at.imports.named.contains_key(name)
            || !at.imports.stars.is_empty()
            || route.contains(&(scope, name.to_owned()))
        {
            return None;
        }
        at.parent
    }
    /// The import the site is, when its range is one of the scope's imports.
    fn find_import_at(
        &mut self,
        scope: usize,
        site: &RawSite,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<Import>> {
        let imports = self.scope_imports(scope, check)?;
        let mut import = None;
        for candidate in imports {
            self.step(check)?;
            if candidate.start == site.start && candidate.end == site.end {
                import = Some(candidate);
                break;
            }
        }
        Ok(import)
    }
    /// A site that reaches an external package: the package joins the read's packages, or its
    /// evidence joins the entry already there.
    fn record_external(
        &mut self,
        package: external::ExternalPackage,
        item: ItemPath,
        external_packages: &mut BTreeMap<external::ExternalIdentity, external::ExternalPackage>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<SiteResolution> {
        let identity = package.identity.clone();
        self.charge(package.evidence.len(), check)?;
        if let Some(existing) = external_packages.get_mut(&identity) {
            existing.evidence.extend(package.evidence);
            existing.evidence.sort();
            existing.evidence.dedup();
        } else {
            external_packages.insert(identity.clone(), package);
        }
        Ok(SiteResolution {
            targets: BTreeSet::from([Target::External(identity)]),
            item: Some(item),
            ..SiteResolution::default()
        })
    }
    /// The names a glob import brings into its scope: what it expands to, less the names a
    /// private glob's scope never spells and the names the scope binds explicitly, each
    /// marked by what the scope's other globs also offer. `route` is the site's, shared
    /// with every expansion and path walk; the two flags say why a name was dropped.
    #[allow(clippy::too_many_arguments)] // The site's syntax, route and flags stay the caller's.
    fn star_names(
        &mut self,
        document: usize,
        scope: usize,
        import: &Import,
        syntax: SiteSyntax<'_>,
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        shadowed: &mut bool,
        unused: &mut bool,
        source: &mut StarSource,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        let ResolveContext { docs, .. } = context;
        let mut own = self.expand_from(scope, import, 1, route, context, None, source, check)?;
        // A re-exporting glob passes every name on; a private one references only
        // the names its scope spells (#986).
        if !import.public {
            *unused = self.drop_unused(docs[document], syntax, scope, import, &mut own, check)?;
        }
        let others = self.scope_imports(scope, check)?;
        let competing = self.competing_star_names(scope, import, &others, route, context, check)?;
        self.charge(own.names.len(), check)?;
        let keys: Vec<_> = own.names.keys().cloned().collect();
        for key in keys {
            self.step(check)?;
            let explicit = self.name_is_explicit(scope, &key, &others, route, context, check)?;
            if explicit {
                own.names.remove(&key);
                *shadowed = true;
                continue;
            }
            let bucket = own.names.get_mut(&key).expect("existing name");
            bucket.unknown |= competing.unknown_set || self.scopes[scope].opaque;
            if let Some(other) = competing.names.get(&key) {
                self.merge_bucket(bucket, other.clone(), check)?;
            }
        }
        Ok(own)
    }
    /// What the scope's other globs offer, merged. A glob that reaches an external package
    /// offers nothing here.
    fn competing_star_names(
        &mut self,
        scope: usize,
        import: &Import,
        others: &[Import],
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Names> {
        let ResolveContext { packages, docs, .. } = context;
        let mut competing = Names::default();
        for other in others
            .iter()
            .filter(|i| i.star && (i.start != import.start || i.end != import.end))
        {
            if self.external_star(scope, other, packages, docs, check)? {
                continue;
            }
            let expanded = self.expand(scope, other, 1, route, context, None, check)?;
            competing.unknown_set |= expanded.unknown_set;
            for (key, bucket) in expanded.names {
                self.merge_bucket(competing.names.entry(key).or_default(), bucket, check)?;
            }
        }
        Ok(competing)
    }
    /// Whether the scope binds `key` itself, by a declaration or by a named import that
    /// resolves in the key's namespace or cannot be read.
    fn name_is_explicit(
        &mut self,
        scope: usize,
        key: &Name,
        others: &[Import],
        route: &mut Route,
        context: ResolveContext<'_, '_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let direct = self.scopes[scope].explicit.contains_key(key);
        let mut explicit_imports = Vec::new();
        for other in others {
            self.step(check)?;
            // `{self}` binds no value, so it hides none (#1959).
            let binds = !(other.module_only && key.0 == VALUE);
            if !other.star && binds && other.binding_name() == Some(key.1.as_str()) {
                self.step(check)?;
                explicit_imports.push(other.clone());
            }
        }
        let mut explicit = direct;
        for named in explicit_imports {
            let resolved = if named.uncertain {
                Names {
                    unknown_set: true,
                    ..Names::default()
                }
            } else {
                self.path(
                    scope,
                    &named.path,
                    true,
                    1,
                    Need::All,
                    route,
                    context,
                    check,
                )?
            };
            explicit |= resolved.unknown_set
                || resolved
                    .names
                    .keys()
                    .any(|(namespace, _)| *namespace == key.0);
        }
        Ok(explicit)
    }
    /// The site's resolution from the names found: the targets and proof of each name in the
    /// site's namespace, and the residual when the set is unknown, a name is ambiguous or
    /// nothing is left.
    fn publish_names(
        &mut self,
        site: &RawSite,
        import: &Option<Import>,
        mut names: Names,
        shadowed: bool,
        unused: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<SiteResolution> {
        let mut result = SiteResolution::default();
        if names.unknown_set {
            result.residual = Some("rust_export_name_set_unknown");
        }
        // #1959: an import of a `mod name;` leads to the module's own file.
        let module_import = import.as_ref().filter(|import| {
            !import.star
                && names
                    .names
                    .iter()
                    .any(|((namespace, _), bucket)| *namespace == TYPE && bucket.file_module)
        });
        if let Some(import) = module_import {
            let macro_named = !import.module_only
                && import.path.last().is_some_and(|name| {
                    self.shadows.rules.contains(name) || self.macro_aliases.contains(name)
                });
            if macro_named {
                result.residual = Some("rust_name_ambiguous");
            }
            // With nothing else of that name, evidence for an unproved module is for the
            // module, and counts as for any other import.
            result.per_name = macro_named
                || names.unknown_set
                || names.names.iter().any(|((namespace, _), bucket)| {
                    *namespace == VALUE && (bucket.unknown || !bucket.candidates.is_empty())
                });
        }
        for ((namespace, _), bucket) in std::mem::take(&mut names.names) {
            if site.namespace.is_some_and(|wanted| wanted != namespace) {
                continue;
            }
            self.step(check)?;
            if bucket.unknown || bucket.candidates.len() > 1 {
                result.residual = Some("rust_name_ambiguous");
                continue;
            }
            let file_module = module_import.is_some() && bucket.file_module;
            for candidate in bucket.candidates.into_values() {
                let mut target = candidate.declaration.document;
                if file_module {
                    // No captured file, or two, can be this module.
                    let Some(module) = candidate.module else {
                        result.residual = Some("rust_name_unproved");
                        continue;
                    };
                    target = self.scopes[module].document;
                    result.proof.insert(target);
                    result.per_name = true;
                }
                result.targets.insert(Target::Native(target));
                result.proof.extend(candidate.proof);
            }
        }
        if result.targets.is_empty() && result.residual.is_none() {
            result.residual = Some(if import.as_ref().is_some_and(|i| i.star) {
                if shadowed {
                    "rust_wildcard_fully_shadowed"
                } else if unused {
                    "rust_wildcard_unused"
                } else {
                    "rust_wildcard_empty"
                }
            } else {
                "rust_name_unproved"
            });
        }
        Ok(result)
    }
}
/// What a path reaches in an external package (#1270).
#[derive(Clone)]
enum ExternalPath {
    /// The package, and the path's segments below its root.
    Package(external::ExternalPackage, Vec<String>),
    /// The first segment is bound to two identities by its crate's manifest (#1265).
    Conflict,
    /// It may reach a package, but only through a glob or past a macro's expansion: never
    /// assumed to match a path or not.
    Unknown(&'static str),
}
impl ExternalPath {
    fn of(binding: external::RustBinding, path: &[String]) -> Self {
        match binding {
            external::RustBinding::Package(package) => Self::Package(package, path[1..].to_vec()),
            external::RustBinding::Conflict => Self::Conflict,
        }
    }
}
/// What [`RustResolver::named_walk`] finds (#1270).
struct NamedWalk {
    /// The scope it stopped at.
    at: usize,
    /// That scope's named imports of the name; none when no scope binds it by name.
    named: Vec<Import>,
    /// A scope on the way, that one included, is opaque.
    macro_seen: bool,
    /// The scopes passed before it, which bind the name by neither an item nor a named import.
    passed: Vec<usize>,
}
/// What a glob could bring into its scope as one name (#1270).
enum GlobOffer {
    /// Not that name: the glob is over a module of the checkout whose exports are known.
    Nothing,
    /// Anything: the glob is over a path into an external package.
    Package,
    /// That name, or names it does not know, from the checkout's own modules.
    Other,
}
/// One child of a scanned node, with what the attributes before it said about it. Data only:
/// each pass of `scan` destructures it into the names its statements use.
#[derive(Clone, Copy)]
struct Item<'a, 'tree> {
    doc: &'a DocumentInput,
    document: usize,
    scope: usize,
    child: Node<'tree>,
    item_uncertain: bool,
    /// The item is uncertain only through its own outer `#[cfg(..)]` attributes (#1717).
    item_conditional: bool,
    item_custom: bool,
}
/// What the attributes read so far say about the next item.
#[derive(Default)]
struct Pending {
    uncertain: bool,
    /// Something but an outer `#[cfg(..)]` made the item uncertain (#1717).
    unconditional: bool,
    custom_path: bool,
    /// The helper attributes that a derive written earlier on this item registers.
    helpers: BTreeSet<&'static str>,
    /// The known attribute macros on this item, in source order.
    known: Vec<KnownMacro>,
}
/// An attribute macro whose expansion binds no name the item's scope can see and changes
/// no path the item spells, once its path is proved to reach the macro's own package and
/// the item is one its expansion is read for (owner ruling 2026-11-17). `global` is a path
/// written with a leading `::`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KnownMacro {
    /// `#[tokio::main]`, `#[tokio::test]`, with any arguments. tokio-macros re-emits the
    /// function alone (`entry.rs` `into_tokens`), its original body kept as the
    /// initializer of `let body = async { .. };`, where `body` is not yet in scope; the
    /// runtime is built in a sibling block whose `use` the body cannot see. It lifts inner
    /// attributes of the body onto the function, so the body must have none.
    Tokio { test: bool, global: bool },
    /// `#[async_trait]` (`bare`, through an import) or `#[async_trait::async_trait]`, with
    /// any arguments, on a trait or trait impl. async-trait re-emits the item alone, each
    /// async method's body moved into `Box::pin(async move { .. })` after bindings that
    /// change no path the body spells: `__ret` (not yet in scope in the body), mixed-site
    /// `__argN` (invisible to it) and `let x = x;` (the same parameter under the same
    /// name). The one exception is `__self`, which takes the place of `self` and is visible
    /// to the body: so the item must not spell `__self`.
    AsyncTrait { bare: bool, global: bool },
}
/// One variant an enum body spells (#1200).
#[derive(Clone, Copy)]
struct Variant {
    /// No attribute on it but known inert ones, and spelled once in a readable body: it
    /// certainly exists.
    certain: bool,
    /// A braced (record) variant, which binds the type namespace only.
    braced: bool,
}
/// An item under known attribute macros, with the bindings it made, which the failed proof
/// of any of them leaves uncertain, as under an attribute this catalog does not read.
#[derive(Clone)]
struct MacroProof {
    scope: usize,
    macros: Vec<KnownMacro>,
    bindings: Vec<(Name, usize)>,
    failed: bool,
}
/// Where a statement macro's name must be proved to lead before its call is read as binding
/// nothing (#1210). Each source has its table of names below, an arm in `macro_source`, the
/// paths `statement_macro` accepts for it and an arm in `proves_statement_macro`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MacroSource {
    /// `STANDARD_LIBRARY_MACROS`, bare or under `std`, `core` or `alloc`.
    StandardLibrary,
    /// A dependency's statement macro (#1223), from `PACKAGE_MACROS`: the package's crate
    /// name, which `proves_package` proves, bare through an import or under that name.
    Package(&'static str),
}
/// The source whose macro a statement macro of this name would be, if any.
fn macro_source(name: &str) -> Option<MacroSource> {
    if STANDARD_LIBRARY_MACROS.contains(&name) {
        return Some(MacroSource::StandardLibrary);
    }
    PACKAGE_MACROS
        .iter()
        .find(|(_, names)| names.contains(&name))
        .map(|&(package, _)| MacroSource::Package(package))
}
/// Dependencies' statement macros (#1223, owner ruling 2026-11-19), by package: each
/// expands to an expression, or to an early `return`, and binds no name.
const PACKAGE_MACROS: &[(&str, &[&str])] = &[
    ("serde_json", &["json"]),
    ("rusqlite", &["params", "named_params"]),
    ("anyhow", &["anyhow", "bail", "ensure"]),
    ("tracing", &["trace", "debug", "info", "warn", "error"]),
];
/// The standard library's statement macros (#1210, owner ruling 2026-11-18): each expands
/// to an expression and binds no name, except `thread_local!`, which declares exactly the
/// statics it spells. `include!` is not one: its expansion is another file's items.
const STANDARD_LIBRARY_MACROS: &[&str] = &[
    "format",
    "format_args",
    "print",
    "println",
    "eprint",
    "eprintln",
    "write",
    "writeln",
    "vec",
    "matches",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "panic",
    "unreachable",
    "todo",
    "unimplemented",
    "concat",
    "stringify",
    "include_str",
    "include_bytes",
    "env",
    "option_env",
    "line",
    "column",
    "file",
    "module_path",
    "cfg",
    "dbg",
    "thread_local",
];
/// The macro calls below a statement.
enum MacroCalls {
    None,
    /// Statement macros only.
    Statement,
    /// Another macro, which could bind any name.
    Other,
}
/// What across the checkout could give a statement macro's bare name another meaning
/// (#1210).
#[derive(Clone, Default)]
struct MacroShadows {
    /// Every name a `macro_rules!` in a file's text could define.
    rules: BTreeSet<String>,
    /// A parsed `#[macro_use]` or `#![macro_use]`.
    macro_use: bool,
    /// A parsed inner attribute naming the `decl_macro` feature.
    decl_macro: bool,
    /// A Rust file whose text was not read, or a file with a parser error that spells
    /// either attribute: it could define anything.
    unread: bool,
}
impl MacroShadows {
    /// Whether any of these could give a statement macro's bare name another meaning.
    fn shadow(&self, name: &str) -> bool {
        self.unread || self.macro_use || self.decl_macro || self.rules.contains(name)
    }
}
/// A statement macro call held until its proof (#1210).
#[derive(Clone)]
struct StatementMacro {
    /// The scope the call stands in.
    scope: usize,
    /// The scope of the outermost expression statement holding the call, or `scope`.
    owner: usize,
    /// What the call's name must be proved to lead to.
    source: MacroSource,
    /// `[name]`, or the path written before it, as `[std, name]`.
    path: Vec<String>,
    /// Written with a leading `::`.
    global: bool,
    /// A bare name proved once: its proof reads nothing a failed proof changes.
    settled: bool,
    failed: bool,
}
/// The source, path and leading `::` of a statement macro call: a bare name of a source's
/// table, or a path that source accepts (for the standard library, the name under `std`,
/// `core` or `alloc`; for a package, under its crate name). A `thread_local!` must stand as a statement of a block or module,
/// where it declares its statics.
fn statement_macro(
    doc: &DocumentInput,
    call: Node<'_>,
) -> Option<(MacroSource, Vec<String>, bool)> {
    let spelled: String = text(doc, call.child_by_field_name("macro")?)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let global = spelled.starts_with("::");
    let path = parts(spelled.strip_prefix("::").unwrap_or(&spelled))?;
    let (name, prefix) = path.split_last()?;
    let source = macro_source(name)?;
    let accepted = match (source, prefix) {
        (_, []) => !global,
        (MacroSource::StandardLibrary, [first]) => {
            matches!(first.as_str(), "std" | "core" | "alloc")
        }
        (MacroSource::Package(package), [first]) => first == package,
        _ => false,
    };
    if !accepted {
        return None;
    }
    if name == "thread_local" {
        let holder = |node: Option<Node<'_>>| {
            node.is_some_and(|node| {
                matches!(node.kind(), "block" | "source_file" | "declaration_list")
            })
        };
        let parent = call.parent();
        let statement = holder(parent)
            || parent.is_some_and(|p| p.kind() == "expression_statement" && holder(p.parent()));
        if !statement {
            return None;
        }
    }
    Some((source, path, global))
}
/// The whitespace and comments read between `macro_rules`, `!` and the name of one
/// definition (#1210). A longer run is not followed: the definition could take any name.
const RULES_TRIVIA: usize = 128;
/// The bytes one file's scan may read beyond the length of its text, before a run longer than
/// `RULES_TRIVIA` ends it (#1959).
const RULES_EXTRA: usize = 64 * RULES_TRIVIA;
/// What one file's text says about its `macro_rules!` definitions (#1210).
#[derive(Default, Debug, PartialEq, Eq)]
struct RulesText {
    /// Every name a definition could take.
    names: BTreeSet<String>,
    /// The work read: a step for each `macro_rules`, and each byte of trivia and name after
    /// one.
    read: usize,
    /// A definition's trivia ran past `RULES_TRIVIA`, so it could take any name.
    unbounded: bool,
}
/// Every name a `macro_rules!` definition in `text` could take: an identifier, `r#` removed,
/// after `macro_rules` and `!`, with whitespace or comments between. Each occurrence reads
/// at most `RULES_TRIVIA` bytes of trivia and its name. One that needs more, such as a comment
/// that mentions `macro_rules!`, sets `unbounded`, and the scan goes on until it has read
/// `RULES_EXTRA` bytes more than the text has: the work is linear in the text, and every byte
/// read is counted.
fn macro_rules_names(text: &str) -> RulesText {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut result = RulesText::default();
    for (at, keyword) in text.match_indices("macro_rules") {
        result.read += 1;
        if text[..at].chars().next_back().is_some_and(ident) {
            continue;
        }
        let mut budget = RULES_TRIVIA;
        let bang = skip_trivia(&text[at + keyword.len()..], &mut budget)
            .map(|rest| rest.strip_prefix('!'));
        let name = match bang {
            Some(Some(rest)) => skip_trivia(rest, &mut budget),
            // No `!`: not a definition.
            Some(None) => Some(""),
            None => None,
        };
        result.read += RULES_TRIVIA - budget;
        let Some(rest) = name else {
            result.unbounded = true;
            if result.read > text.len() + RULES_EXTRA {
                return result;
            }
            continue;
        };
        let rest = rest.strip_prefix("r#").unwrap_or(rest);
        let name: String = rest.chars().take_while(|&c| ident(c)).collect();
        result.read += name.len();
        if !name.is_empty() {
            result.names.insert(name);
        }
    }
    result
}
/// `text` after its leading whitespace and comments (block comments nest), reading at most
/// `budget` bytes of them, which it spends: `None` when the run is longer. A comment that the
/// text ends inside leaves nothing.
fn skip_trivia<'a>(text: &'a str, budget: &mut usize) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let (mut at, mut depth, mut line) = (0, 0usize, false);
    loop {
        let Some(rest) = bytes.get(at..).filter(|rest| !rest.is_empty()) else {
            return Some("");
        };
        let step = if line {
            line = rest[0] != b'\n';
            1
        } else if rest.starts_with(b"/*") {
            depth += 1;
            2
        } else if depth > 0 && rest.starts_with(b"*/") {
            depth -= 1;
            2
        } else if depth > 0 {
            1
        } else if rest.starts_with(b"//") {
            line = true;
            2
        } else {
            match text[at..].chars().next() {
                Some(c) if c.is_whitespace() => c.len_utf8(),
                _ => return Some(&text[at..]),
            }
        };
        if step > *budget {
            return None;
        }
        *budget -= step;
        at += step;
    }
}
/// The known attribute macro an outer attribute's path names, whatever its arguments.
fn known_macro(name: &str) -> Option<KnownMacro> {
    let (global, path) = match name.strip_prefix("::") {
        Some(path) => (true, path),
        None => (false, name),
    };
    match path {
        "tokio::main" => Some(KnownMacro::Tokio {
            test: false,
            global,
        }),
        "tokio::test" => Some(KnownMacro::Tokio { test: true, global }),
        // `::async_trait` alone names the crate, not its macro.
        "async_trait" if !global => Some(KnownMacro::AsyncTrait { bare: true, global }),
        "async_trait::async_trait" => Some(KnownMacro::AsyncTrait {
            bare: false,
            global,
        }),
        _ => None,
    }
}
/// The attributes a variant can carry that never make it conditional (#1200): built-in
/// inert attributes and the variant helpers of serde, thiserror and clap. The path is read
/// from the parsed attribute, one identifier with any `r#` removed, so comments and raw
/// spellings change nothing; any other path, `cfg` and `cfg_attr` included, is refused.
fn inert_variant_attribute(doc: &DocumentInput, item: Node<'_>) -> bool {
    const INERT: &[&str] = &[
        "doc",
        "allow",
        "warn",
        "deny",
        "forbid",
        "expect",
        "deprecated",
        "default",
        "serde",
        "error",
        "command",
        "value",
    ];
    let mut cursor = item.walk();
    let Some(attribute) = item
        .named_children(&mut cursor)
        .find(|n| n.kind() == "attribute")
    else {
        return false;
    };
    let mut cursor = attribute.walk();
    let path = attribute
        .named_children(&mut cursor)
        .find(|n| !matches!(n.kind(), "line_comment" | "block_comment"));
    path.is_some_and(|path| {
        let name = text(doc, path);
        path.kind() == "identifier" && INERT.contains(&name.strip_prefix("r#").unwrap_or(name))
    })
}
/// Whether `text` spells the identifier `name`, not as part of a longer identifier.
fn spells_identifier(text: &str, name: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(ident)
            && !text[at + name.len()..].chars().next().is_some_and(ident)
    })
}
/// Built-in attributes that bind no name, in either the outer or the inner form. A macro of
/// one of these names cannot be used as an attribute: the name is ambiguous with the
/// built-in. `test` is read before this list; `cfg`, `cfg_attr`, `path` and `derive` have
/// meanings of their own.
const INERT_ATTRIBUTES: &[&str] = &[
    "allow",
    "warn",
    "deny",
    "forbid",
    "expect",
    "doc",
    "inline",
    "repr",
    "must_use",
    "cold",
    "no_mangle",
    "ignore",
    "should_panic",
    "track_caller",
    "non_exhaustive",
    "deprecated",
    "link",
    "recursion_limit",
    "no_main",
    "global_allocator",
];
/// The path of an attribute with its whitespace removed: `#[a::b(..)]` and `#![a::b = ..]`
/// give `a::b`.
fn attribute_name(attribute: &str) -> &str {
    let rest = attribute
        .strip_prefix("#![")
        .or_else(|| attribute.strip_prefix("#["))
        .unwrap_or(attribute);
    let end = rest.find(['(', '[', '{', '=', ']']).unwrap_or(rest.len());
    &rest[..end]
}
/// The helper attributes that a derive of this name registers: serde's, clap's (4.x) and
/// thiserror's.
fn derive_helpers(derive: &str) -> &'static [&'static str] {
    match derive {
        "Serialize" | "Deserialize" => &["serde"],
        "Parser" | "Args" | "Subcommand" => &["clap", "command", "arg", "group"],
        "ValueEnum" => &["clap", "value"],
        "Error" => &["error"],
        _ => &[],
    }
}
/// The namespaces an item's name is bound in; none for a node that binds no name.
fn item_namespaces(child: Node<'_>) -> &'static [u8] {
    match child.kind() {
        "mod_item" | "type_item" | "trait_item" | "union_item" | "enum_item" => &[TYPE],
        "function_item" | "const_item" | "static_item" => &[VALUE],
        "struct_item" => {
            if child
                .child_by_field_name("body")
                .is_some_and(|b| b.kind() == "field_declaration_list")
            {
                &[TYPE]
            } else {
                &[TYPE, VALUE]
            }
        }
        _ => &[],
    }
}
fn visibility<'a>(doc: &'a DocumentInput, node: Node<'_>) -> Option<&'a str> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|n| n.kind() == "visibility_modifier")
        .map(|n| text(doc, n))
}
/// The segments of a path, each a plain or raw identifier, a raw one canonical without its
/// `r#` (`r#bail` is `bail`, #1223 review); `None` for any other form.
fn parts(value: &str) -> Option<Vec<String>> {
    value
        .split("::")
        .map(|part| identifier(part.trim()))
        .collect()
}
/// The name a declaration's name node binds: `r#name` and `name` are one identifier, so it
/// is canonical without the `r#`, as `parts` reads a path's segments (#1223 review).
fn plain_name(doc: &DocumentInput, name: Node<'_>) -> String {
    let name = text(doc, name);
    name.strip_prefix("r#").unwrap_or(name).to_owned()
}
/// An identifier, a raw one without its `r#`; `None` for anything else.
fn identifier(value: &str) -> Option<String> {
    let name = value.strip_prefix("r#").unwrap_or(value);
    // #1270 review: rustc's identifier shape (`XID_Start` or `_`, then `XID_Continue`).
    item_path::identifier(name).then(|| name.to_owned())
}
/// The module path of a restricted visibility other than `pub(crate)` (#1209): `pub(self)`
/// and `pub(super)` read as `pub(in self)` and `pub(in super)`. Only a path that starts with
/// `crate`, `self` or `super` is read, as edition 2018 requires; anything else, a comment
/// inside the parentheses included, is `None`.
fn restriction_path(visibility: &str) -> Option<Vec<String>> {
    let inner = visibility
        .strip_prefix("pub")?
        .trim_start()
        .strip_prefix('(')?
        .strip_suffix(')')?
        .trim();
    let path = match inner.strip_prefix("in") {
        Some(rest) if rest.starts_with(char::is_whitespace) => rest,
        _ => inner,
    };
    parts(path).filter(|path| matches!(path[0].as_str(), "crate" | "self" | "super"))
}
/// Whether `node` is `pub(crate)`.
fn crate_visibility(doc: &DocumentInput, node: Node<'_>) -> bool {
    visibility(doc, node).is_some_and(|v| {
        v.chars().filter(|c| !c.is_whitespace()).collect::<String>() == "pub(crate)"
    })
}
impl Import {
    fn visible(&self, context: ResolveContext<'_, '_>) -> bool {
        self.public && !(self.crate_only && context.foreign)
    }
    fn binding_name(&self) -> Option<&str> {
        if self.star || self.alias.as_deref() == Some("_") {
            None
        } else {
            self.alias
                .as_deref()
                .or_else(|| self.path.last().map(String::as_str))
        }
    }
}
fn imports(
    doc: &DocumentInput,
    root: Node<'_>,
    (public, crate_only): (bool, bool),
    uncertain: bool,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Vec<Import>, bool)> {
    let mut pending = vec![(root, Vec::<String>::new(), false, 0usize)];
    let mut result = Vec::new();
    let mut cut = false;
    while let Some((node, prefix, global, depth)) = pending.pop() {
        owner_step(work, check)?;
        // Each nesting level clones the prefix, so a deep list is bounded here too.
        if depth > DEPTH {
            cut = true;
            continue;
        }
        // Keep an absolute root through nested use lists; all other segments remain
        // canonical (#1223 review), with unsupported forms cutting the scope.
        let combine = |value: &str| -> Option<(Vec<String>, bool)> {
            let mut combined = prefix.clone();
            let value = value.trim();
            let (value, global) = match value.strip_prefix("::") {
                Some(rest) if prefix.is_empty() && !global => (rest, true),
                Some(_) => return None,
                None => (value, global),
            };
            if value.trim().is_empty() {
                return (!global || !combined.is_empty()).then_some((combined, global));
            }
            let tail = parts(value)?;
            if tail == ["self"] && !combined.is_empty() {
                return Some((combined, global));
            }
            combined.extend(tail);
            Some((combined, global))
        };
        match node.kind() {
            "scoped_use_list" => {
                let combined = match node.child_by_field_name("path") {
                    Some(path) => combine(text(doc, path)),
                    // In `::{...}`, the separator belongs to the list node; there is
                    // no path field. Carry the root to the leaves, not an empty import.
                    None if text(doc, node).trim_start().starts_with("::") => {
                        (prefix.is_empty() && !global).then_some((Vec::new(), true))
                    }
                    None => combine(""),
                };
                let Some((path, global)) = combined else {
                    cut = true;
                    continue;
                };
                if let Some(list) = node.child_by_field_name("list") {
                    pending.push((list, path, global, depth + 1));
                }
            }
            "use_list" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    owner_step(work, check)?;
                    pending.push((child, prefix.clone(), global, depth + 1));
                }
            }
            _ => {
                let star = node.kind() == "use_wildcard";
                let (path, alias) = if node.kind() == "use_as_clause" {
                    (
                        node.child_by_field_name("path")
                            .map(|n| text(doc, n))
                            .unwrap_or(""),
                        node.child_by_field_name("alias")
                            .map(|n| text(doc, n).to_owned()),
                    )
                } else if star {
                    (
                        text(doc, node)
                            .trim_end_matches('*')
                            .trim_end()
                            .trim_end_matches("::"),
                        None,
                    )
                } else {
                    (text(doc, node), None)
                };
                // `as _` binds nothing; any other alias is an identifier, raw or not.
                let alias = match alias {
                    Some(alias) if alias == "_" => Some(alias),
                    Some(alias) => identifier(&alias),
                    None => Some(String::new()),
                };
                let module_only = !star && !prefix.is_empty() && path.trim() == "self";
                let (Some((path, global)), Some(alias)) = (combine(path), alias) else {
                    cut = true;
                    continue;
                };
                let alias = (!alias.is_empty()).then_some(alias);
                result.push(Import {
                    start: node.start_byte(),
                    end: node.end_byte(),
                    path,
                    global,
                    alias,
                    module_only,
                    star,
                    public,
                    crate_only,
                    uncertain,
                    conditional: false,
                });
            }
        }
    }
    Ok((result, cut))
}

/// The words of a source's text, whatever its syntax, and whether a `mod` has no name left to
/// read. A parser error can break the keyword too, so any word could have been a module.
fn possible_module_names(text: &str) -> (BTreeSet<&str>, bool) {
    let identifier = |c: char| c.is_alphanumeric() || c == '_';
    let words: BTreeSet<_> = text
        .split(|c| !identifier(c))
        .filter(|word| !word.is_empty())
        .collect();
    let unnamed = text.match_indices("mod").any(|(at, _)| {
        let tail = text[at + 3..].trim_start();
        !text[..at].ends_with(identifier)
            && !text[at + 3..].starts_with(identifier)
            && !tail.starts_with(identifier)
            && !tail.starts_with("r#")
    });
    (words, unnamed)
}

pub(super) fn extract(
    doc: &DocumentInput,
    tree: &Tree,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<RawSite>> {
    let mut result = Vec::new();
    let mut attributed = reach::Attributed::default();
    walk(tree.root_node(), check, &mut |node, check| {
        // #1271: a `#[path]` module and an `include!` reach a module by its file path.
        let reach = match node.kind() {
            "attribute_item" => reach::path_attribute(doc, node, &mut attributed, work, check)?,
            "macro_invocation" => reach::include(doc, node),
            _ => None,
        };
        if let Some(site) = reach {
            ensure!(result.len() < SITES, "bounded_work: reference site count");
            result.push(site);
        }
        if opaque(node) {
            return Ok(true);
        }
        if node.kind() == "use_declaration" {
            if let Some(argument) = node.child_by_field_name("argument") {
                for import in imports(doc, argument, (false, false), false, work, check)?.0 {
                    ensure!(result.len() < SITES, "bounded_work: reference site count");
                    result.push(RawSite {
                        start: import.start,
                        end: import.end,
                        kind: "import",
                        spelling: doc.file.text[import.start..import.end].to_owned(),
                        destination: Ok(import.path),
                        namespace: None,
                        attributed: None,
                    });
                }
            }
            return Ok(true);
        }
        if matches!(node.kind(), "scoped_identifier" | "scoped_type_identifier") {
            ensure!(result.len() < SITES, "bounded_work: reference site count");
            let mut site = raw(doc, node, "reference", Ok(Vec::new()));
            site.namespace = Some(if node.kind() == "scoped_type_identifier" {
                TYPE
            } else {
                VALUE
            });
            result.push(site);
            return Ok(true);
        }
        Ok(false)
    })?;
    result.sort_by(|a, b| {
        (a.start, a.end, a.kind, &a.spelling).cmp(&(b.start, b.end, b.kind, &b.spelling))
    });
    Ok(result)
}

/// What the attributes on and around one site say about it (#988).
#[derive(Default)]
pub(super) struct SiteMarks {
    /// An attribute marks test code under Decision 0011.
    pub(super) test: bool,
    /// The features of the `cfg(feature = "..")` gates on the site, sorted and distinct.
    pub(super) features: Vec<String>,
}

/// A Cargo feature name a rules file may name and a gate may carry.
pub(crate) fn feature_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 64
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
}

/// One token of a `cfg` attribute: a word, a plain string literal's exact value, or a
/// punctuation character.
#[derive(Clone, Copy, PartialEq)]
enum GateToken<'a> {
    Word(&'a str),
    Text(&'a str),
    Mark(char),
}

/// The tokens of an attribute, with whitespace between tokens dropped and a string literal's
/// value kept exactly. `None` for what this reader does not interpret: a comment, an escape,
/// an unterminated or raw literal, or more tokens than any gate it accepts has.
fn gate_tokens(attribute: &str) -> Option<Vec<GateToken<'_>>> {
    const MOST: usize = 20;
    let mut tokens = Vec::new();
    let mut rest = attribute;
    while let Some(first) = rest.chars().next() {
        if tokens.len() == MOST {
            return None;
        }
        if first.is_whitespace() {
            rest = &rest[first.len_utf8()..];
        } else if first == '"' {
            let end = rest[1..].find('"')?;
            let value = &rest[1..1 + end];
            if value.contains('\\') {
                return None;
            }
            tokens.push(GateToken::Text(value));
            rest = &rest[end + 2..];
        } else if first.is_ascii_alphabetic() || first == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            // `r"…"`, `r#"…"#`, `b"…"` and `c"…"` are literals this reader does not interpret.
            if rest[end..].starts_with(['"', '#']) {
                return None;
            }
            tokens.push(GateToken::Word(&rest[..end]));
            rest = &rest[end..];
        } else if first == '/' {
            return None;
        } else {
            tokens.push(GateToken::Mark(first));
            rest = &rest[first.len_utf8()..];
        }
    }
    Some(tokens)
}

/// The feature of a gate whose whole condition is `feature = "name"` or `any(test, feature =
/// "name")`, the two operands in either order, as an outer or inner `cfg` attribute. The
/// name is the literal's exact value; only whitespace between tokens is ignored. Any other
/// condition names none: `not(..)`, `all(..)`, an `any` with other or more operands, and
/// `cfg_attr`.
fn feature_gate(attribute: &str) -> Option<String> {
    use GateToken::{Mark, Text, Word};
    if !attribute.contains("feature") {
        return None;
    }
    let tokens = gate_tokens(attribute)?;
    let tokens = tokens.strip_prefix(&[Mark('#')])?;
    let tokens = tokens.strip_prefix(&[Mark('!')]).unwrap_or(tokens);
    let condition = tokens
        .strip_prefix(&[Mark('['), Word("cfg"), Mark('(')])?
        .strip_suffix(&[Mark(')'), Mark(']')])?;
    let name = match condition {
        [Word("feature"), Mark('='), Text(name)]
        | [
            Word("any"),
            Mark('('),
            Word("test"),
            Mark(','),
            Word("feature"),
            Mark('='),
            Text(name),
            Mark(')'),
        ]
        | [
            Word("any"),
            Mark('('),
            Word("feature"),
            Mark('='),
            Text(name),
            Mark(','),
            Word("test"),
            Mark(')'),
        ] => *name,
        _ => return None,
    };
    feature_name(name).then(|| name.to_owned())
}

/// Whether [`site_marks`] could find a mark for a site that ends at `end`, judged without the
/// syntax tree (#2183). Every attribute it reads starts before that. One is ruled out only if it
/// is surely neither a `test` attribute nor a `cfg` that names `test` or `feature`.
pub(super) fn may_be_marked(text: &str, end: usize) -> bool {
    text.get(..end)
        .unwrap_or(text)
        .match_indices('#')
        .any(|(at, _)| {
            let rest = text[at + 1..].trim_start();
            let rest = rest.strip_prefix('!').map_or(rest, str::trim_start);
            let Some(attribute) = rest.strip_prefix('[') else {
                // A comment can stand before the bracket.
                return rest.starts_with('/');
            };
            let path = attribute
                .find(|c: char| {
                    !(c.is_ascii_alphanumeric() || c == '_' || c == ':' || c.is_whitespace())
                })
                .unwrap_or(attribute.len());
            if !attribute[path..].starts_with(['(', '=', ']']) {
                return true;
            }
            let name = attribute[..path].rsplit(':').next().unwrap_or_default();
            if name.trim() != "cfg" {
                return name.trim() == "test";
            }
            let end = attribute.find(']').unwrap_or(attribute.len());
            let condition = &attribute[..end];
            // A literal or a comment can hold the bracket.
            condition.contains(['"', '\'', '/'])
                || condition.contains("test")
                || condition.contains("feature")
        })
}

/// The marks of the syntax at `start..end` and of everything enclosing it: whether an
/// attribute marks test code under Decision 0011, and otherwise the features that gate it
/// (#988). The pinned grammar attaches an attribute in one of three shapes, and every
/// enclosing node is checked for all of them:
///
/// - an outer attribute is a preceding sibling of what it applies to: an item or statement,
///   a field, an enum variant, a parameter, a generic parameter, or an element of an argument
///   list, array or tuple. A tuple-struct field's visibility lies between the two;
/// - a match arm and a struct-expression field own their outer attributes as leading children;
/// - an inner attribute leads the file, block or module body it applies to.
pub(super) fn site_marks(
    doc: &DocumentInput,
    tree: &Tree,
    start: usize,
    end: usize,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<SiteMarks> {
    let marks = |node: Node<'_>| crate::native_evidence::rust_test_attribute(node, &doc.file);
    let comment = |node: Node<'_>| matches!(node.kind(), "line_comment" | "block_comment");
    let test = || {
        Ok(SiteMarks {
            test: true,
            features: Vec::new(),
        })
    };
    let mut features = BTreeSet::new();
    let mut current = tree.root_node().descendant_for_byte_range(start, end);
    while let Some(node) = current {
        owner_step(work, check)?;
        // Any token but these, a separating comma included, ends the node's own attributes.
        let mut previous = node.prev_sibling();
        while let Some(sibling) = previous {
            owner_step(work, check)?;
            match sibling.kind() {
                "attribute_item" if marks(sibling) => return test(),
                "attribute_item" => features.extend(feature_gate(text(doc, sibling))),
                "inner_attribute_item" | "visibility_modifier" => {}
                _ if comment(sibling) => {}
                _ => break,
            }
            previous = sibling.prev_sibling();
        }
        let owns = matches!(
            node.kind(),
            "match_arm" | "field_initializer" | "shorthand_field_initializer"
        );
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            owner_step(work, check)?;
            match child.kind() {
                "inner_attribute_item" if marks(child) => return test(),
                "attribute_item" if owns && marks(child) => return test(),
                "inner_attribute_item" => features.extend(feature_gate(text(doc, child))),
                "attribute_item" if owns => features.extend(feature_gate(text(doc, child))),
                "attribute_item" => {}
                _ if comment(child) => {}
                _ => break,
            }
        }
        current = node.parent();
    }
    Ok(SiteMarks {
        test: false,
        features: features.into_iter().collect(),
    })
}

/// The path of module `name` in module directory `directory` (`""` is the checkout's).
fn child_path(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

#[cfg(test)]
mod mark_tests {
    use super::*;

    /// #2183: a site that is ruled out without the tree has no mark in it.
    #[test]
    fn a_site_is_ruled_out_only_if_no_attribute_marks_it() {
        // Each attribute, whether it marks the site, and whether it may be taken for one.
        for (attribute, marked, possible) in [
            ("#[cfg(test)]", true, true),
            ("# [ cfg ( test ) ]", true, true),
            ("#[cfg(all(unix, test))]", true, true),
            ("#[cfg(all(feature = \"a]\", test))]", true, true),
            ("#[cfg(/* ] */ test)]", true, true),
            ("#/* c */[cfg(test)]", true, true),
            ("#[test]", true, true),
            ("#[tokio::test(flavor = \"current_thread\")]", true, true),
            ("#[tokio :: test]", true, true),
            ("#[cfg(feature = \"extra\")]", true, true),
            ("#[cfg(any(test, feature = \"extra\"))]", true, true),
            ("#[cfg(not(test))]", false, true),
            ("#[cfg(unix)]", false, false),
            ("#[derive(Clone)]", false, false),
            ("#[doc = \"see #[test]\"]", false, true),
            ("#[allow(dead_code, reason = \"test\")]", false, false),
            ("#[must_use]", false, false),
            ("/// A test of a feature.", false, false),
        ] {
            let text = format!("mod outer {{\n{attribute}\nfn user() {{ target; }}\n}}\n");
            let doc = DocumentInput {
                key: DocumentKey {
                    source_set_id: "set".into(),
                    language: "rust".into(),
                    path: "src/a.rs".into(),
                },
                file: crate::model::SourceFile {
                    path: "src/a.rs".into(),
                    language: "rust".into(),
                    text,
                    hash: String::new(),
                },
                declarations: Vec::new(),
                calls: Vec::new(),
                semantic: Default::default(),
            };
            let start = doc.file.text.find("target").unwrap();
            let tree = parse(&doc, &mut || Ok(())).unwrap();
            let marks = site_marks(
                &doc,
                &tree,
                start,
                start + 6,
                &mut Work::new(usize::MAX),
                &mut || Ok(()),
            )
            .unwrap();
            assert_eq!(
                marks.test || !marks.features.is_empty(),
                marked,
                "{attribute}"
            );
            assert_eq!(
                may_be_marked(&doc.file.text, start + 6),
                possible,
                "{attribute}"
            );
            // An attribute after the site is not its own.
            assert!(!may_be_marked(&doc.file.text, 5), "{attribute}");
        }
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    fn scope(document: usize, module: usize) -> Scope {
        Scope {
            document,
            start: 0,
            end: 100,
            parent: None,
            module,
            directory: "src".into(),
            explicit: BTreeMap::new(),
            imports: Imports::default(),
            opaque: false,
            cut: false,
        }
    }

    fn candidate(document: usize, module: Option<usize>, proof: &[usize]) -> Candidate {
        Candidate {
            declaration: DeclarationId {
                document,
                start: 10,
                end: 20,
                sid: format!("fixture-{document}"),
            },
            module,
            follow: 0,
            proof: proof.iter().copied().collect(),
        }
    }

    fn bind(scope: &mut Scope, namespace: u8, name: &str, candidate: Candidate) {
        scope.explicit.insert(
            (namespace, name.into()),
            vec![Binding {
                candidate: Some(candidate),
                public: true,
                crate_only: false,
                restricted: None,
                uncertain: false,
                conditional: false,
                own_crate: false,
                file_module: false,
            }],
        );
    }

    fn star(path: &[&str]) -> Import {
        Import {
            start: 30,
            end: 40,
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            global: false,
            alias: None,
            module_only: false,
            star: true,
            public: true,
            crate_only: false,
            uncertain: false,
            conditional: false,
        }
    }

    fn catalog(scopes: Vec<Scope>) -> (Catalog, RustExecution) {
        (
            Catalog {
                roots: (0..scopes.len())
                    .map(|id| (id, BTreeSet::from([0])))
                    .collect(),
                scopes,
                scope_indexes: BTreeMap::new(),
                files: BTreeMap::new(),
                file_declarations: BTreeMap::new(),
                ambiguous: BTreeSet::new(),
                externs: BTreeMap::new(),
                extern_conflicts: BTreeMap::new(),
                shadowed_stdlib: BTreeMap::new(),
                uniform: BTreeSet::new(),
                refused: BTreeSet::new(),
                proofs: Vec::new(),
                variants: BTreeMap::new(),
                shadows: MacroShadows::default(),
                statement_macros: Vec::new(),
                macro_aliases: BTreeSet::new(),
            },
            RustExecution::new(Work::new(work::reference_limit(0, 0))),
        )
    }

    fn exported_function(names: &Names, depth: usize, proof: &[usize]) {
        assert!(!names.unknown_set);
        assert_eq!(names.names.len(), 1);
        let bucket = &names.names[&(VALUE, "f".into())];
        assert!(!bucket.unknown);
        assert_eq!(bucket.candidates.len(), 1);
        let candidate = bucket.candidates.values().next().unwrap();
        assert_eq!(candidate.follow, depth);
        assert_eq!(candidate.proof, proof.iter().copied().collect());
    }

    #[test]
    fn export_cache_never_reuses_or_publishes_blocked_name_or_star_routes() {
        let packages = external::RustPackages::default();
        let context = ResolveContext {
            packages: &packages,
            docs: &[],
            waive_external: false,
            foreign: false,
        };
        for blocked_name in ["f", "*"] {
            for warm_first in [false, true] {
                let mut module = scope(0, 0);
                bind(&mut module, VALUE, "f", candidate(0, None, &[0]));
                let (mut semantic, mut execution) = catalog(vec![module]);
                let mut catalog = semantic.resolver(&mut execution);
                let mut check = || Ok(());
                if warm_first {
                    let names = catalog
                        .exports(0, 1, &mut Route::new(), context, &mut check)
                        .unwrap();
                    exported_function(&names, 1, &[0]);
                }
                let expected_route = Route::from([(0, blocked_name.into())]);
                let mut route = expected_route.clone();
                let blocked = catalog
                    .exports(0, 1, &mut route, context, &mut check)
                    .unwrap();
                assert!(blocked.unknown_set);
                assert!(blocked.names.is_empty());
                assert_eq!(route, expected_route);
                let mut route = Route::new();
                let names = catalog
                    .exports(0, 1, &mut route, context, &mut check)
                    .unwrap();
                exported_function(&names, 1, &[0]);
                assert!(route.is_empty());
            }
        }
    }

    #[test]
    fn nested_cache_hits_propagate_name_and_star_footprints_to_outer_exports() {
        let packages = external::RustPackages::default();
        let context = ResolveContext {
            packages: &packages,
            docs: &[],
            waive_external: false,
            foreign: false,
        };
        for blocked_name in ["f", "*"] {
            for warm_first in [false, true] {
                let mut outer = scope(0, 0);
                outer.parent = Some(1);
                outer.imports.push(star(&["super"]));
                let mut inner = scope(1, 1);
                bind(&mut inner, VALUE, "f", candidate(1, None, &[1]));
                let (mut semantic, mut execution) = catalog(vec![outer, inner]);
                let mut catalog = semantic.resolver(&mut execution);
                catalog
                    .file_declarations
                    .insert(1, candidate(1, Some(1), &[1]).declaration);
                let mut check = || Ok(());
                // This completes before the outer computation, whose expansion must hit it.
                let inner = catalog
                    .exports(1, 2, &mut Route::new(), context, &mut check)
                    .unwrap();
                exported_function(&inner, 2, &[1]);
                if warm_first {
                    let names = catalog
                        .exports(0, 1, &mut Route::new(), context, &mut check)
                        .unwrap();
                    exported_function(&names, 2, &[0, 1]);
                }
                let expected_route = Route::from([(1, blocked_name.into())]);
                let mut route = expected_route.clone();
                let blocked = catalog
                    .exports(0, 1, &mut route, context, &mut check)
                    .unwrap();
                assert!(blocked.unknown_set);
                assert!(blocked.names.is_empty());
                assert_eq!(route, expected_route);
                let names = catalog
                    .exports(0, 1, &mut Route::new(), context, &mut check)
                    .unwrap();
                exported_function(&names, 2, &[0, 1]);
            }
        }
    }

    #[test]
    fn export_cache_separates_follow_depth_and_external_waiver_mode() {
        let packages = external::RustPackages::default();
        let document = DocumentInput {
            semantic: Default::default(),
            key: DocumentKey {
                source_set_id: "fixture".into(),
                language: "rust".into(),
                path: "src/lib.rs".into(),
            },
            file: crate::model::SourceFile {
                path: "src/lib.rs".into(),
                hash: String::new(),
                language: "rust".into(),
                text: String::new(),
            },
            declarations: Vec::new(),
            calls: Vec::new(),
        };
        let docs = [&document];
        let mut module = scope(0, 0);
        bind(&mut module, VALUE, "f", candidate(0, None, &[0]));
        module.imports.push(star(&["std", "collections"]));
        let (mut semantic, mut execution) = catalog(vec![module]);
        let mut mode_catalog = semantic.resolver(&mut execution);
        let mut check = || Ok(());
        for (depth, waive_external) in [
            (1, true),
            (FOLLOW, false),
            (FOLLOW, true),
            (1, false),
            (1, true),
        ] {
            let context = ResolveContext {
                packages: &packages,
                docs: &docs,
                waive_external,
                foreign: false,
            };
            let names = mode_catalog
                .exports(0, depth, &mut Route::new(), context, &mut check)
                .unwrap();
            assert_eq!(names.unknown_set, !waive_external);
            let bucket = &names.names[&(VALUE, "f".into())];
            assert!(!bucket.unknown);
            assert_eq!(bucket.candidates.len(), 1);
            assert_eq!(bucket.candidates.values().next().unwrap().follow, depth);
        }
        let mut forwarding = scope(0, 0);
        forwarding.parent = Some(1);
        forwarding.imports.push(star(&["super"]));
        let mut origin = scope(1, 1);
        bind(&mut origin, VALUE, "f", candidate(1, None, &[1]));
        let (mut semantic, mut execution) = catalog(vec![forwarding, origin]);
        let mut forwarding_catalog = semantic.resolver(&mut execution);
        forwarding_catalog
            .file_declarations
            .insert(1, candidate(1, Some(1), &[1]).declaration);
        let context = ResolveContext {
            packages: &packages,
            docs: &[],
            waive_external: false,
            foreign: false,
        };
        for depth in [1, FOLLOW, 1] {
            let names = forwarding_catalog
                .exports(0, depth, &mut Route::new(), context, &mut check)
                .unwrap();
            if depth == 1 {
                exported_function(&names, 2, &[0, 1]);
            } else {
                assert!(names.unknown_set);
                assert!(names.names.is_empty());
            }
        }
    }

    /// #1712: an export set computed past [`FOLLOW`] reports its cut again on a memo hit, so
    /// whether a re-export chain is past its bound never depends on what resolved first.
    #[test]
    fn export_memo_hits_report_the_follow_cut_again() {
        let packages = external::RustPackages::default();
        let mut forwarding = scope(0, 0);
        forwarding.parent = Some(1);
        forwarding.imports.push(star(&["super"]));
        let mut origin = scope(1, 1);
        bind(&mut origin, VALUE, "f", candidate(1, None, &[1]));
        let (mut semantic, mut execution) = catalog(vec![forwarding, origin]);
        let mut resolver = semantic.resolver(&mut execution);
        resolver
            .file_declarations
            .insert(1, candidate(1, Some(1), &[1]).declaration);
        let context = ResolveContext {
            packages: &packages,
            docs: &[],
            waive_external: false,
            foreign: false,
        };
        for expected in [1, 2] {
            let names = resolver
                .exports(0, FOLLOW, &mut Route::new(), context, &mut || Ok(()))
                .unwrap();
            assert!(names.unknown_set);
            assert_eq!(resolver.execution.follow_cuts, expected);
        }
        assert_eq!(resolver.execution.export_memo.len(), 1);
    }

    #[test]
    fn shared_exports_keep_importing_path_proofs_out_of_later_callers() {
        let packages = external::RustPackages::default();
        let context = ResolveContext {
            packages: &packages,
            docs: &[],
            waive_external: false,
            foreign: false,
        };
        let mut root = scope(0, 0);
        bind(&mut root, TYPE, "left", candidate(2, Some(1), &[0, 2]));
        bind(&mut root, TYPE, "right", candidate(3, Some(1), &[0, 3]));
        let mut target = scope(1, 1);
        target.parent = Some(0);
        bind(&mut target, VALUE, "f", candidate(1, None, &[1]));
        let (mut semantic, mut execution) = catalog(vec![root, target]);
        let mut catalog = semantic.resolver(&mut execution);
        let mut check = || Ok(());
        for (name, proof) in [
            ("left", vec![0, 1, 2]),
            ("right", vec![0, 1, 3]),
            ("left", vec![0, 1, 2]),
        ] {
            let names = catalog
                .expand(
                    0,
                    &star(&["crate", name]),
                    1,
                    &mut Route::new(),
                    context,
                    None,
                    &mut check,
                )
                .unwrap();
            exported_function(&names, 1, &proof);
        }
        let names = catalog
            .exports(1, 1, &mut Route::new(), context, &mut check)
            .unwrap();
        exported_function(&names, 1, &[1]);
    }

    #[test]
    fn catalog_steps_use_the_injected_request_limit() {
        let (mut semantic, mut execution) = catalog(Vec::new());
        let mut catalog = semantic.resolver(&mut execution);
        catalog.execution.work = Work::new(1);
        catalog.step(&mut || Ok(())).unwrap();
        let error = catalog.step(&mut || Ok(())).unwrap_err();
        assert!(error.to_string().starts_with("bounded_work:"));
        assert_eq!(catalog.execution.work.used, 2);
    }

    #[test]
    fn external_records_charge_every_call_and_union_only_the_source_accumulator() {
        let manifest = external::ManifestInput {
            source_set_id: "fixture".into(), native_revision_id: "native".into(),
            dependency_hash: "dependency".into(), path: "Cargo.toml".into(),
            content_hash: Some("hash".into()),
            bytes: Some(b"[package]\nname='fixture'\nversion='0.1.0'\n[dependencies]\nserde='1'\n[dev-dependencies]\nserde='1'\n".to_vec()),
        };
        let packages = external::RustPackages::from_manifests(
            &[manifest],
            &mut Work::new(1_000_000),
            &mut || Ok(()),
        )
        .unwrap();
        let descriptor = packages.resolve("fixture", "src/lib.rs", "serde").unwrap();
        assert_eq!(descriptor.evidence.len(), 2);
        let (mut catalog, mut execution) = catalog(Vec::new());
        let mut resolver = catalog.resolver(&mut execution);
        let root = || ItemPath {
            segments: Vec::new(),
            star: false,
        };
        let mut local = BTreeMap::new();
        for call in 1..=3 {
            resolver
                .record_external(descriptor.clone(), root(), &mut local, &mut || Ok(()))
                .unwrap();
            assert_eq!(resolver.execution.work.used, call * 2);
            assert_eq!(local.len(), 1);
            assert_eq!(local.values().next().unwrap().evidence, descriptor.evidence);
        }
        let mut other_source = BTreeMap::new();
        resolver
            .record_external(descriptor, root(), &mut other_source, &mut || Ok(()))
            .unwrap();
        assert_eq!(resolver.execution.work.used, 8);
        assert_eq!(other_source.len(), 1);
    }

    #[test]
    fn scope_index_preserves_smallest_range_and_reverse_id_tie_break() {
        let mut index = ScopeIndex {
            ranges: vec![
                (0, 0, 100),
                (1, 10, 90),
                (2, 20, 40),
                (3, 20, 40),
                (4, 60, 80),
            ],
            max_ends: vec![0; 5],
        };
        let mut work = Work::new(work::reference_limit(0, 0));
        let mut check = || Ok(());
        index
            .build(0, index.ranges.len(), &mut work, &mut check)
            .unwrap();
        assert_eq!(
            index.enclosing(25, 30, &mut work, &mut check).unwrap(),
            Some(3)
        );
        assert_eq!(
            index.enclosing(40, 60, &mut work, &mut check).unwrap(),
            Some(1)
        );
        assert_eq!(
            index.enclosing(65, 70, &mut work, &mut check).unwrap(),
            Some(4)
        );
        assert_eq!(
            index.enclosing(101, 102, &mut work, &mut check).unwrap(),
            None
        );
    }
}

/// #1210: the prelude and path memos change what a read costs, never what it answers.
#[cfg(test)]
mod memo_tests {
    use super::*;
    use crate::references::{Snapshot, parallel_tests::snapshot_of};
    use sha2::{Digest, Sha256};

    const MANIFEST: &str = "[package]\nname = 'fixture'\nversion = '0.1.0'\nedition = '2021'\n\
        [dependencies]\nserde = '1'\ntokio = { version = '1', features = ['full'] }\nanyhow = '1'\n";

    /// A catalog of a snapshot's documents, its packages, and the documents with trees.
    struct Read<'a> {
        docs: Vec<&'a DocumentInput>,
        trees: Vec<Tree>,
        packages: external::RustPackages,
        catalog: (Catalog, RustExecution),
    }

    /// `files` under `MANIFEST`, its documents in key order.
    fn snapshot(files: &[(&str, &str)]) -> Snapshot {
        snapshot_with(files, &[("Cargo.toml".into(), MANIFEST.into())])
    }

    /// `files` under the manifests `manifests`, its documents in key order.
    fn snapshot_with(files: &[(&str, &str)], manifests: &[(String, String)]) -> Snapshot {
        let mut snapshot = snapshot_of(files);
        snapshot.documents.sort_by(|a, b| a.key.cmp(&b.key));
        for (path, text) in manifests {
            snapshot
                .manifests
                .push(super::super::external::ManifestInput {
                    source_set_id: snapshot.documents[0].key.source_set_id.clone(),
                    native_revision_id: "native".into(),
                    dependency_hash: "dependencies".into(),
                    path: path.clone(),
                    content_hash: Some(hex::encode(Sha256::digest(text.as_bytes()))),
                    bytes: Some(text.as_bytes().to_vec()),
                });
        }
        snapshot
    }

    /// #1223 review (T00): a bare dependency macro's glob route charges every glob it reads,
    /// for every call, uncertain ones included. Here each `bail!` in `a` reads its `GLOBS`
    /// globs over `empty` before `use super::*`, which proves it: the work rises by at least
    /// one step per glob and call.
    #[test]
    fn bare_package_macro_glob_route_charges_each_glob_it_reads() {
        const GLOBS: usize = 30;
        const CALLS: usize = 30;
        let used = |globs: usize, glob: &str| {
            let a = format!(
                "{}use super::*;\nfn f() {{ {} }}\n",
                glob.repeat(globs),
                "bail!(\"x\"); ".repeat(CALLS)
            );
            let snapshot = snapshot(&[
                ("src/lib.rs", "use anyhow::bail;\nmod empty {}\nmod a;\n"),
                ("src/a.rs", &a),
            ]);
            let Read {
                catalog: (catalog, execution),
                ..
            } = read(&snapshot);
            assert_eq!(catalog.statement_macros.len(), CALLS);
            assert!(catalog.statement_macros.iter().all(|held| !held.failed));
            execution.work.used
        };
        // Certain globs, and uncertain ones that the route skips.
        for glob in [
            "use crate::empty::*;\n",
            "#[cfg(test)]\nuse crate::empty::*;\n",
        ] {
            let (none, many) = (used(0, glob), used(GLOBS, glob));
            assert!(
                many - none >= GLOBS * CALLS,
                "{glob:?}: {GLOBS} globs and {CALLS} calls added only {} work",
                many - none
            );
        }
    }

    fn read(snapshot: &Snapshot) -> Read<'_> {
        let mut check = || Ok(());
        let docs: Vec<&DocumentInput> = snapshot.documents.iter().collect();
        let trees: Vec<Tree> = docs
            .iter()
            .map(|doc| super::super::parse(doc, &mut check).unwrap())
            .collect();
        let documents = docs
            .iter()
            .enumerate()
            .map(|(index, doc)| (doc.key.clone(), index))
            .collect();
        let mut work = Work::new(work::reference_limit(0, 0));
        let workspace = super::super::cargo_workspace::Workspace::new(
            &snapshot.manifests,
            &mut work,
            &mut check,
        )
        .unwrap();
        let packages =
            external::RustPackages::new(&snapshot.manifests, &workspace, &mut work, &mut check)
                .unwrap();
        let catalog = Catalog::new(
            &docs, &trees, &documents, &workspace, &packages, work, &mut check,
        )
        .unwrap();
        Read {
            docs,
            trees,
            packages,
            catalog,
        }
    }

    /// Marks an answer of [`resolve_all`] whose re-export is past the chain bound.
    const PAST_BOUND: &str = " past the bound";

    /// Every site of the snapshot, resolved in document and site order on one catalog, with
    /// the memos or without them. Each answer is rendered with its site; the work is the
    /// resolution's alone.
    fn resolve_all(snapshot: &Snapshot, remember: bool) -> (Vec<String>, usize) {
        let Read {
            docs,
            trees,
            packages,
            catalog: (mut semantic, mut execution),
        } = read(snapshot);
        let mut catalog = semantic.resolver(&mut execution);
        catalog.execution.memos = remember;
        if !remember {
            // Nested glob lookups can take more than a project's budget (#2120).
            catalog.execution.work.limit = usize::MAX;
        }
        let mut check = || Ok(());
        let before = catalog.execution.work.used;
        let mut external_packages = BTreeMap::new();
        let mut answers = Vec::new();
        for (document, doc) in docs.iter().enumerate() {
            let mut work = Work::new(work::reference_limit(0, 0));
            for site in extract(doc, &trees[document], &mut work, &mut check).unwrap() {
                let mut resolved = catalog
                    .resolve(
                        document,
                        &site,
                        &packages,
                        &mut external_packages,
                        &docs,
                        SiteSyntax::Tree(&trees[document]),
                        &mut check,
                    )
                    .unwrap();
                let targets: Vec<String> = resolved
                    .targets
                    .iter()
                    .map(|target| match target {
                        Target::Native(index) => format!("native {index}"),
                        Target::External(identity) => format!("{identity:?}"),
                    })
                    .collect();
                // A re-export past the chain bound is an unproved one, marked.
                let mut past = "";
                if let Some(site) = &mut resolved.reexport
                    && matches!(site.resolution, ReexportResolution::Bounded)
                {
                    site.resolution = ReexportResolution::Unproved;
                    past = PAST_BOUND;
                }
                if let Some(site) = &mut resolved.glob_reexport
                    && matches!(site.resolution, GlobResolution::Bounded)
                {
                    site.resolution = GlobResolution::Unproved;
                    site.named.clear();
                    past = PAST_BOUND;
                }
                // The hash covers what a re-export reaches too.
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                std::hash::Hash::hash(&resolved, &mut hasher);
                answers.push(format!(
                    "{} {}..{} {:?}: {targets:?} proof {:?} residual {:?} hash {:x}{past}",
                    doc.key.path,
                    site.start,
                    site.end,
                    site.spelling,
                    resolved.proof,
                    resolved.residual,
                    std::hash::Hasher::finish(&hasher)
                ));
            }
        }
        answers.push(format!(
            "{:?}",
            external_packages.keys().collect::<Vec<_>>()
        ));
        (answers, catalog.execution.work.used - before)
    }

    /// Globs (a crate glob, `use super::*` in nested test modules, a dependency's glob),
    /// an opaque block and module, generic items, and blocks that shadow a glob's name by an
    /// item, a named import and a glob of their own.
    const FILES: &[(&str, &str)] = &[
        (
            "src/lib.rs",
            "mod store;\nmod other;\nuse store::*;\npub use other::Thing;\n\
             fn plain() { run(); run(); store::run(); crate::store::run(); Thing::new(); \
               serde::de::value(); tokio::spawn(); missing::path(); }\n\
             fn shadow() {\n\
               fn run() {}\n\
               run(); { run(); Thing::new(); { run(); } }\n\
               { use other::Thing as run; run::new(); }\n\
               { use other::*; run(); Thing::new(); }\n\
               { let serde = 1; serde::de::value(); }\n\
               { fn store() {} store::run(); }\n\
               { use other::*; nested::f(); { nested::f(); } }\n\
             }\n\
             struct Wrapper<T>(T);\n\
             impl<T: Into<Thing>> Wrapper<T> { fn f(&self) -> Option<Thing> { run(); \
               { Thing::new(); store::inner::run(); } None } }\n\
             fn generic<T: Default>() -> T { { { run(); } } store::run(); T::default() }\n\
             mod nested { pub fn f() {} }\n\
             fn opaque() { some_macro!(); store::run(); { store::run(); nested::f(); } }\n\
             mod hidden { #[unknown_attribute] fn f() {} fn g() { run(); super::run(); } }\n\
             #[cfg(test)]\n\
             mod tests {\n\
               use super::*;\n\
               fn t() { run(); Thing::new(); plain(); { run(); store::run(); } }\n\
               mod deeper { use super::*; fn u() { run(); plain(); { { run(); } } \
                 serde::de::value(); } }\n\
               mod globbed { use serde::*; fn v() { de::value(); run(); serde::de::value(); } }\n\
             }\n",
        ),
        (
            "src/store.rs",
            "pub fn run() {}\npub mod inner { pub fn run() {} }\n",
        ),
        (
            "src/other.rs",
            "pub struct Thing;\nimpl Thing { pub fn new() -> Self { { Thing } } }\n\
             pub mod nested { pub fn f() {} }\n\
             pub fn helper() { crate::run(); super::plain(); }\n",
        ),
    ];

    #[test]
    fn memos_change_no_answer_and_save_work_across_sites() {
        let snapshot = snapshot(FILES);
        let (cold, cold_work) = resolve_all(&snapshot, false);
        let (warm, warm_work) = resolve_all(&snapshot, true);
        assert_eq!(warm, cold);
        // The fixture repeats paths from the same scopes, so the memos are read.
        assert!(warm_work < cold_work, "{warm_work} >= {cold_work}");
        // The answers are the fixture's, not empty ones.
        let resolved = warm.iter().filter(|a| a.contains("native")).count();
        assert!(resolved > 10, "{warm:#?}");
        assert!(warm.iter().any(|a| a.contains("serde")), "{warm:#?}");
        assert!(warm.iter().any(|a| a.contains("rust_")), "{warm:#?}");
    }

    /// The answers `warm`, with the memos, are those without them. Only a re-export that stays
    /// unproved may no longer be past the chain bound, as the lookup is shorter (#2120).
    fn assert_agree(warm: &[String], cold: &[String], files: &str) {
        assert_eq!(warm.len(), cold.len(), "{files}");
        for (warm, cold) in warm.iter().zip(cold) {
            assert!(
                warm == cold || cold.strip_suffix(PAST_BOUND) == Some(warm),
                "{files}\n{warm}\n{cold}"
            );
        }
    }

    /// `MANIFEST` with a workspace member it depends on, and that member's manifest.
    fn member_manifests(member: &str, edition: &str) -> [(String, String); 2] {
        let package = MANIFEST.replace("2021", edition);
        [
            (
                "Cargo.toml".to_owned(),
                format!(
                    "{package}{member} = {{ path = '{member}' }}\n\
                     [workspace]\nmembers = ['{member}']\n"
                ),
            ),
            (
                format!("{member}/Cargo.toml"),
                format!("[package]\nname = '{member}'\nversion = '0.1.0'\nedition = '2021'\n"),
            ),
        ]
    }

    /// #2120: what a glob's own lookup leaves out changes no answer: every two of these lines
    /// in one file, in both orders, over modules that also offer each other's names, in
    /// editions 2021 and 2015.
    #[test]
    fn glob_lookups_answer_as_if_nothing_was_left_out() {
        const LINES: &[&str] = &[
            "use gone::part::*;",
            "pub use serde::de::*;",
            "use tokio;",
            "use tokio::*;",
            "pub use a::*;",
            "use b::*;",
            "pub use deep::gone::*;",
            "use b as c;",
            "pub(crate) use c::*;",
            "pub use b::lost;",
            "use crate::inner::*;",
            "#[cfg(test)]\nuse b::*;",
            "pub use a::Kind::*;",
            "#[cfg(unix)]\nmod twin { pub mod deep { pub fn f() {} } }\n\
             #[cfg(windows)]\nmod twin { pub mod deep { pub fn f() {} } }\npub use twin::*;",
            "some_macro!();",
            "pub use crate::b::lost as gone;",
            "mod other { pub mod deep { pub fn g() {} } pub mod lost { pub fn f() {} } }\n\
             pub use other::*;",
            "mod p { pub(super) mod deep { pub fn f() {} } \
             pub(in crate::p) mod gone { pub fn f() {} } }\npub use p::*;",
            "mod c1 { pub use super::c2::*; }\nmod c2 { pub use super::c3::*; }\n\
             mod c3 { pub use super::c4::*; }\nmod c4 { pub use super::c5::*; }\n\
             mod c5 { pub mod far { pub fn f() {} } }\npub use c1::*;\npub use far::*;",
            "pub use member::*;",
            "use tokio::part as t1;\nuse t1::*;\nuse gone as t2;\npub use t2::*;",
        ];
        let mut resolved = 0;
        let pairs = LINES
            .iter()
            .flat_map(|first| LINES.iter().map(move |second| (first, second)))
            .filter(|(first, second)| first != second)
            .flat_map(|pair| ["2021", "2015"].map(|edition| (pair, edition)));
        for ((first, second), edition) in pairs {
            let lines = [*first, *second].join("\n");
            let lib = format!(
                "{lines}\nmod a;\nmod b;\nmod inner {{ use super::*; \
                 pub fn h() {{ f(); deep::f(); lost::f(); }} }}\n\
                 fn run() {{ f(); g(); h(); deep::f(); gone::f(); lost::f(); c::g(); \
                 tokio::spawn(); Kind::One; One; serde::de::value(); }}\n"
            );
            let files = [
                ("src/lib.rs", lib.as_str()),
                (
                    "src/a.rs",
                    "pub enum Kind { One }\npub fn f() {}\npub fn deep() {}\n\
                     pub mod deep { pub fn f() {} pub mod gone { pub fn f() {} } }\n",
                ),
                (
                    "src/b.rs",
                    "pub use crate::a::*;\npub fn g() {}\npub mod lost { pub fn f() {} }\n",
                ),
                (
                    "member/src/lib.rs",
                    "pub mod deep { pub fn f() {} pub mod gone { pub fn f() {} } }\n\
                     pub fn g() {}\npub use gone::*;\nuse deep::*;\n",
                ),
            ];
            let snapshot = snapshot_with(&files, &member_manifests("member", edition));
            let (cold, _) = resolve_all(&snapshot, false);
            let (warm, _) = resolve_all(&snapshot, true);
            assert_agree(&warm, &cold, &lib);
            // A chain that is longer than the bound is past it for both.
            let chains = |answers: &[String]| -> Vec<String> {
                let chain = answers.iter().filter(|a| a.contains(" \"far::*\": "));
                chain.cloned().collect()
            };
            assert_eq!(chains(&warm), chains(&cold), "{lib}");
            resolved += warm.iter().filter(|a| a.contains("native")).count();
        }
        assert!(resolved > 840, "{resolved}");
    }

    /// The answers for `lib` as the library of a crate, with `other` as the library of a
    /// workspace member it depends on, which agree with those without the memos (#2120).
    fn same_answers(lib: &str, other: &str) -> Vec<String> {
        let snapshot = snapshot_with(
            &[("src/lib.rs", lib), ("other/src/lib.rs", other)],
            &member_manifests("other", "2021"),
        );
        let (cold, _) = resolve_all(&snapshot, false);
        let (warm, _) = resolve_all(&snapshot, true);
        assert_agree(&warm, &cold, &format!("{lib}\n{other}"));
        warm
    }

    /// The one answer among `answers` at a site spelled `spelling`.
    fn answer<'a>(answers: &'a [String], spelling: &str) -> &'a str {
        let spelled = format!(" {spelling:?}: ");
        let mut found = answers.iter().filter(|a| a.contains(&spelled));
        let answer = found.next().unwrap_or_else(|| panic!("{answers:#?}"));
        assert!(found.next().is_none(), "{answers:#?}");
        answer
    }

    /// #2120 review: an import the caller may not see hides the names of its module's globs,
    /// also the value of a name whose type settles the lookup. Without that, `mid` seems to
    /// offer the value `x`, `alias` is no longer a type that may exist, and `real::alias`
    /// takes its place.
    #[test]
    fn an_unseen_import_hides_both_namespaces_from_globs() {
        // `x` as a type and a value, in one module or through two globs.
        let targets = [
            "pub struct x; pub use crate::vals::*;",
            "pub use crate::vals::*; pub struct x;",
            "pub use crate::types::*; pub use crate::vals::*;",
            "pub use crate::vals::*; pub use crate::types::*;",
            // The type is a module, so `alias` names it wherever the import is seen.
            "pub mod x { pub fn f() {} } pub use crate::vals::*;",
            // No type at all, or a private one: `real::alias` is right wherever the import is
            // seen.
            "pub use crate::vals::*;",
            "mod x {} pub use crate::vals::*;",
        ];
        let mids = [
            // One module, or two in a chain.
            "pub mod mid { IMPORT crate::target::x; pub use crate::other_val::*; }",
            "pub mod low { pub use crate::target::x; pub use crate::other_val::*; }\n\
             pub mod mid { IMPORT crate::low::x; pub use crate::other_val::*; }",
            "pub mod low { IMPORT crate::target::x; pub use crate::other_val::*; }\n\
             pub mod mid { pub use crate::low::x; pub use crate::other_val::*; }",
        ];
        let users = [
            ("alias::f", "pub fn run() { alias::f(); }"),
            ("alias::*", "pub use alias::*;"),
        ];
        let mut proved = 0;
        for (at, target) in targets.iter().enumerate() {
            for mid in mids {
                for import in ["use", "pub(super) use", "pub(crate) use", "pub use"] {
                    let modules = format!(
                        "pub mod vals {{ pub fn x() {{}} }}\n\
                         pub mod types {{ #[cfg(unix)] pub struct x; }}\n\
                         pub mod target {{ {target} }}\n\
                         pub mod other_val {{ pub fn x() {{}} }}\n{}\n",
                        mid.replace("IMPORT", import)
                    );
                    for (spelling, line) in users {
                        let user = |from: &str| {
                            format!(
                                "mod real {{ pub mod alias {{ pub fn f() {{}} }} }}\n\
                                 mod user {{\n    use {from}::mid::x as alias;\n    \
                                 use crate::real::*;\n    {line}\n}}\n"
                            )
                        };
                        let here = format!("{modules}{}", user("crate"));
                        let there = same_answers(&user("other"), &modules);
                        for answers in [same_answers(&here, ""), there] {
                            let answer = answer(&answers, spelling);
                            let native = answer.contains("native");
                            proved += usize::from(native);
                            // A type that is no module, or an import nobody else may see.
                            if at < 4 || import == "use" {
                                assert!(!native, "{here}\n{answer}");
                            }
                        }
                    }
                }
            }
        }
        assert!(proved > 0);
    }

    /// #2120 review: a re-export over a chain of globs that is longer than the bound stays
    /// past the bound, whatever other glob or conditional module stands beside the chain.
    #[test]
    fn a_reexport_past_the_chain_bound_stays_past_it() {
        let chain = "mod m6 { pub mod target { pub fn item() {} pub mod inner {} } }\n\
             mod m5 { pub use crate::m6::*; }\nmod m4 { pub use crate::m5::*; }\n\
             mod m3 { pub use crate::m4::*; }\n\
             mod m2 { pub use crate::m3::*; }\nmod m1 { pub use crate::m2::*; }\n\
             mod cond { pub fn other() {} }\n";
        for beside in [
            "",
            "#[cfg(unix)]\nuse crate::cond::*;\n",
            "#[cfg(windows)]\nmod target {}\n",
            "use serde::*;\n",
            "use gone::*;\n",
        ] {
            for lines in [
                format!("{beside}use crate::m1::*;\n"),
                format!("use crate::m1::*;\n{beside}"),
            ] {
                let lib =
                    format!("{chain}{lines}pub use target::item;\npub use target::inner::*;\n");
                let answers = same_answers(&lib, "");
                for spelling in ["target::item", "target::inner::*"] {
                    let answer = answer(&answers, spelling);
                    assert!(answer.ends_with(PAST_BOUND), "{lib}\n{answer}");
                }
            }
        }
    }

    /// #2120: the lookup of a dependency's glob can go past the chain bound too, as a private
    /// glob beside it is read for the dependency's name. Each later read of that glob, here at
    /// another depth, says so again.
    #[test]
    fn a_remembered_dependency_glob_stays_past_the_chain_bound() {
        let lib = "mod m6 { pub fn item() {} }\nmod m5 { pub use crate::m6::*; }\n\
             mod m4 { pub use crate::m5::*; }\nmod m3 { pub use crate::m4::*; }\n\
             mod m2 { pub use crate::m3::*; }\nmod m1 { pub use crate::m2::*; }\n\
             mod m { use crate::m1::*; pub use serde::*; }\nmod n { pub use crate::m::*; }\n\
             pub use m::x;\npub use n::y;\n";
        let answers = same_answers(lib, "");
        for spelling in ["m::x", "n::y"] {
            let answer = answer(&answers, spelling);
            assert!(answer.ends_with(PAST_BOUND), "{answer}");
        }
    }

    /// #2120: a glob over a workspace crate or a module that is renamed once or more, when no
    /// module has any of those names.
    #[test]
    fn a_glob_over_renamed_crates_and_modules_is_looked_up() {
        for origin in ["other", "crate::a::z"] {
            let answers = same_answers(
                &format!(
                    "mod a {{ pub mod z {{ pub fn g() {{}} }} }}\n\
                     mod one {{ pub use {origin} as o; }}\nmod two {{ pub use crate::one::o as p; }}\n\
                     mod user {{ use crate::two::p as q; pub use q::*; }}\n\
                     fn run() {{ user::g(); }}\n"
                ),
                "pub fn g() {}\n",
            );
            let answer = answer(&answers, "q::*");
            assert!(answer.contains("native"), "{origin}\n{answer}");
        }
    }

    /// #2120: globs in blocks, two globs with one name, modules whose globs name each other,
    /// a module imported by `self`, by way of other imports or by a raw name, an enum, a name
    /// only a macro could bring in, and names that are a type in one file and a value in
    /// another.
    #[test]
    fn glob_lookups_agree_in_blocks_cycles_and_ambiguities() {
        let modules = "mod a { pub mod z { pub fn f() {} } pub fn z() {} }\n\
             mod b { pub mod z { pub fn f() {} } }\n\
             mod p { pub use crate::q::*; pub mod y { pub fn f() {} } }\n\
             mod q { pub use crate::p::*; pub fn y() {} }\n\
             mod t { pub mod v { pub fn f() {} } pub use other::*; }\n\
             mod w { pub use crate::t::v; }\n\
             mod kinds { pub enum Kind { One } }\n\
             mod prelude { pub use crate::a::*; pub use crate::a::z as z2; }\n\
             mod r#type { pub mod r#in { pub fn f() {} } }\n";
        let mut resolved = 0;
        for body in [
            "use crate::a::*; { use z::*; z::f(); f(); }",
            "use crate::a as c; { use c::*; use z::*; z::f(); f(); }",
            "use crate::a::*; use crate::b::*; { use z::*; z::f(); f(); }",
            "use crate::a::{self}; use a::*; { use z::*; z::f(); }",
            "use crate::a::z::{self}; use crate::b::*; { use z::*; z::f(); f(); }",
            "use crate::q::*; { use y::*; y::f(); f(); }",
            "use crate::a as c; use c as d; { use d::z as e; use e::*; e::f(); f(); }",
            "use crate::{self as me}; { use me::a::*; { use z::*; z::f(); f(); } }",
            "mod k { use super as up; use up::a::z::*; fn r() { f(); } }",
            "use other as o; { use o::*; { use z::*; z::f(); f(); } }",
            "use crate::kinds::Kind as K; { use K::*; One; f(); K::One; }",
            "use crate::kinds::Kind as K; use K as L; { use L::*; use crate::b::*; One; z::f(); }",
            "use crate::prelude::*; use z as i; { use i::*; i::f(); f(); }",
            "use crate::prelude::*; use z2 as i; { use i::*; i::f(); f(); }",
            "use crate::r#type as t; { use t::r#in as n; use n::*; n::f(); f(); }",
            "use crate::r#type::r#in as r#mod; { use r#mod::*; r#mod::f(); f(); }",
            "some_macro!(); use made as m; { use m::*; use crate::b::*; z::f(); f(); }",
            "use crate::made as m; { use m::*; use crate::b::*; z::f(); f(); }",
            "use crate::p::*; use crate::q::*; { use y::*; y::f(); }",
            "use crate::q::y::*; f(); crate::q::y::f();",
            "use crate::t::v; v(); v::f(); crate::t::v();",
            "use crate::w::v; v(); v::f(); crate::w::v();",
            "use crate::w::*; { use v::*; v(); v::f(); f(); }",
            "use other::*; use crate::a::*; { use z::*; z::f(); f(); }",
        ] {
            let answers = same_answers(
                &format!("{modules}fn run() {{ {body} }}\n"),
                "pub use inner::*;\npub fn v() {}\nmod inner { pub mod z { pub fn f() {} } }\n",
            );
            resolved += answers.iter().filter(|a| a.contains("native")).count();
        }
        assert!(resolved > 8, "{resolved}");
    }

    /// #2120: a file's globs are not looked up through each other. Twice the globs, each with
    /// its own lookups, take at most four times the steps, and five times the globs at most 25
    /// times. The nested lookups grew by the fourth power, 16 and 625 times, and six globs over
    /// crates that are not here took more than a whole project's budget.
    #[test]
    fn globs_add_work_in_proportion() {
        let work = |line: &dyn Fn(usize) -> String, declared: bool, globs: usize| {
            let lines: String = (0..globs).map(line).collect();
            let lib = format!("{lines}pub fn run(a: Alpha) -> Beta {{\n    make(a)\n}}\n");
            let mut manifest = MANIFEST.to_owned();
            if declared {
                manifest.extend((0..globs).map(|i| format!("dep{i} = '1'\n")));
            }
            let snapshot = snapshot_with(
                &[("src/lib.rs", &lib)],
                &[("Cargo.toml".to_owned(), manifest)],
            );
            let (answers, work) = resolve_all(&snapshot, true);
            assert!(
                answers.iter().filter(|a| a.contains("::*\"")).count() == globs,
                "{answers:#?}"
            );
            work
        };
        let kinds: [(&str, &dyn Fn(usize) -> String); 6] = [
            ("a crate's module", &|i| format!("use dep{i}::part::*;\n")),
            ("a crate", &|i| format!("use dep{i}::*;\n")),
            ("a module here", &|i| {
                format!("mod dep{i} {{ pub fn f{i}() {{}} }}\npub use dep{i}::*;\n")
            }),
            ("a module by another name", &|i| {
                format!("mod dep{i} {{ pub fn f{i}() {{}} }}\nuse dep{i} as d{i};\nuse d{i}::*;\n")
            }),
            ("a crate by another name", &|i| {
                format!("use dep{i} as d{i};\nuse d{i}::*;\n")
            }),
            ("a crate's module by another name", &|i| {
                format!("use dep{i}::part as d{i};\nuse d{i}::*;\n")
            }),
        ];
        for ((kind, line), declared) in kinds.iter().flat_map(|k| [(k, false), (k, true)]) {
            let [six, twelve, thirty] = [6, 12, 30].map(|globs| work(line, declared, globs));
            assert!(twelve <= 4 * six, "{kind}, {declared}: {six}, {twelve}");
            assert!(thirty <= 25 * six, "{kind}, {declared}: {six}, {thirty}");
        }
    }

    /// A walk is remembered for every scope it passes and a site's answer for the first
    /// scope that could bind its first segment; blocks that cannot are climbed, not keys.
    #[test]
    fn memos_are_keyed_by_the_scopes_that_can_bind() {
        let files = [(
            "src/lib.rs",
            "mod a { pub fn f() {} }\nfn f() { { { a::f(); } } a::f(); }\n\
             fn g() { use self::a as a; { a::f(); } }\n",
        )];
        let snapshot = snapshot(&files);
        let Read {
            docs,
            trees,
            packages,
            catalog: (mut semantic, mut execution),
        } = read(&snapshot);
        let mut catalog = semantic.resolver(&mut execution);
        let mut check = || Ok(());
        let mut work = Work::new(work::reference_limit(0, 0));
        let sites = extract(docs[0], &trees[0], &mut work, &mut check).unwrap();
        let mut external_packages = BTreeMap::new();
        for site in &sites {
            catalog
                .resolve(
                    0,
                    site,
                    &packages,
                    &mut external_packages,
                    &docs,
                    SiteSyntax::Tree(&trees[0]),
                    &mut check,
                )
                .unwrap();
        }
        let path = vec!["a".to_owned(), "f".to_owned()];
        let root = catalog.files[&0];
        // The two paths in `f` climb to the crate root; the one in `g` stops at `g`'s body,
        // whose import binds `a`.
        let starts: Vec<usize> = catalog
            .execution
            .path_memo
            .keys()
            .map(|(start, key)| {
                assert_eq!(key, &path);
                *start
            })
            .collect();
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert!(starts.contains(&root));
        assert!(starts.iter().any(|&start| start != root));
        // Each walk for `a` reached the root, and every scope it passed is remembered.
        assert!(
            catalog
                .execution
                .prelude_memo
                .get(&(root, "a".to_owned(), false))
                .is_some_and(|&blocked| blocked)
        );
        assert!(catalog.execution.prelude_memo.len() > 2);
    }

    /// #1512 review: the re-export candidates are read in one charged pass, linear in the
    /// imports, however the aliases are ordered: a chain written last link first is found
    /// whole, and a budget one step short fails typed `bounded_work`.
    #[test]
    fn reexport_candidates_are_linear_in_a_reverse_alias_chain() {
        const LINKS: usize = 2_000;
        let mut text: String = (1..=LINKS)
            .rev()
            .map(|i| format!("pub use a{} as a{i};\n", i - 1))
            .collect();
        text.push_str("use std::fs as a0;\n");
        let files = [("src/lib.rs", text.as_str())];
        let snapshot = snapshot(&files);
        let Read {
            docs,
            packages,
            catalog: (semantic, mut execution),
            ..
        } = read(&snapshot);
        let last = format!("a{LINKS}");
        let mut run = |limit: usize| {
            let mut catalog = semantic.clone();
            execution.work = Work::new(limit);
            execution.imported = None;
            let mut resolver = catalog.resolver(&mut execution);
            let found = resolver.may_reexport(&last, &packages, &docs, &mut || Ok(()));
            (
                found.map_err(|e| e.to_string()),
                resolver.execution.work.used,
            )
        };
        let (found, used) = run(usize::MAX);
        assert_eq!(found, Ok(true));
        assert!(used <= 3 * LINKS, "{used} steps for {LINKS} links");
        let (short, _) = run(used - 1);
        assert!(
            short
                .unwrap_err()
                .contains("bounded_work: reference Rust resolution")
        );
        // An unrelated name stays out.
        let mut catalog = semantic.clone();
        execution.work = Work::new(usize::MAX);
        execution.imported = None;
        let mut resolver = catalog.resolver(&mut execution);
        assert!(
            !resolver
                .may_reexport("unrelated", &packages, &docs, &mut || Ok(()))
                .unwrap()
        );
    }

    /// The first proof passes in the first pass, its walk remembered as reaching the root;
    /// the second fails and turns the root opaque. The second pass must read the root as it
    /// now is: the first proof fails too and its scope turns opaque.
    #[test]
    fn a_failed_proof_pass_forgets_what_the_memos_read() {
        let files = [
            (
                "src/lib.rs",
                "mod store;\nfn first() {\n  #[tokio::main] async fn inner() {}\n  store::run();\n}\n\
             #[async_trait::async_trait] trait T { async fn f(&self); }\n",
            ),
            ("src/store.rs", "pub fn run() {}\n"),
        ];
        let snapshot = snapshot(&files);
        let Read {
            docs,
            trees,
            packages,
            catalog: (mut semantic, mut execution),
        } = read(&snapshot);
        let mut catalog = semantic.resolver(&mut execution);
        assert_eq!(catalog.proofs.len(), 2);
        assert!(catalog.proofs.iter().all(|proof| proof.failed));
        assert!(catalog.scopes[catalog.proofs[0].scope].opaque);
        assert!(catalog.execution.prelude_memo.is_empty());
        assert!(catalog.execution.path_memo.is_empty());
        let mut check = || Ok(());
        let mut work = Work::new(work::reference_limit(0, 0));
        let sites = extract(docs[0], &trees[0], &mut work, &mut check).unwrap();
        let site = sites
            .iter()
            .find(|site| site.spelling == "store::run")
            .unwrap();
        let resolved = catalog
            .resolve(
                0,
                site,
                &packages,
                &mut BTreeMap::new(),
                &docs,
                SiteSyntax::Tree(&trees[0]),
                &mut check,
            )
            .unwrap();
        assert!(resolved.targets.is_empty());
        assert!(resolved.residual.is_some());
    }
}

#[cfg(test)]
mod macro_rules_name_tests {
    use super::*;

    /// #1210: every name a definition can take, behind whitespace and (nested) comments and
    /// with `r#`; another macro's name ending in `macro_rules`, and a `macro_rules!` that no
    /// name follows, define nothing.
    #[test]
    fn macro_rules_names_reads_each_spelling_of_a_definition() {
        let text = "macro_rules! a {}\n\
                    macro_rules ! /* x /* nested */ */ b {}\n\
                    macro_rules!\n// comment\nr#c {}\n\
                    my_macro_rules! d {}\n\
                    \"macro_rules!\" e\n\
                    macro_rules!($x) {}\n\
                    macro_rules! /\x2a unterminated";
        let rules = macro_rules_names(text);
        let names: Vec<&str> = rules.names.iter().map(String::as_str).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert!(!rules.unbounded);
    }

    /// The shape #1229's review found quadratic: comment-only text that nests a comment after
    /// each `macro_rules`. Each run read is bounded and so is their sum: the work stays linear
    /// in the text.
    #[test]
    fn nested_comments_after_macro_rules_read_linear_work() {
        let nested = |n: usize| format!("/* {}{} */", "macro_rules /* ".repeat(n), "*/".repeat(n));
        for count in [100, 20_000] {
            let text = nested(count);
            let rules = macro_rules_names(&text);
            assert!(rules.unbounded && rules.names.is_empty());
            let most = text.len() + RULES_EXTRA + 1 + RULES_TRIVIA;
            assert!(rules.read <= most, "{} > {most}", rules.read);
        }
    }

    /// #1959: a mention in a long comment doesn't hide the definitions after it.
    #[test]
    fn a_long_comment_after_macro_rules_hides_no_later_definition() {
        let comment = format!("//! Defined with macro_rules!\n//! {}\n", "-".repeat(200));
        let rules = macro_rules_names(&format!("{comment}{comment}macro_rules! b {{}}\n"));
        assert!(rules.unbounded);
        assert_eq!(rules.names, BTreeSet::from(["b".to_owned()]));
    }

    /// Many definitions, each with trivia within the bound, are read once each: the work is
    /// at most a step per occurrence plus a step per byte of text.
    #[test]
    fn many_definitions_read_linear_work() {
        let text: String = (0..2_000)
            .map(|i| format!("macro_rules /* c */ ! /* d */ m{i} {{}}\n"))
            .collect();
        let rules = macro_rules_names(&text);
        assert!(!rules.unbounded);
        assert_eq!(rules.names.len(), 2_000);
        assert!(
            rules.read <= 2_000 + text.len(),
            "{} > {}",
            rules.read,
            text.len()
        );
        // Trivia past the bound could hide any name.
        let long = format!("macro_rules /*{}*/ ! m {{}}", " ".repeat(RULES_TRIVIA));
        assert!(macro_rules_names(&long).unbounded);
    }
}

#[cfg(test)]
mod feature_gate_tests {
    use super::feature_gate;

    #[test]
    fn a_gate_names_its_feature_by_the_literals_exact_value() {
        for (attribute, feature) in [
            ("#[cfg(feature=\"x\")]", Some("x")),
            ("#[cfg(feature = \"x\")]", Some("x")),
            ("#[ cfg ( feature\n=\t\"x\" ) ]", Some("x")),
            ("#![cfg(feature = \"test-support\")]", Some("test-support")),
            ("#[cfg(any(test, feature = \"x\"))]", Some("x")),
            ("#[cfg(any(feature = \"x\", test))]", Some("x")),
            // The value is compared as written: whitespace inside the quotes is part of it.
            ("#[cfg(feature = \"x y\")]", None),
            ("#[cfg(feature = \" x\")]", None),
            ("#[cfg(feature = \"x \")]", None),
            ("#[cfg(feature = \"test -support\")]", None),
            ("#[cfg(feature = \"\")]", None),
            // An escape, a raw literal and a comment are not interpreted.
            ("#[cfg(feature = \"\\u{78}\")]", None),
            ("#[cfg(feature = r\"x\")]", None),
            ("#[cfg(feature = r#\"x\"#)]", None),
            ("#[cfg(/* test */ feature = \"x\")]", None),
            // Only the two whole-condition forms count.
            ("#[cfg(not(feature = \"x\"))]", None),
            ("#[cfg(all(feature = \"x\"))]", None),
            ("#[cfg(all(test, feature = \"x\"))]", None),
            ("#[cfg(all(feature = \"x\", unix))]", None),
            ("#[cfg(any(feature = \"x\"))]", None),
            ("#[cfg(any(feature = \"x\", unix))]", None),
            ("#[cfg(any(test, feature = \"x\", unix))]", None),
            ("#[cfg(any(test, not(feature = \"x\")))]", None),
            ("#[cfg(any(feature = \"x\", feature = \"y\"))]", None),
            ("#[cfg(feature = \"x\", unix)]", None),
            ("#[cfg_attr(feature = \"x\", inline)]", None),
            ("#[cfg(target_feature = \"x\")]", None),
            ("#[cfg(feature = \"x\"", None),
            ("#[doc = \"feature = x\"]", None),
        ] {
            assert_eq!(feature_gate(attribute).as_deref(), feature, "{attribute}");
        }
    }
}
