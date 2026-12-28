use super::*;

/// One declaration, its file's source and the captured manifests.
#[derive(Clone, Default)]
struct One {
    own: Own,
    source: &'static str,
    manifests: Vec<(&'static str, &'static str)>,
    /// Rust types of the crate, by their source.
    types: Vec<(&'static str, &'static str)>,
}

impl Checkout for One {
    fn declarations(
        &mut self,
        family: Family,
        name: &str,
        _: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<Own>> {
        let mut found: Vec<_> = Some(&self.own)
            .filter(|own| normal(family, own.name.clone()) == name)
            .cloned()
            .into_iter()
            .collect();
        for (at, (path, source)) in self.types.iter().enumerate() {
            let word = |part: &str| part.trim_end_matches(';') == name;
            if source.split(' ').take(3).any(word) {
                found.push(Own {
                    path: (*path).to_owned(),
                    kind: "type".to_owned(),
                    name: name.to_owned(),
                    language: at.to_string(),
                    range: 0..source.len(),
                    ..Own::default()
                });
            }
        }
        Ok(found)
    }
    fn manifests(&mut self) -> Result<BTreeMap<String, Vec<u8>>> {
        let bytes = |text: &str| text.as_bytes().to_vec();
        let all = self.manifests.iter();
        Ok(all
            .map(|(p, text)| ((*p).to_owned(), bytes(text)))
            .collect())
    }
    fn source(&mut self, own: &Own) -> Result<Rc<[u8]>> {
        let of_type = own.language.parse::<usize>();
        let source = of_type.map_or(self.source, |at| self.types[at].1);
        Ok(source.as_bytes().into())
    }
}

/// A declaration at `path`, whose display name is `name` (`Outer::own`).
fn at(path: &str, name: &str, kind: &str) -> One {
    let mut names: Vec<&str> = name.split("::").collect();
    let own = names.pop().unwrap();
    let around = names.iter().map(|part| match part.strip_prefix("mod ") {
        Some(part) => ("namespace".to_owned(), Some(part.to_owned())),
        None => ("type".to_owned(), Some((*part).to_owned())),
    });
    One {
        own: Own {
            path: path.to_owned(),
            kind: kind.to_owned(),
            name: own.to_owned(),
            around: around.collect(),
            ..Own::default()
        },
        ..One::default()
    }
}

impl One {
    fn with(mut self, path: &'static str, text: &'static str) -> Self {
        self.manifests.push((path, text));
        self
    }
    fn source(mut self, source: &'static str) -> Self {
        self.source = source;
        self
    }
    /// A Rust method in the `impl` block that is its source.
    fn implementation(mut self, source: &'static str) -> Self {
        self.source = source;
        self.own.implementation = Some(0..source.len());
        self
    }
    #[track_caller]
    fn fits(&self, expected: bool, symbol: &str) {
        self.fits_called(expected, symbol, &self.own.name.clone());
    }
    #[track_caller]
    fn fits_called(&self, expected: bool, symbol: &str, called: &str) {
        let found = OwnNames::new(self.clone()).may_be_own(symbol, called, &mut || Ok(()));
        assert_eq!(found.unwrap(), expected, "{symbol} for {:?}", self.own);
    }
}

const P: (&str, &str) = ("package.json", r#"{"name":"p"}"#);
const UNNAMED: (&str, &str) = ("package.json", r#"{"private":true}"#);
const BAD: (&str, &str) = ("package.json", "{");

fn npm(package: (&'static str, &'static str), path: &str, name: &str, kind: &str) -> One {
    at(path, name, kind).with(package.0, package.1)
}

#[test]
fn a_javascript_name_written_with_escapes_is_the_same_name() {
    let run = npm(P, "src/data.js", r"\u0058::r\u0075n", "method");
    for name in ["X#run().", r"`\u0058`#`r\u0075n`()."] {
        let symbol = format!("scip-typescript npm p 1.0.0 dist/`index.d.ts`/{name}");
        run.fits_called(true, &symbol, "run");
    }
}

#[test]
fn a_python_name_is_the_same_in_every_compatible_spelling() {
    let app = "scip-python python app 1";
    for (own, external, called) in [
        ("o\u{fb00}er", "offer().", "offer"),
        ("offer", "`o\u{fb00}er`().", "offer"),
        ("O\u{fb00}er::run", "Offer#run().", "run"),
        ("Offer::run", "`O\u{fb00}er`#run().", "run"),
        ("O\u{fb00}er", "Offer#`__\u{ff49}nit__`().", "Offer"),
    ] {
        let one = at("worker.py", own, "function");
        one.fits_called(true, &format!("{app} worker/{external}"), called);
        // A module is a file, whose name isn't changed.
        one.fits_called(false, &format!("{app} `w\u{ff4f}rker`/{external}"), called);
    }
    at("worker.py", "o\u{fb00}er", "function").fits_called(
        false,
        &format!("{app} worker/Other#offer()."),
        "offer",
    );
}

#[test]
fn a_rust_name_is_the_same_raw_and_composed() {
    // The crate isn't known, so the module and both names are compared.
    let rust = |path, name| at(path, name, "function").with("Cargo.toml", "[package\n");
    let app = "rust-analyzer cargo app 0.1.0";
    for name in ["match().", "`r#match`()."] {
        let symbol = format!("{app} {name}");
        rust("src/lib.rs", "r#match").fits_called(true, &symbol, "match");
    }
    for module in ["async", "`r#async`"] {
        let symbol = format!("{app} {module}/go().");
        rust("src/async.rs", "go").fits(true, &symbol);
        rust("src/async/mod.rs", "go").fits(true, &symbol);
        rust("src/lib.rs", "mod r#async::go").fits(true, &symbol);
        // Files and folders are compared as they are named.
        rust("src/r#async.rs", "go").fits(false, &symbol);
        rust("src/r#async/mod.rs", "go").fits(false, &symbol);
    }
    let composed = format!("{app} `caf\u{e9}`().");
    rust("src/lib.rs", "cafe\u{301}").fits_called(true, &composed, "caf\u{e9}");
    // The type of an `impl` block, in a crate that is known.
    let mut run = at("data/src/lib.rs", "run", "method").with(DATA.0, DATA.1);
    run = run.implementation("impl r#Actual { fn run() {} }");
    run.types = vec![("data/src/lib.rs", "pub struct Actual;")];
    for (of, fits) in [("Actual", true), ("`r#Actual`", true), ("Other", false)] {
        run.fits(
            fits,
            &format!("rust-analyzer cargo data 0.1.0 impl#[{of}]run()."),
        );
    }
}

#[test]
fn a_typescript_name_of_the_same_package_fits_by_its_names() {
    let data = npm(P, "src/data.ts", "plain", "function");
    data.fits(true, "scip-typescript npm p 1.0.0 src/`data.ts`/plain().");
    data.fits(true, "scip-typescript npm p 1.0.0 lib/`old.ts`/plain(+1).");
    data.fits(
        false,
        "scip-typescript npm q 1.0.0 dist/`index.d.ts`/plain().",
    );
    let nested = npm(P, "packages/b/src/data.ts", "plain", "function");
    let nested = nested.with("packages/b/package.json", r#"{"type":"module"}"#);
    nested.fits(true, "scip-typescript npm p 1.0.0 src/`other.ts`/plain().");
    let run = npm(P, "src/lib.ts", "Foo::run", "method");
    run.fits(
        true,
        "scip-typescript npm p 1.0.0 src/`other.ts`/Foo#run().",
    );
    run.fits(
        true,
        "scip-typescript npm p 1.0.0 src/`a.ts`/Foo#`<get>run`().",
    );
    // Whole parts are compared, and only those after the file.
    run.fits(
        false,
        "scip-typescript npm p 1.0.0 src/`other.ts`/BarFoo#run().",
    );
    run.fits(
        false,
        "scip-typescript npm p 1.0.0 Foo/`other.ts`/Bar#run().",
    );
    run.fits(
        true,
        "scip-typescript npm p 1.0.0 dist/`lib.d.ts`/Public#run().",
    );
    run.fits(
        false,
        "scip-typescript npm p 1.0.0 dist/`lib.d.ts`/Public#stop().",
    );
    run.fits(
        false,
        "scip-typescript npm p 1.0.0 dist/`lib.d.ts`/publicRun().",
    );
    run.fits(true, "scip-typescript npm p 1.0.0 `lib.ts`/default.");
    run.fits(false, "scip-typescript npm debug 4.3.4 `lib.js`/default.");
    run.fits(false, "scip-typescript npm p 1.0.0 src/`lib.ts`/");
    run.fits(true, "scip-typescript npm p 1.0.0 run");
}

#[test]
fn build_output_can_rename_a_top_level_declaration_of_the_same_kind() {
    for (name, kind) in [
        ("Public#`<constructor>`().", "type"),
        ("Public#", "type"),
        ("publicRun().", "function"),
        ("publicRun(+1).", "function"),
        ("hc.", "variable"),
    ] {
        for own in ["type", "function", "variable", "field"] {
            let local = npm(P, "src/lib.ts", "Local", own);
            let symbol = format!("scip-typescript npm p 1.0.0 dist/`lib.d.ts`/{name}");
            local.fits(own == kind, &symbol);
            local.fits_called(false, &symbol, "other");
            local.fits(false, &symbol.replace(".d.ts", ".ts"));
        }
    }
}

#[test]
fn a_typescript_name_of_another_package_needs_the_file_and_both_names() {
    let data = npm(P, "lib/data.ts", "plain", "function");
    data.fits(true, "scip-typescript npm old 1.0.0 `data.ts`/plain().");
    data.fits(true, "scip-typescript npm q 1 x/lib/`data.ts`/plain().");
    data.fits(false, "scip-typescript npm q 1 x/`data.ts`/plain().");
    data.fits(false, "scip-typescript npm q 1 `data.js`/plain().");
    data.fits(false, "scip-typescript npm q 1 `data.ts`/Box#plain().");
    // TypeScript's own library is no package of the checkout, whatever its name.
    let get = npm(P, "src/a.ts", "Map::get", "method");
    let get = get.with("src/package.json", r#"{"name":"typescript"}"#);
    get.fits(
        false,
        "scip-typescript npm typescript 5.9.3 lib/`lib.es5.d.ts`/Map#get().",
    );
    // A manifest that can't be read: file endings don't count.
    let broken = npm(BAD, "src/my-dir/a.ts", "Foo::run", "method");
    broken.fits(
        true,
        "scip-typescript npm p 1.0.0 src/`my-dir`/`a.d.ts`/Foo#run(+1).",
    );
    broken.fits(
        false,
        "scip-typescript npm p 1.0.0 dist/`a.d.ts`/Foo#run().",
    );
    broken.fits(
        false,
        "scip-typescript npm p 1.0.0 src/`my-dir`/`a.ts`/Bar#run().",
    );
}

#[test]
fn a_manifest_that_cant_be_read_hides_the_name_above_it() {
    let build = "scip-typescript npm p 1.0.0 dist/`public.d.ts`/publicRun().";
    for (nearer, fits) in [
        (r#"{"type":"module"}"#, true),
        (r#"{"name":"q"}"#, false),
        ("{", false),
    ] {
        let run = npm(P, "pkg/lib.ts", "run", "function").with("pkg/package.json", nearer);
        run.fits(fits, build);
        run.fits(fits, &build.replace("publicRun", "run"));
        // Where and what it is called still decide.
        run.fits(true, "scip-typescript npm p 1.0.0 pkg/`lib.ts`/run().");
    }
    // Also when manifests without a name are nearer.
    let inner = npm(P, "pkg/inner/lib.ts", "run", "function")
        .with("pkg/inner/package.json", r#"{"type":"module"}"#)
        .with("pkg/package.json", "{");
    inner.fits(false, build);
    inner.fits(false, &build.replace("publicRun", "run"));
    inner.fits(
        true,
        "scip-typescript npm p 1.0.0 pkg/inner/`lib.d.ts`/run().",
    );
}

#[test]
fn a_check_that_fails_ends_the_answer() {
    let run = npm(P, "src/lib.ts", "run", "function");
    let symbol = "scip-typescript npm other 1.0.0 `other.ts`/run().";
    let mut names = OwnNames::new(run);
    for allowed in 0..3 {
        let mut left = allowed;
        let answer = names.may_be_own(symbol, "run", &mut || {
            anyhow::ensure!(left > 0, "stopped");
            left -= 1;
            Ok(())
        });
        // One step for the manifest and one for the declaration.
        assert_eq!(answer.is_ok(), allowed == 2, "{allowed}: {answer:?}");
    }
    assert!(!names.may_be_own(symbol, "run", &mut || Ok(())).unwrap());
}

#[test]
fn a_typescript_name_without_a_package_needs_the_file_name_and_both_names() {
    for package in [P, UNNAMED, BAD] {
        let worker = npm(package, "src/worker.ts", "run", "function");
        worker.fits(true, "scip-typescript npm . . `worker.d.ts`/run().");
        worker.fits(false, "scip-typescript npm . . `other.d.ts`/run().");
        let own = npm(package, "src/index.ts", "get", "function");
        own.fits(
            false,
            "scip-typescript npm . . `index.d.ts`/LRUCache#get().",
        );
        own.fits(
            false,
            "scip-typescript npm . . `index.d.ts`/ns/LRUCache#get().",
        );
        own.fits(false, "scip-typescript npm . . `index.js`/default.");
        let nested = npm(package, "src/a.ts", "mod C::nested", "function");
        nested.fits(true, "scip-typescript npm . . src/`a.ts`/A/B/C/nested().");
        let window = npm(package, "src/a.ts", "Window::go", "method");
        window.fits(
            true,
            "scip-typescript npm . . src/`a.ts`/global/Window#go().",
        );
        let hello = npm(package, "src/types.d.ts", "mod a/b.js::hello", "function");
        for quoted in ["\"a/b.js\"", "'a/b.js'"] {
            let symbol = format!("scip-typescript npm . . src/`types.d.ts`/`{quoted}`/hello().");
            hello.fits(true, &symbol);
        }
    }
}

const PROJECT: (&str, &str) = ("pyproject.toml", "[project]\nname = \"app\"\n");

#[test]
fn a_python_name_fits_by_its_module_and_outermost_name() {
    let python = |path, name| at(path, name, "function").with(PROJECT.0, PROJECT.1);
    let open = python("pkg/data.py", "Box::open");
    open.fits(
        true,
        "scip-python python trellis-workspace 0 `pkg.data`/Box#open().",
    );
    open.fits(true, "scip-python python other 0 `pkg.data`/Box#open().");
    open.fits(false, "scip-python python other 0 `pkg.data`/Bag#open().");
    open.fits(false, "scip-python python other 0 `a.pkg.data`/Box#open().");
    open.fits(false, "scip-python python other 0 `pkg.data`/__init__:");
    python("lib/pkg/data.pyi", "run").fits(true, "scip-python python x 1 `pkg.data`/run().");
    python("src/pkg/__init__.py", "run").fits(true, "scip-python python x 1 pkg/run().");
    let nested = python("packages/helper/worker.py", "run");
    nested.fits(true, "scip-python python trellis-workspace 0 worker/run().");
    nested.fits(true, "scip-python python app 0 worker/run().");
    nested.fits(false, "scip-python python other 0 worker/run().");
    let class = at("pkg/data.py", "Box", "type");
    class.fits(true, "scip-python python x 1 `pkg.data`/Box#__init__().");
    // The standard library, unless the project is it.
    let dumps = at("json.py", "dumps", "function");
    let library = "scip-python python python-stdlib 3.13 json/dumps().";
    dumps.fits(false, library);
    let project = "[metadata]\nname = python-stdlib\n";
    dumps.clone().with("setup.cfg", project).fits(true, library);
    // `pyproject.toml` wins.
    dumps
        .clone()
        .with(PROJECT.0, PROJECT.1)
        .with("setup.cfg", project)
        .fits(false, library);
    let unread = at("a/worker.py", "run", "function").with("pyproject.toml", "[project\n");
    unread.fits(true, "scip-python python other 0 worker/run().");
}

#[test]
fn a_java_name_fits_by_its_package_and_outermost_type() {
    let java = |path, name| at(path, name, "method");
    let open = java("src/demo/Data.java", "Data::Box::open");
    let declared = open
        .clone()
        .source("/* a */ package\n  demo /* b */ .inner;\nclass Data {}\n");
    declared.fits(true, "scip-java maven . . demo/inner/Data#Box#open(+2).");
    declared.fits(false, "scip-java maven . . demo/Data#Box#open().");
    declared.fits(false, "scip-java maven . . demo/inner/Other#open().");
    declared.fits(false, "scip-java maven . . demo/inner/");
    // A name with too many parts isn't read to its end, so only the type can rule one out.
    let long = format!("package a{};\nclass Data {{}}\n", ".a".repeat(20_000));
    let long = open.clone().source(long.leak());
    long.fits(true, "scip-java maven . . src/demo/Data#open().");
    long.fits(true, "scip-java maven . . a/a/Data#open().");
    long.fits(false, "scip-java maven . . a/a/Other#open().");
    let class = at("src/App.java", "App", "type").source("class App {}\n");
    class.fits(true, "scip-java maven . . _empty_/App#`<init>`().");
    class.fits(false, "scip-java maven . . app/App#`<init>`().");
    let broken = open.source("package demo inner;\nclass Data {}\n");
    broken.fits(true, "scip-java maven . . src/demo/Data#open().");
    broken.fits(false, "scip-java maven . . other/Data#open().");
}

const DATA: (&str, &str) = ("data/Cargo.toml", "[package]\nname = \"data\"\n");

#[test]
fn a_rust_name_fits_by_its_crate_and_type() {
    let rust = |name, kind| at("data/src/lib.rs", name, kind).with(DATA.0, DATA.1);
    let plain = rust("plain", "function");
    plain.fits(true, "rust-analyzer cargo data 0.1.0 plain().");
    plain.fits(false, "rust-analyzer cargo tokio 1.40.0 plain().");
    plain.fits(false, "rust-analyzer cargo data 0.1.0 plain/");
    let core = "https://github.com/rust-lang/rust/library/core";
    let named = at("src/lib.rs", "iter", "function").with("Cargo.toml", "[package]\nname=\"core\"");
    named.fits(
        false,
        &format!("rust-analyzer cargo core {core} slice/iter()."),
    );
    named.fits(true, "rust-analyzer cargo core 0.1.0 iter().");
    let read = rust("Reader::read", "method");
    let mut read = read;
    read.types = vec![("data/src/lib.rs", "pub trait Reader {}")];
    read.fits(true, "rust-analyzer cargo data 0.1.0 Reader#read().");
    read.fits(false, "rust-analyzer cargo data 0.1.0 Writer#read().");
    let run = |header, types: &[(&'static str, &'static str)]| {
        let mut run = rust("run", "method").implementation(header);
        run.types = types.to_vec();
        run
    };
    let actual = "rust-analyzer cargo data 0.1.0 impl#[Actual]run().";
    let other = ("data/src/lib.rs", "pub struct Other;");
    let block = "impl<'a> Reader for &'a mut super::Other<u8> { fn run() {} }";
    run(block, &[other]).fits(false, actual);
    run(block, &[other]).fits(true, &actual.replace("Actual", "`&'a super::Other<T>`"));
    // An alias, a type of another crate, `dyn` and a macro's variable can't be compared.
    run(block, &[other, ("data/src/a.rs", "type Other = Actual;")]).fits(true, actual);
    run(block, &[("src/lib.rs", "pub struct Other;")]).fits(true, actual);
    run("impl dyn Reader { fn run() {} }", &[other]).fits(true, actual);
    run("impl $name { fn run() {} }", &[other]).fits(true, actual);
}

#[test]
fn a_rust_name_of_an_unknown_crate_needs_the_module_and_both_names() {
    let rust = |path, name| at(path, name, "function").with("Cargo.toml", "[package\n");
    let open = "rust-analyzer cargo app 0.1.0 util/open().";
    let root = "rust-analyzer cargo app 0.1.0 open().";
    for (path, name, by_module, by_root) in [
        ("src/util.rs", "open", true, false),
        ("src/util/mod.rs", "open", true, false),
        ("src/lib.rs", "mod util::open", true, false),
        ("src/lib.rs", "open", false, true),
    ] {
        rust(path, name).fits(by_module, open);
        rust(path, name).fits(by_root, root);
    }
    let connection = "rust-analyzer cargo rusqlite 0.31.0 impl#[Connection]open().";
    rust("src/lib.rs", "open").fits(false, connection);
    let config = rust("src/http/config.rs", "config").implementation("impl super::State { }");
    config.fits(
        true,
        "rust-analyzer cargo app 0.1.0 http/config/impl#[`super::State`]config().",
    );
}
