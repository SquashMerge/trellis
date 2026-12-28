//! #1982: whether a name that the semantic evidence calls external may mean a declaration of the
//! checkout. Evidence can use a name that it doesn't define, for example of a file that a
//! `tsconfig.json` leaves out. The comparison proves nothing: it only decides that such a name
//! is no proof that a call goes elsewhere.
//!
//! It compares names, paths and packages of the index that is read. A name that can't be taken
//! apart fits.
use crate::skipped_config::PLACEHOLDER;
use anyhow::Result;
use scip::types::descriptor::Suffix;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

/// The languages whose code can use each other's names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Family {
    JavaScript,
    Python,
    Java,
    Rust,
}

impl Family {
    pub(crate) fn languages(self) -> [&'static str; 2] {
        match self {
            Self::JavaScript => ["javascript", "typescript"],
            Self::Python => ["python"; 2],
            Self::Java => ["java"; 2],
            Self::Rust => ["rust"; 2],
        }
    }
}

/// A declaration of the checkout, as far as names are compared.
#[derive(Clone, Debug, Default)]
pub(crate) struct Own {
    pub path: String,
    pub language: String,
    pub kind: String,
    pub name: String,
    pub range: Range<usize>,
    /// The kinds and names of what it is written in, outermost first.
    pub around: Vec<(String, Option<String>)>,
    /// Rust: the innermost `impl` block it is written in.
    pub implementation: Option<Range<usize>>,
}

impl Own {
    /// The outermost name it is written in, or its own. `None` inside a function without a
    /// name.
    fn outermost(&self) -> Option<&str> {
        let mut around = self.around.iter().filter(|(kind, _)| kind != "module");
        match around.clone().find_map(|(_, name)| name.as_deref()) {
            Some(name) => Some(name),
            None if around.any(|(kind, _)| kind == "anonymousFunction") => None,
            None => Some(&self.name),
        }
    }

    fn namespaces(&self) -> impl Iterator<Item = &str> {
        self.around
            .iter()
            .filter(|(kind, _)| kind == "namespace")
            .filter_map(|(_, name)| name.as_deref())
    }
}

/// The kinds of declarations that a call can mean.
pub(crate) const KINDS: [&str; 6] = [
    "function",
    "method",
    "constructor",
    "type",
    "variable",
    "field",
];

/// The index that an answer is read from.
pub(crate) trait Checkout {
    /// The declarations of [`KINDS`] with the lookup name `name`, in the languages of `family`.
    fn declarations(
        &mut self,
        family: Family,
        name: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<Own>>;
    /// The captured `package.json` and `Cargo.toml` files, and the root's `pyproject.toml` and
    /// `setup.cfg`, by path.
    fn manifests(&mut self) -> Result<BTreeMap<String, Vec<u8>>>;
    fn source(&mut self, own: &Own) -> Result<Rc<[u8]>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Package {
    Named(String),
    Unnamed,
    Unreadable,
}

impl Package {
    fn is(&self, name: &str) -> bool {
        matches!(self, Self::Named(own) if own == name)
    }
}

/// What the manifests say about packages, by directory.
#[derive(Debug)]
struct Packages {
    npm: HashMap<String, Package>,
    cargo: HashMap<String, Package>,
    /// The Python project itself.
    python: Package,
    python_roots: Vec<String>,
}

impl Packages {
    fn new(
        manifests: &BTreeMap<String, Vec<u8>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Self> {
        let (mut npm, mut cargo) = (HashMap::new(), HashMap::new());
        for (path, bytes) in manifests {
            check()?;
            let (directory, file) = path.rsplit_once('/').unwrap_or(("", path));
            match file {
                "package.json" => {
                    npm.insert(directory.to_owned(), npm_package(bytes));
                }
                "Cargo.toml" => cargo
                    .extend(cargo_package(bytes).map(|package| (directory.to_owned(), package))),
                _ => {}
            }
        }
        let root = |path| manifests.get(path).map(Vec::as_slice);
        let pyproject = root("pyproject.toml");
        let name = crate::root_inputs::python_project_name(pyproject, root("setup.cfg"));
        let mut python_roots: Vec<_> = pyproject
            .map(crate::scip_raw::python_source_roots)
            .unwrap_or_default()
            .into_iter()
            .collect();
        python_roots.sort_by_key(|root| std::cmp::Reverse(root.len()));
        Ok(Self {
            npm,
            cargo,
            python: match name {
                Ok(Some(name)) => Package::Named(name),
                Ok(None) => Package::Unnamed,
                Err(_) => Package::Unreadable,
            },
            python_roots,
        })
    }
}

/// The package that `path` belongs to: that of the nearest manifest that `keep` takes.
fn nearest<'p>(
    packages: &'p HashMap<String, Package>,
    path: &str,
    keep: impl Fn(&Package) -> bool,
) -> Option<&'p Package> {
    let mut directory = path;
    while !directory.is_empty() {
        directory = directory.rsplit_once('/').map_or("", |(above, _)| above);
        if let Some(package) = packages.get(directory).filter(|package| keep(package)) {
            return Some(package);
        }
    }
    None
}

fn npm_package(bytes: &[u8]) -> Package {
    if bytes == PLACEHOLDER {
        return Package::Unreadable;
    }
    match serde_json::from_slice(bytes) {
        Ok(serde_json::Value::Object(manifest)) => match manifest.get("name") {
            Some(serde_json::Value::String(name)) if !name.is_empty() => {
                Package::Named(name.clone())
            }
            _ => Package::Unnamed,
        },
        _ => Package::Unreadable,
    }
}

/// `None` for a workspace's manifest without a package.
fn cargo_package(bytes: &[u8]) -> Option<Package> {
    let text = std::str::from_utf8(bytes).ok();
    let manifest = text
        .filter(|_| bytes != PLACEHOLDER)
        .and_then(|text| text.parse::<toml::Table>().ok());
    let Some(manifest) = manifest else {
        return Some(Package::Unreadable);
    };
    let name = manifest.get("package")?.get("name");
    Some(match name.and_then(toml::Value::as_str) {
        Some(name) => Package::Named(name.to_owned()),
        None => Package::Unreadable,
    })
}

#[derive(Clone, Debug)]
struct Part {
    name: String,
    suffix: Suffix,
}

/// An external name, taken apart.
#[derive(Clone, Debug)]
struct External {
    family: Family,
    package: String,
    version: String,
    /// The file (JavaScript and TypeScript), module (Python, Rust) or package (Java) it is in.
    place: Vec<String>,
    names: Vec<Part>,
    /// Its last part. For a constructor, that of its class.
    own: String,
}

enum Read {
    Name(External),
    /// A file, a module or a package, which no call can mean.
    Place,
    Unreadable,
}

fn read(symbol: &str) -> Read {
    let Ok(symbol) = scip::symbol::parse_symbol(symbol) else {
        return Read::Unreadable;
    };
    let family = match symbol.scheme.as_str() {
        "scip-typescript" => Family::JavaScript,
        "scip-python" => Family::Python,
        "scip-java" => Family::Java,
        "rust-analyzer" => Family::Rust,
        _ => return Read::Unreadable,
    };
    let mut parts: Vec<Part> = symbol
        .descriptors
        .into_iter()
        .map(|part| Part {
            suffix: part.suffix.enum_value_or_default(),
            name: match family {
                Family::JavaScript => plain(part.name),
                _ => part.name,
            },
        })
        .collect();
    // An ambient module's name can look like a file, but comes after one.
    let place = parts
        .iter()
        .position(|part| match family {
            Family::JavaScript => part.suffix == Suffix::Namespace && stem(&part.name).is_some(),
            Family::Python => part.suffix == Suffix::Namespace,
            Family::Java | Family::Rust => part.suffix != Suffix::Namespace,
        })
        .map(|at| match family {
            Family::JavaScript | Family::Python => at + 1,
            Family::Java | Family::Rust => at,
        });
    let Some(place) = place else {
        return if parts.iter().all(|part| part.suffix == Suffix::Namespace) {
            Read::Place
        } else {
            Read::Unreadable
        };
    };
    let mut names = parts.split_off(place);
    for part in &mut names {
        part.name = normal(family, std::mem::take(&mut part.name));
    }
    if family != Family::Rust {
        while names
            .last()
            .is_some_and(|part| [Suffix::Parameter, Suffix::TypeParameter].contains(&part.suffix))
        {
            names.pop();
        }
    }
    let Some(last) = names.last() else {
        return Read::Place;
    };
    let constructor = matches!(
        (family, last.name.as_str()),
        (Family::JavaScript, "<constructor>")
            | (Family::Java, "<init>")
            | (Family::Python, "__init__")
    );
    let own = match names.len().checked_sub(2) {
        Some(class) if constructor => names[class].name.clone(),
        _ => last.name.clone(),
    };
    let place = parts.into_iter().map(|part| part.name);
    let place = match family {
        Family::JavaScript => place.collect(),
        Family::Python => place
            .flat_map(|module| module.split('.').map(str::to_owned).collect::<Vec<_>>())
            .collect(),
        Family::Java => place.filter(|part| part != "_empty_").collect(),
        Family::Rust => place.filter(|part| part != "crate").collect(),
    };
    let package = symbol.package.into_option().unwrap_or_default();
    Read::Name(External {
        family,
        package: package.name,
        version: package.version,
        place,
        names,
        own,
    })
}

/// A name in the form that calls are searched by, whatever way it is written: JavaScript without
/// escapes, Python in NFKC, Rust in NFC and without `r#`. Paths and packages aren't names.
fn normal(family: Family, name: String) -> String {
    crate::native_records::lookup(family.languages()[0], &name).unwrap_or(name)
}

/// A part of a scip-typescript name as the index has it: `text` for `<get>text`, and an ambient
/// module without the quotes of its source.
fn plain(name: String) -> String {
    for mark in ["<get>", "<set>"] {
        if let Some(name) = name.strip_prefix(mark) {
            return name.to_owned();
        }
    }
    for quote in ['"', '\''] {
        let inner = name.strip_prefix(quote);
        if let Some(inner) = inner.and_then(|inner| inner.strip_suffix(quote)) {
            return inner.to_owned();
        }
    }
    name
}

const DECLARATION_FILES: [&str; 3] = [".d.ts", ".d.mts", ".d.cts"];

/// A JavaScript or TypeScript file name without its ending. `None` if it has none.
fn stem(file: &str) -> Option<&str> {
    let sources = [
        ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json", ".vue", ".svelte",
    ];
    let mut endings = DECLARATION_FILES.iter().chain(&sources);
    endings.find_map(|ending| file.strip_suffix(ending))
}

/// Whether `end` is the end of `whole`, by whole parts.
fn ends<A: AsRef<str>, B: AsRef<str>>(end: &[A], whole: &[B]) -> bool {
    whole.len().checked_sub(end.len()).is_some_and(|skipped| {
        let mut parts = end.iter().zip(&whole[skipped..]);
        parts.all(|(a, b)| a.as_ref() == b.as_ref())
    })
}

/// Decides whether external names may be the checkout's own, for one index.
pub(crate) struct OwnNames<C> {
    checkout: C,
    packages: Option<Rc<Packages>>,
    declarations: HashMap<(Family, String), Rc<[Own]>>,
    /// Java: the package that a file declares.
    java: HashMap<String, JavaPackage>,
    /// Rust: the type of the `impl` block at a place.
    blocks: HashMap<(String, usize), Option<String>>,
    /// Rust: what [`Self::only_a_type`] found, by crate and name.
    types: HashMap<(String, String), bool>,
    answers: HashMap<String, HashMap<String, bool>>,
}

impl<C: Checkout> OwnNames<C> {
    pub(crate) fn new(checkout: C) -> Self {
        Self {
            checkout,
            packages: None,
            declarations: HashMap::new(),
            java: HashMap::new(),
            blocks: HashMap::new(),
            types: HashMap::new(),
            answers: HashMap::new(),
        }
    }

    /// Whether the external `symbol` of a call written with the lookup name `called` may mean a
    /// declaration of the checkout. `check` is asked for each declaration compared, and its error
    /// ends the answer.
    pub(crate) fn may_be_own(
        &mut self,
        symbol: &str,
        called: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        if let Some(known) = self.answers.get(symbol).and_then(|by| by.get(called)) {
            return Ok(*known);
        }
        let own = match read(symbol) {
            Read::Unreadable => true,
            Read::Place => false,
            Read::Name(external) => self.any_fits(&external, called, check)?,
        };
        let answers = self.answers.entry(symbol.to_owned()).or_default();
        answers.insert(called.to_owned(), own);
        Ok(own)
    }

    fn any_fits(
        &mut self,
        external: &External,
        called: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        if external.family == Family::Rust
            && external
                .version
                .starts_with("https://github.com/rust-lang/rust/library/")
        {
            return Ok(false);
        }
        let packages = self.packages(check)?;
        if external.family == Family::Python
            && external.package == "python-stdlib"
            && !packages.python.is("python-stdlib")
        {
            return Ok(false);
        }
        // A default export has no name to compare.
        if external.family == Family::JavaScript && external.own == "default" {
            let mut npm = packages.npm.values();
            return Ok(npm.any(|package| package.is(&external.package)));
        }
        let names = [external.own.as_str(), called];
        for name in &names[..1 + usize::from(external.own != called)] {
            for own in self.named(external.family, name, check)?.iter() {
                check()?;
                let fits = match external.family {
                    Family::JavaScript => javascript(external, own, called, &packages),
                    Family::Python => python(external, own, &packages),
                    Family::Java => self.java(external, own, check)?,
                    Family::Rust => self.rust(external, own, &packages, check)?,
                };
                if fits {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn packages(&mut self, check: &mut dyn FnMut() -> Result<()>) -> Result<Rc<Packages>> {
        if let Some(packages) = &self.packages {
            return Ok(packages.clone());
        }
        let packages = Rc::new(Packages::new(&self.checkout.manifests()?, check)?);
        self.packages = Some(packages.clone());
        Ok(packages)
    }

    fn named(
        &mut self,
        family: Family,
        name: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Rc<[Own]>> {
        let key = (family, name.to_owned());
        if let Some(known) = self.declarations.get(&key) {
            return Ok(known.clone());
        }
        let mut found = self.checkout.declarations(family, name, check)?;
        for own in &mut found {
            own.name = normal(family, std::mem::take(&mut own.name));
            for (_, name) in &mut own.around {
                *name = name.take().map(|name| normal(family, name));
            }
        }
        let found: Rc<[Own]> = found.into();
        self.declarations.insert(key, found.clone());
        Ok(found)
    }

    /// Java: the file declares the same package, and the outermost type is the same.
    fn java(
        &mut self,
        external: &External,
        own: &Own,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        let class = external
            .names
            .iter()
            .find(|part| part.suffix == Suffix::Type);
        if class.is_none_or(|class| own.outermost() != Some(class.name.as_str())) {
            return Ok(false);
        }
        if !self.java.contains_key(&own.path) {
            let package = java_package(&self.checkout.source(own)?, check)?;
            self.java.insert(own.path.clone(), package);
        }
        Ok(match &self.java[&own.path] {
            JavaPackage::Declared(package) => *package == external.place,
            // The comparison is cut short, so the name counts as fitting.
            JavaPackage::TooLong => true,
            JavaPackage::Unreadable => {
                let mut folder: Vec<_> = own.path.split('/').collect();
                folder.pop();
                ends(&external.place, &folder)
            }
        })
    }

    /// Rust: the crate is the same, and so is the type that a method is declared for.
    fn rust(
        &mut self,
        external: &External,
        own: &Own,
        packages: &Packages,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        let of = external_type(external);
        let Some(Package::Named(name)) = nearest(&packages.cargo, &own.path, |_| true) else {
            // The crate isn't known: the module and both names decide.
            return Ok(external.own == own.name
                && rust_place(external, own)
                && match self.rust_type(own)? {
                    Declared::For(declared) => declared == of,
                    Declared::Alone => own.name == of,
                    Declared::Unclear => false,
                });
        };
        Ok(*name == external.package
            && match self.rust_type(own)? {
                Declared::For(declared) => {
                    declared == of || !self.only_a_type(&declared, name, packages, check)?
                }
                Declared::Alone | Declared::Unclear => true,
            })
    }

    fn rust_type(&mut self, own: &Own) -> Result<Declared> {
        if let Some(block) = &own.implementation {
            let place = (own.path.clone(), block.start);
            let name = match self.blocks.get(&place) {
                Some(name) => name.clone(),
                None => {
                    let source = self.checkout.source(own)?;
                    let name = source.get(block.clone()).and_then(impl_type);
                    let name = name.map(|name| normal(Family::Rust, name));
                    self.blocks.insert(place, name.clone());
                    name
                }
            };
            return Ok(name.map_or(Declared::Unclear, Declared::For));
        }
        Ok(match own.around.last() {
            Some((kind, Some(name))) if kind == "type" => Declared::For(name.clone()),
            _ => Declared::Alone,
        })
    }

    /// Whether `name` is a struct, enum, union or trait of the crate, and no alias there.
    fn only_a_type(
        &mut self,
        name: &str,
        krate: &str,
        packages: &Packages,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        let key = (krate.to_owned(), name.to_owned());
        if let Some(known) = self.types.get(&key) {
            return Ok(*known);
        }
        let mut found = false;
        for own in self.named(Family::Rust, name, check)?.iter() {
            check()?;
            let package = nearest(&packages.cargo, &own.path, |_| true);
            if own.kind != "type" || !package.is_some_and(|package| package.is(krate)) {
                continue;
            }
            let source = self.checkout.source(own)?;
            found = !source.get(own.range.clone()).is_none_or(is_alias);
            if !found {
                break;
            }
        }
        self.types.insert(key, found);
        Ok(found)
    }
}

/// What a Rust declaration is declared for.
enum Declared {
    /// The type of its `impl` block, or the type or trait it is written in.
    For(String),
    /// An `impl` block whose type has no name to compare.
    Unclear,
    Alone,
}

fn javascript(external: &External, own: &Own, called: &str, packages: &Packages) -> bool {
    let names = &external.names;
    let path: Vec<&str> = own.path.split('/').collect();
    let (Some((file, folder)), Some((own_file, own_folder))) =
        (external.place.split_last(), path.split_last())
    else {
        return false;
    };
    let outermost = own.outermost();
    let same_name = external.own == own.name;
    let within = |parts: &[Part]| {
        parts
            .iter()
            .any(|part| Some(part.name.as_str()) == outermost)
    };
    // The declaration can lack namespaces from the start of the external name.
    let first = names
        .iter()
        .position(|part| part.suffix != Suffix::Namespace);
    let first = first.unwrap_or(names.len() - 1);
    let both = same_name && within(&names[..=first]);
    let same_stem = stem(file) == Some(stem(own_file).unwrap_or(own_file));
    if external.package.is_empty() {
        return both && same_stem;
    }
    let library = external.package == "typescript"
        && folder == ["lib"]
        && file.starts_with("lib.")
        && file.ends_with("d.ts");
    // The nearest one with a name. A manifest that can't be read may have one, so the package is
    // unknown then.
    let package = nearest(&packages.npm, &own.path, |package| {
        *package != Package::Unnamed
    });
    let unreadable = package == Some(&Package::Unreadable);
    if !library && package.is_some_and(|own| own.is(&external.package)) {
        if same_name && within(names) {
            return true;
        }
        // Build output can give the outermost declaration another name.
        if !DECLARATION_FILES
            .iter()
            .any(|ending| file.ends_with(ending))
        {
            return false;
        }
        let constructor = usize::from(names[names.len() - 1].name == "<constructor>");
        let kind = match names[first].suffix {
            Suffix::Type => "type",
            Suffix::Method => "function",
            _ => "variable",
        };
        return same_name
            || (names.len() == first + 1 + constructor
                && outermost == Some(own.name.as_str())
                && own.name == called
                && own.kind == kind);
    }
    both && (file == own_file || (unreadable && same_stem))
        && (ends(folder, own_folder) || ends(own_folder, folder))
}

/// Python: the module is the file's, or the end of its path, and the outermost name is the same.
fn python(external: &External, own: &Own, packages: &Packages) -> bool {
    let path = own.path.strip_suffix(".pyi");
    let path = path.or(own.path.strip_suffix(".py")).unwrap_or(&own.path);
    if own.outermost() != external.names.first().map(|part| part.name.as_str()) {
        return false;
    }
    let mut whole: Vec<&str> = path.split('/').collect();
    let root = crate::scip_raw::python_root(&packages.python_roots, &own.path);
    let above = root.split('/').filter(|part| !part.is_empty()).count();
    if whole.last() == Some(&"__init__") {
        whole.pop();
    }
    let below = whole.get(above..).unwrap_or_default();
    let project = external.package == "trellis-workspace"
        || packages.python.is(&external.package)
        || packages.python == Package::Unreadable;
    (external.place.len() == below.len() && ends(&external.place, below))
        || (ends(&external.place, &whole) && (external.place.len() > 1 || project))
}

/// The type that a method of an external Rust name belongs to, or its first name.
fn external_type(external: &External) -> &str {
    let names = &external.names;
    let of = match names.get(1) {
        Some(of) if names[0].name == "impl" && of.suffix == Suffix::TypeParameter => &of.name,
        _ => &names[0].name,
    };
    let mut of = of.trim_start_matches('&').trim_start();
    if of.starts_with('\'') {
        of = of.split_once(' ').map_or(of, |(_, of)| of);
    }
    let of = of.strip_prefix("mut ").unwrap_or(of);
    let end = of.find(|character: char| character == '<' || character.is_whitespace());
    let of = &of[..end.unwrap_or(of.len())];
    let of = of.rsplit("::").next().unwrap_or_default();
    of.strip_prefix("r#").unwrap_or(of)
}

/// Whether the module of an external Rust name is where `own` is, by the end of its path. A
/// module's name is an identifier too, and that of its file has no `r#`.
fn rust_place(external: &External, own: &Own) -> bool {
    let normal = |part: &str| normal(Family::Rust, part.to_owned());
    let path = own.path.strip_suffix(".rs").unwrap_or(&own.path);
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts[parts.len() - 1];
    if external.place.is_empty() {
        return matches!(file, "lib" | "main") && own.namespaces().next().is_none();
    }
    if matches!(file, "lib" | "main" | "mod") {
        parts.pop();
    }
    parts.retain(|part| *part != "src");
    parts.extend(own.namespaces());
    let parts: Vec<_> = parts.into_iter().map(normal).collect();
    let place: Vec<_> = external.place.iter().map(|part| normal(part)).collect();
    ends(&place, &parts)
}

/// The first item of a Rust text.
fn rust_item<T>(text: &[u8], read: impl FnOnce(tree_sitter::Node<'_>) -> Option<T>) -> Option<T> {
    let text = std::str::from_utf8(text).ok()?;
    let crate::measured_parse::Parse::Tree(tree) = crate::measured_parse::parse(text, None).ok()?
    else {
        return None;
    };
    let mut cursor = tree.walk();
    let mut items = tree.root_node().named_children(&mut cursor);
    read(items.find(|node| node.kind().ends_with("_item") && node.kind() != "attribute_item")?)
}

/// The last name of the type that an `impl` block is for. `None` if it has none to compare, as
/// `dyn Reader` or a macro's variable.
fn impl_type(block: &[u8]) -> Option<String> {
    let header = &block[..block.iter().position(|byte| *byte == b'{')?];
    let block = [header, b"{}"].concat();
    rust_item(&block, |item| {
        if item.kind() != "impl_item" || item.has_error() {
            return None;
        }
        let mut node = item.child_by_field_name("type")?;
        loop {
            node = match node.kind() {
                "type_identifier" | "primitive_type" => break,
                "reference_type" | "generic_type" => node.child_by_field_name("type")?,
                "scoped_type_identifier" => node.child_by_field_name("name")?,
                _ => return None,
            };
        }
        String::from_utf8(block.get(node.byte_range())?.to_owned()).ok()
    })
}

/// Whether a Rust declaration is a `type` alias, or can't be read.
fn is_alias(text: &[u8]) -> bool {
    rust_item(text, |item| Some(item.kind() == "type_item")).unwrap_or(true)
}

/// What a Java source says about its package.
enum JavaPackage {
    /// Its parts, empty for none.
    Declared(Vec<String>),
    /// An error in the source can hide the line.
    Unreadable,
    /// The name has more parts than are read.
    TooLong,
}

fn java_package(source: &[u8], check: &mut dyn FnMut() -> Result<()>) -> Result<JavaPackage> {
    let grammar = tree_sitter_java::LANGUAGE.into();
    let Some(tree) = crate::measured_parse::parse_checked(&grammar, source, check)? else {
        return Ok(JavaPackage::Unreadable);
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        check()?;
        if child.kind() == "package_declaration" {
            if child.has_error() {
                return Ok(JavaPackage::Unreadable);
            }
            let parts = java_path(child, source, check)?;
            return Ok(parts.map_or(JavaPackage::TooLong, JavaPackage::Declared));
        }
    }
    let hidden = root.has_error() && source.windows(7).any(|word| word == b"package");
    Ok(if hidden {
        JavaPackage::Unreadable
    } else {
        JavaPackage::Declared(Vec::new())
    })
}

/// The parts of the dotted name in `declared`. `None` past the bound.
fn java_path(
    declared: tree_sitter::Node<'_>,
    source: &[u8],
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Option<Vec<String>>> {
    let mut parts = Vec::new();
    let mut pending = vec![(declared, 0)];
    while let Some((node, depth)) = pending.pop() {
        check()?;
        if depth > crate::syntax_bounds::DEPTH {
            return Ok(None);
        }
        if node.kind() == "identifier" {
            let name = source.get(node.byte_range()).unwrap_or_default();
            parts.push(String::from_utf8_lossy(name).into_owned());
            continue;
        }
        let mut cursor = node.walk();
        let names = node.named_children(&mut cursor);
        let names = names.filter(|n| matches!(n.kind(), "identifier" | "scoped_identifier"));
        let names: Vec<_> = names.map(|name| (name, depth + 1)).collect();
        pending.extend(names.into_iter().rev());
    }
    Ok(Some(parts))
}

#[cfg(test)]
#[path = "own_names_tests.rs"]
mod tests;
