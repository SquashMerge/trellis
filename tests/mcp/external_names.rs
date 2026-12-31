#![cfg(feature = "test-support")]
//! #1982: evidence that leaves a file out stores a call into it as external. Such a call is no
//! proof against a declaration that its name may mean, for `callers` and for a forbidden call.
use crate::explore_catalog::{Checkout, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use crate::semantic_batch_support::{BatchFixture, DocSpec};
use serde_json::json;
use std::{sync::Arc, sync::atomic::AtomicBool};
use trellis::{
    semantic_batch::{BatchLimits, testing},
    store::{Store, topology::WorkspaceIdentity},
};

/// The only call is the first `name(` of the first file, and `symbol` is what the evidence
/// calls it. The evidence covers that file alone.
struct Case {
    what: &'static str,
    producer: &'static str,
    files: &'static [(&'static str, &'static str)],
    name: &'static str,
    symbol: &'static str,
    target: &'static str,
    ours: bool,
}

const NPM: (&str, &str) = ("package.json", r#"{"name":"p","version":"1.0.0"}"#);
/// An app without a name, which is common.
const UNNAMED: (&str, &str) = ("package.json", r#"{"private":true,"type":"module"}"#);
const GET_TS: &str = "import { LRUCache } from \"lru-cache\";\nexport function use(c: LRUCache<string, 1>) { return c.get(\"a\"); }\n";
const COUNTERS_TS: &str = "export class Counters {\n  get() { return 1; }\n}\n";
const TEXT_TS: &str = "import type { Context } from \"./context\";\nexport function use(c: Context) { return c.text(\"a\"); }\n";
const CONTEXT_TS: &str =
    "export class Context {\n  get text() { return (value: string) => value; }\n}\n";
const NEW_TS: &str = "import Local from \"p\";\nexport function use() { return new Local(); }\n";
const BOX_USE_TS: &str =
    "import { ReviewBox } from \"./data\";\nexport function use() { return new ReviewBox(1); }\n";
const BOX_TS: &str = "export class ReviewBox {\n  constructor(readonly size: number) {}\n}\n";
const LOCAL_TS: &str = "export default class Local {}\n";
const GO_TS: &str = "import { go } from \"p\";\nexport function use() { return go(); }\n";
const NESTED_TS: &str =
    "import { A } from \"./a\";\nexport function use() { return A.B.C.reviewNested(); }\n";
const A_TS: &str = "export namespace A.B.C {\n  export function reviewNested() { return 1; }\n}\n";
const WINDOW_TS: &str = "export function use() { return window.reviewGo(); }\n";
const GLOBAL_TS: &str =
    "export {};\ndeclare global {\n  interface Window { reviewGo(): number }\n}\n";
const HC_TS: &str = "import { hc } from \"./client\";\nexport function use() { return hc(); }\n";
const OPEN_RS: &str = "pub fn go() { rusqlite::Connection::open(\"a\"); }\n";
const FIXTURE_OPEN_RS: &str = "pub fn open() {}\n";
/// A manifest that doesn't parse.
const BROKEN: (&str, &str) = ("fixtures/bad/Cargo.toml", "[package\nname = \n");
const WORKER_PY: &str =
    "from worker import review_plain\n\n\ndef use():\n    return review_plain()\n";
const PLAIN_TS: &str = "export function reviewPlain() { return 1; }\n";
const USE_TS: &str =
    "import { reviewPlain } from \"./data\";\nexport function use() { return reviewPlain(); }\n";
const RUN_TS: &str =
    "import { Public } from \"p/api\";\nexport function use(x: Public) { return x.run(); }\n";
const FACADE_TS: &str = "class Local {\n  run() { return 1; }\n}\nexport { Local as Public };\n";
const USE_PY: &str =
    "from pkg.data import review_plain\n\n\ndef use():\n    return review_plain()\n";
const PLAIN_PY: &str = "def review_plain():\n    return 1\n";
const USE_JAVA: &str = "package app;\nclass Use {\n  int use() { return demo.Data.plain(); }\n}\n";
const PLAIN_JAVA: &str =
    "package demo;\npublic class Data {\n  public static int plain() { return 1; }\n}\n";
const APP: (&str, &str) = (
    "Cargo.toml",
    "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
);
const DATA: (&str, &str) = (
    "data/Cargo.toml",
    "[package]\nname = \"data\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
);
const FOO_USE_TS: &str =
    "import { Foo } from \"./lib\";\nexport function use(x: Foo) { return x.run(); }\n";
const FOO_TS: &str = "export class Foo {\n  run() { return 1; }\n}\n";
const HELLO_TS: &str =
    "import { hello } from \"my-ambient\";\nexport function use() { return hello(); }\n";
const AMBIENT_TS: &str = "declare module \"my-ambient\" {\n  export function hello(): number;\n}\n";
const AMBIENT_SINGLE_TS: &str =
    "declare module 'my-ambient' {\n  export function hello(): number;\n}\n";
const SETUP_CFG: (&str, &str) = ("setup.cfg", "[metadata]\nname = mypkg\nversion = 1\n");

const CASES: &[Case] = &[
    Case {
        what: "a TypeScript file left out",
        producer: "scip-typescript",
        files: &[("src/use.ts", USE_TS), ("src/data.ts", PLAIN_TS), NPM],
        name: "reviewPlain",
        symbol: "scip-typescript npm p 1.0.0 src/`data.ts`/reviewPlain().",
        target: "src/data.ts::reviewPlain",
        ours: true,
    },
    Case {
        what: "an absolute `paths` entry that leads into the real checkout",
        producer: "scip-typescript",
        files: &[("use.ts", USE_TS), ("data.ts", PLAIN_TS)],
        name: "reviewPlain",
        symbol: "scip-typescript npm parent-package 1.2.3 checkout/`data.ts`/reviewPlain().",
        target: "data.ts::reviewPlain",
        ours: true,
    },
    Case {
        what: "a package renamed since the evidence was made",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", USE_TS),
            ("lib/data.ts", PLAIN_TS),
            (
                "lib/package.json",
                r#"{"name":"new-lib","version":"1.0.0"}"#,
            ),
        ],
        name: "reviewPlain",
        symbol: "scip-typescript npm old-lib 1.0.0 `data.ts`/reviewPlain().",
        target: "lib/data.ts::reviewPlain",
        ours: true,
    },
    Case {
        what: "the package's build output names the class differently",
        producer: "scip-typescript",
        files: &[("src/use.ts", RUN_TS), ("src/lib.ts", FACADE_TS), NPM],
        name: "run",
        symbol: "scip-typescript npm p 1.0.0 dist/`index.d.ts`/Public#run().",
        target: "src/lib.ts::Local::run",
        ours: true,
    },
    Case {
        what: "another package's class with the same method",
        producer: "scip-typescript",
        files: &[("src/use.ts", RUN_TS), ("src/lib.ts", FACADE_TS), NPM],
        name: "run",
        symbol: "scip-typescript npm other 1.0.0 dist/`index.d.ts`/Public#run().",
        target: "src/lib.ts::Local::run",
        ours: false,
    },
    Case {
        what: "TypeScript's own library",
        producer: "scip-typescript",
        files: &[("src/use.ts", RUN_TS), ("src/lib.ts", FACADE_TS), NPM],
        name: "run",
        symbol: "scip-typescript npm typescript 5.9.3 lib/`lib.dom.d.ts`/Headers#run().",
        target: "src/lib.ts::Local::run",
        ours: false,
    },
    Case {
        what: "a TypeScript constructor",
        producer: "scip-typescript",
        files: &[("src/use.ts", BOX_USE_TS), ("src/data.ts", BOX_TS), NPM],
        name: "ReviewBox",
        symbol: "scip-typescript npm p 1.0.0 src/`data.ts`/ReviewBox#`<constructor>`().",
        target: "src/data.ts::ReviewBox",
        ours: true,
    },
    Case {
        what: "a constructor searched by its class's name",
        producer: "scip-typescript",
        files: &[("src/use.ts", BOX_USE_TS), ("src/data.ts", BOX_TS), NPM],
        name: "ReviewBox",
        symbol: "scip-typescript npm p 1.0.0 src/`data.ts`/ReviewBox#`<constructor>`().",
        target: "src/data.ts::ReviewBox::constructor",
        ours: true,
    },
    Case {
        what: "a file next to a manifest that can't be read",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", USE_TS),
            ("lib/data.ts", PLAIN_TS),
            ("lib/package.json", "{"),
        ],
        name: "reviewPlain",
        symbol: "scip-typescript npm lib 1.0.0 `data.d.ts`/reviewPlain().",
        target: "lib/data.ts::reviewPlain",
        ours: true,
    },
    Case {
        what: "a library beside a manifest that can't be read",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", USE_TS),
            ("lib/data.ts", PLAIN_TS),
            ("lib/package.json", "{"),
        ],
        name: "reviewPlain",
        symbol: "scip-typescript npm other 1.0.0 `index.d.ts`/reviewPlain().",
        target: "lib/data.ts::reviewPlain",
        ours: false,
    },
    Case {
        what: "a Python file left out",
        producer: "pyrefly",
        files: &[("use.py", USE_PY), ("pkg/data.py", PLAIN_PY)],
        name: "review_plain",
        symbol: "scip-python python app 1 `pkg.data`/review_plain().",
        target: "pkg/data.py::review_plain",
        ours: true,
    },
    Case {
        what: "a Python module root below the project",
        producer: "pyrefly",
        files: &[("use.py", USE_PY), ("packages/lib/pkg/data.py", PLAIN_PY)],
        name: "review_plain",
        symbol: "scip-python python lib 1.0.0 `pkg.data`/review_plain().",
        target: "packages/lib/pkg/data.py::review_plain",
        ours: true,
    },
    Case {
        what: "a Python class",
        producer: "pyrefly",
        files: &[
            (
                "use.py",
                "from pkg.data import ReviewBox\n\n\ndef use():\n    return ReviewBox(1)\n",
            ),
            (
                "pkg/data.py",
                "class ReviewBox:\n    def __init__(self, size):\n        self.size = size\n",
            ),
        ],
        name: "ReviewBox",
        symbol: "scip-python python app 1 `pkg.data`/ReviewBox#",
        target: "pkg/data.py::ReviewBox",
        ours: true,
    },
    Case {
        what: "another Python module",
        producer: "pyrefly",
        files: &[("use.py", USE_PY), ("pkg/data.py", PLAIN_PY)],
        name: "review_plain",
        symbol: "scip-python python python-stdlib 3.13 posixpath/review_plain().",
        target: "pkg/data.py::review_plain",
        ours: false,
    },
    Case {
        what: "a Java file left out",
        producer: "scip-java",
        files: &[
            ("src/app/Use.java", USE_JAVA),
            ("src/Data.java", PLAIN_JAVA),
        ],
        name: "plain",
        symbol: "scip-java maven . . demo/Data#plain().",
        target: "src/Data.java::Data::plain",
        ours: true,
    },
    Case {
        what: "another type in the same Java package",
        producer: "scip-java",
        files: &[
            ("src/app/Use.java", USE_JAVA),
            ("src/Data.java", PLAIN_JAVA),
        ],
        name: "plain",
        symbol: "scip-java maven maven/com.dep/lib 1.0 demo/Other#plain().",
        target: "src/Data.java::Data::plain",
        ours: false,
    },
    Case {
        what: "a base method that the selected one overrides",
        producer: "scip-java",
        files: &[
            (
                "src/app/Use.java",
                "package app;\nclass Use {\n  int use(demo.Base b) { return b.hook(); }\n}\n",
            ),
            (
                "src/demo/Base.java",
                "package demo;\npublic class Base {\n  public int hook() { return 1; }\n}\n",
            ),
            (
                "src/demo/Sub.java",
                "package demo;\npublic class Sub extends Base {\n  public int hook() { return 2; }\n}\n",
            ),
        ],
        name: "hook",
        symbol: "scip-java maven . . demo/Base#hook().",
        target: "src/demo/Sub.java::Sub::hook",
        ours: true,
    },
    Case {
        what: "a function in another crate's root",
        producer: "rust-analyzer",
        files: &[
            (
                "src/lib.rs",
                "pub fn caller() -> u8 { data::review_plain() }\n",
            ),
            ("data/src/lib.rs", "pub fn review_plain() -> u8 { 1 }\n"),
            APP,
            DATA,
        ],
        name: "review_plain",
        symbol: "rust-analyzer cargo data 0.1.0 review_plain().",
        target: "data/src/lib.rs::review_plain",
        ours: true,
    },
    Case {
        what: "an impl on a type alias",
        producer: "rust-analyzer",
        files: &[
            (
                "src/lib.rs",
                "pub fn caller(x: data::Actual) -> u8 { x.review_run() }\n",
            ),
            (
                "data/src/lib.rs",
                "pub struct Actual;\ntype Alias = Actual;\nimpl Alias { pub fn review_run(&self) -> u8 { 1 } }\n",
            ),
            APP,
            DATA,
        ],
        name: "review_run",
        symbol: "rust-analyzer cargo data 0.1.0 impl#[Actual]review_run().",
        target: "data/src/lib.rs::Alias::review_run",
        ours: true,
    },
    Case {
        what: "another type of the same crate",
        producer: "rust-analyzer",
        files: &[
            (
                "src/lib.rs",
                "pub fn caller(x: data::Actual) -> u8 { x.review_run() }\n",
            ),
            (
                "data/src/lib.rs",
                "pub struct Actual;\npub struct Other;\nimpl Other { pub fn review_run(&self) -> u8 { 1 } }\n",
            ),
            APP,
            DATA,
        ],
        name: "review_run",
        symbol: "rust-analyzer cargo data 0.1.0 impl#[Actual]review_run().",
        target: "data/src/lib.rs::Other::review_run",
        ours: false,
    },
    Case {
        what: "a method of an object literal",
        producer: "scip-typescript",
        files: &[
            (
                "src/use.ts",
                "import { api } from \"./api\";\nexport function use() { return api.run(); }\n",
            ),
            (
                "src/api.ts",
                "export const api = { run() { return 1; } };\n",
            ),
            NPM,
        ],
        name: "run",
        symbol: "scip-typescript npm p 1.0.0 src/`api.ts`/run0:",
        target: "src/api.ts::api::run",
        ours: true,
    },
    Case {
        what: "a library's default export in a file of the same name",
        producer: "scip-typescript",
        files: &[("src/use.ts", USE_TS), ("src/index.ts", PLAIN_TS), NPM],
        name: "reviewPlain",
        symbol: "scip-typescript npm debug 4.3.4 `index.js`/default.",
        target: "src/index.ts::reviewPlain",
        ours: false,
    },
    Case {
        what: "a Python package's own file",
        producer: "pyrefly",
        files: &[
            ("use.py", USE_PY),
            ("lib/pkg/__init__.py", PLAIN_PY),
            (
                "pyproject.toml",
                "[project]\nname = \"pkg\"\nversion = \"1\"\n[tool.setuptools.package-dir]\n\"\" = \"lib\"\n",
            ),
        ],
        name: "review_plain",
        symbol: "scip-python python pkg 1 pkg/review_plain().",
        target: "lib/pkg/__init__.py::review_plain",
        ours: true,
    },
    Case {
        what: "Python's own `json` beside a file of that name",
        producer: "pyrefly",
        files: &[
            (
                "use.py",
                "import json\n\n\ndef use():\n    return json.dumps(1)\n",
            ),
            (
                "src/myapp/json.py",
                "def dumps(value):\n    return str(value)\n",
            ),
        ],
        name: "dumps",
        symbol: "scip-python python python-stdlib 3.13 json/dumps().",
        target: "src/myapp/json.py::dumps",
        ours: false,
    },
    Case {
        what: "Java's default package",
        producer: "scip-java",
        files: &[
            (
                "src/Use.java",
                "class Use {\n  int use() { return App.plain(); }\n}\n",
            ),
            (
                "src/App.java",
                "class App {\n  static int plain() { return 1; }\n}\n",
            ),
        ],
        name: "plain",
        symbol: "scip-java maven . . _empty_/App#plain().",
        target: "src/App.java::App::plain",
        ours: true,
    },
    Case {
        what: "another crate's module of the same name",
        producer: "rust-analyzer",
        files: &[
            (
                "src/lib.rs",
                "pub mod fs;\npub fn caller() { tokio::fs::review_read(); }\n",
            ),
            ("src/fs.rs", "pub fn review_read() {}\n"),
            APP,
        ],
        name: "review_read",
        symbol: "rust-analyzer cargo tokio 1.40.0 fs/review_read().",
        target: "src/fs.rs::review_read",
        ours: false,
    },
    Case {
        what: "a file left out of an app without a name",
        producer: "scip-typescript",
        files: &[("src/use.ts", USE_TS), ("src/data.ts", PLAIN_TS), UNNAMED],
        name: "reviewPlain",
        symbol: "scip-typescript npm . . src/`data.ts`/reviewPlain().",
        target: "src/data.ts::reviewPlain",
        ours: true,
    },
    Case {
        what: "a getter in an app without a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", TEXT_TS),
            ("src/context.ts", CONTEXT_TS),
            UNNAMED,
        ],
        name: "text",
        symbol: "scip-typescript npm . . src/`context.ts`/Context#`<get>text`().",
        target: "src/context.ts::Context::text",
        ours: true,
    },
    Case {
        what: "a library without a package name, in an app without a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", GET_TS),
            ("src/counters.ts", COUNTERS_TS),
            UNNAMED,
        ],
        name: "get",
        symbol: "scip-typescript npm . . `index.d.ts`/LRUCache#get().",
        target: "src/counters.ts::Counters::get",
        ours: false,
    },
    Case {
        what: "a library without a package name, in an app with a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", GET_TS),
            ("src/counters.ts", COUNTERS_TS),
            NPM,
        ],
        name: "get",
        symbol: "scip-typescript npm . . `index.d.ts`/LRUCache#get().",
        target: "src/counters.ts::Counters::get",
        ours: false,
    },
    // A documented limit: the call is ours, but nothing in the name says so.
    Case {
        what: "unnamed build output that renames the class",
        producer: "scip-typescript",
        files: &[("src/use.ts", RUN_TS), ("src/lib.ts", FACADE_TS), NPM],
        name: "run",
        symbol: "scip-typescript npm . . `lib.d.ts`/Public#run().",
        target: "src/lib.ts::Local::run",
        ours: false,
    },
    Case {
        what: "a nested Python module of the project itself",
        producer: "pyrefly",
        files: &[
            ("use.py", WORKER_PY),
            ("packages/helper/worker.py", PLAIN_PY),
        ],
        name: "review_plain",
        symbol: "scip-python python trellis-workspace 0 worker/review_plain().",
        target: "packages/helper/worker.py::review_plain",
        ours: true,
    },
    Case {
        what: "another package's Python module of one part",
        producer: "pyrefly",
        files: &[
            ("use.py", WORKER_PY),
            ("packages/helper/worker.py", PLAIN_PY),
        ],
        name: "review_plain",
        symbol: "scip-python python other 1 worker/review_plain().",
        target: "packages/helper/worker.py::review_plain",
        ours: false,
    },
    Case {
        what: "a library's method next to an own top-level function of its name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", GET_TS),
            ("src/index.ts", "export function get() { return 1; }\n"),
            UNNAMED,
        ],
        name: "get",
        symbol: "scip-typescript npm . . `index.d.ts`/LRUCache#get().",
        target: "src/index.ts::get",
        ours: false,
    },
    Case {
        what: "an arrow function in a constant, in an app without a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", HC_TS),
            ("src/client.ts", "export const hc = () => 1;\n"),
            UNNAMED,
        ],
        name: "hc",
        symbol: "scip-typescript npm . . src/`client.ts`/hc.",
        target: "src/client.ts::hc",
        ours: true,
    },
    Case {
        what: "a library's method next to a function under a broken manifest",
        producer: "rust-analyzer",
        files: &[
            ("src/lib.rs", OPEN_RS),
            APP,
            ("fixtures/bad/src/lib.rs", FIXTURE_OPEN_RS),
            BROKEN,
        ],
        name: "open",
        symbol: "rust-analyzer cargo rusqlite 0.31.0 impl#[Connection]open().",
        target: "fixtures/bad/src/lib.rs::open",
        ours: false,
    },
    Case {
        what: "a crate whose manifest is broken",
        producer: "rust-analyzer",
        files: &[
            ("src/lib.rs", "pub fn go() { bad::open(); }\n"),
            APP,
            ("fixtures/bad/src/lib.rs", FIXTURE_OPEN_RS),
            BROKEN,
        ],
        name: "open",
        symbol: "rust-analyzer cargo bad 0.1.0 open().",
        target: "fixtures/bad/src/lib.rs::open",
        ours: true,
    },
    Case {
        what: "a function in a dotted namespace, in an app with a name",
        producer: "scip-typescript",
        files: &[("src/use.ts", NESTED_TS), ("src/a.ts", A_TS), NPM],
        name: "reviewNested",
        symbol: "scip-typescript npm p 1.0.0 src/`a.ts`/A/B/C/reviewNested().",
        target: "src/a.ts::C::reviewNested",
        ours: true,
    },
    Case {
        what: "a method in `declare global`, in an app with a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", WINDOW_TS),
            ("src/globals.ts", GLOBAL_TS),
            NPM,
        ],
        name: "reviewGo",
        symbol: "scip-typescript npm p 1.0.0 src/`globals.ts`/global/Window#reviewGo().",
        target: "src/globals.ts::Window::reviewGo",
        ours: true,
    },
    Case {
        what: "a function in a dotted namespace, in an app without a name",
        producer: "scip-typescript",
        files: &[("src/use.ts", NESTED_TS), ("src/a.ts", A_TS), UNNAMED],
        name: "reviewNested",
        symbol: "scip-typescript npm . . src/`a.ts`/A/B/C/reviewNested().",
        target: "src/a.ts::C::reviewNested",
        ours: true,
    },
    Case {
        what: "a method in `declare global`, in an app without a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", WINDOW_TS),
            ("src/globals.ts", GLOBAL_TS),
            UNNAMED,
        ],
        name: "reviewGo",
        symbol: "scip-typescript npm . . src/`globals.ts`/global/Window#reviewGo().",
        target: "src/globals.ts::Window::reviewGo",
        ours: true,
    },
    // In our own package's `.d.ts`, a top-level name can differ if the kinds agree.
    Case {
        what: "a class renamed in build output",
        producer: "scip-typescript",
        files: &[("src/use.ts", NEW_TS), ("src/lib.ts", LOCAL_TS), NPM],
        name: "Local",
        symbol: "scip-typescript npm p 1.0.0 dist/`lib.d.ts`/Public#`<constructor>`().",
        target: "src/lib.ts::Local",
        ours: true,
    },
    Case {
        what: "a function renamed in build output",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", GO_TS),
            ("src/lib.ts", "export function go() { return 1; }\n"),
            NPM,
        ],
        name: "go",
        symbol: "scip-typescript npm p 1.0.0 dist/`lib.d.ts`/publicGo().",
        target: "src/lib.ts::go",
        ours: true,
    },
    Case {
        what: "a function against a class of another name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", GO_TS),
            ("src/lib.ts", "export function go() { return 1; }\n"),
            NPM,
        ],
        name: "go",
        symbol: "scip-typescript npm p 1.0.0 dist/`lib.d.ts`/Public#`<constructor>`().",
        target: "src/lib.ts::go",
        ours: false,
    },
    // Whole parts of the name are compared, and only those after the file.
    Case {
        what: "a class whose name ends in the declaration's outermost name",
        producer: "scip-typescript",
        files: &[("src/use.ts", FOO_USE_TS), ("src/lib.ts", FOO_TS), NPM],
        name: "run",
        symbol: "scip-typescript npm p 1.0.0 src/`other.ts`/BarFoo#run().",
        target: "src/lib.ts::Foo::run",
        ours: false,
    },
    Case {
        what: "a folder named like the declaration's outermost name",
        producer: "scip-typescript",
        files: &[("src/use.ts", FOO_USE_TS), ("src/lib.ts", FOO_TS), NPM],
        name: "run",
        symbol: "scip-typescript npm p 1.0.0 Foo/`other.ts`/Bar#run().",
        target: "src/lib.ts::Foo::run",
        ours: false,
    },
    // scip-typescript keeps the quotes of an ambient module's name; the index doesn't.
    Case {
        what: "a function of an ambient module, in an app with a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", HELLO_TS),
            ("src/types.d.ts", AMBIENT_TS),
            NPM,
        ],
        name: "hello",
        symbol: "scip-typescript npm p 1.0.0 src/`types.d.ts`/`\"my-ambient\"`/hello().",
        target: "src/types.d.ts::my-ambient::hello",
        ours: true,
    },
    Case {
        what: "a function of an ambient module, in an app without a name",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", HELLO_TS),
            ("src/types.d.ts", AMBIENT_TS),
            UNNAMED,
        ],
        name: "hello",
        symbol: "scip-typescript npm . . src/`types.d.ts`/`\"my-ambient\"`/hello().",
        target: "src/types.d.ts::my-ambient::hello",
        ours: true,
    },
    Case {
        what: "a function of an ambient module in single quotes",
        producer: "scip-typescript",
        files: &[
            ("src/use.ts", HELLO_TS),
            ("src/types.d.ts", AMBIENT_SINGLE_TS),
            UNNAMED,
        ],
        name: "hello",
        symbol: "scip-typescript npm . . src/`types.d.ts`/`'my-ambient'`/hello().",
        target: "src/types.d.ts::my-ambient::hello",
        ours: true,
    },
    // Python takes `ﬀ` for `ff`, so the declaration and the call have the same name.
    Case {
        what: "a Python function written with a ligature",
        producer: "pyrefly",
        files: &[
            (
                "use.py",
                "from worker import offer\n\n\ndef use():\n    return offer()\n",
            ),
            ("worker.py", "def o\u{fb00}er():\n    return 1\n"),
        ],
        name: "offer",
        symbol: "scip-python python app 1 worker/offer().",
        target: "worker.py::o\u{fb00}er",
        ours: true,
    },
    Case {
        what: "a method of a Python class written with a ligature",
        producer: "pyrefly",
        files: &[
            (
                "use.py",
                "from worker import Offer\n\n\ndef use(x: Offer):\n    return x.run()\n",
            ),
            (
                "worker.py",
                "class O\u{fb00}er:\n    def run(self):\n        return 1\n",
            ),
        ],
        name: "run",
        symbol: "scip-python python app 1 worker/Offer#run().",
        target: "worker.py::O\u{fb00}er::run",
        ours: true,
    },
    // One part is enough only for the project itself, whose name can be in `setup.cfg` alone.
    Case {
        what: "a nested Python module of a project named in `setup.cfg`",
        producer: "pyrefly",
        files: &[
            ("use.py", WORKER_PY),
            ("packages/helper/worker.py", PLAIN_PY),
            SETUP_CFG,
        ],
        name: "review_plain",
        symbol: "scip-python python mypkg 1 worker/review_plain().",
        target: "packages/helper/worker.py::review_plain",
        ours: true,
    },
    Case {
        what: "another package's module of one part, beside a `setup.cfg`",
        producer: "pyrefly",
        files: &[
            ("use.py", WORKER_PY),
            ("packages/helper/worker.py", PLAIN_PY),
            SETUP_CFG,
        ],
        name: "review_plain",
        symbol: "scip-python python other 1 worker/review_plain().",
        target: "packages/helper/worker.py::review_plain",
        ours: false,
    },
];

impl Case {
    fn language(&self) -> &'static str {
        match self.producer {
            "scip-typescript" => "typescript",
            "pyrefly" => "python",
            "scip-java" => "java",
            _ => "rust",
        }
    }

    /// The caller's document, with the call as its only occurrence.
    fn caller(&self) -> DocSpec {
        let (path, text) = self.files[0];
        let at = text.find(&format!("{}(", self.name)).unwrap();
        let line = text[..at].matches('\n').count() as i32;
        let start = (at - text[..at].rfind('\n').map_or(0, |end| end + 1)) as i32;
        let range = [line, start, start + self.name.len() as i32];
        DocSpec::new(path).occurrence(&range, &[], self.symbol, 0)
    }

    async fn checkout(&self) -> Checkout {
        let temp = tempfile::tempdir().unwrap();
        let (path, name) = self.target.split_once("::").unwrap();
        let name = name.rsplit("::").next().unwrap();
        let rules = format!(
            "version=1\n[roles.source]\nselect={{paths=['{}']}}\n\
             [roles.target]\nselect={{paths=['{path}'],name='{name}'}}\n\
             [[rules]]\nid='forbidden'\nfor_each='source'\nforbid=[{{calls='target'}}]\n",
            self.files[0].0
        );
        let mut files = self.files.to_vec();
        files.push((".trellis/rules.toml", &rules));
        let (identity, topology) = published_inactive_checkout(temp.path(), &files);
        let root = &identity.root;
        let store = trellis::testing::retry_admission(|| {
            Store::open(
                topology.clone(),
                WorkspaceIdentity::discover(Some(root), root)?,
            )
        });
        let native = store.index_baseline().unwrap();
        let mut batch = BatchFixture::from_published(&topology.index_db(&identity), root)
            .reference(self.producer);
        batch.artifact(self.language(), vec![self.caller()]);
        let (descriptor, digest) = batch.write(&root.join(".trellis-semantic-batch"));
        let cancel = Arc::new(AtomicBool::new(false));
        let (mut admitted, joined, _) = testing::stage_and_join_admitted(
            &store,
            root,
            &descriptor,
            &digest,
            &BatchLimits::PRODUCTION,
            Default::default(),
            &cancel,
        )
        .unwrap();
        let writer = store.publication_for_tests().unwrap();
        store
            .publish_semantic_batch(&joined, admitted.stage_mut(), native, &writer, &cancel)
            .unwrap();
        drop(writer);
        drop(admitted);
        drop(store);
        Checkout::published(temp, identity, topology).await
    }

    /// What differs from the expected answers, in both details and in the rule.
    async fn problems(&self) -> Vec<String> {
        let checkout = self.checkout().await;
        let mut session = checkout.session();
        let mut problems = Vec::new();
        let (status, rows, omitted, unproven, rule) = if self.ours {
            let rule = ("unknown", json!(["call_binding_incomplete"]));
            ("listed", 1, json!(null), json!(1), rule)
        } else {
            let rule = ("conforms", json!([]));
            ("complete", 0, json!(1), json!(null), rule)
        };
        // #2116: these are also used without a call, and the target's file has no evidence.
        let status = match self.what {
            "a TypeScript constructor"
            | "a Python class"
            | "a getter in an app without a name"
            | "a class renamed in build output" => "gaps",
            _ => status,
        };
        for detail in ["compact", "full"] {
            let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":self.target,"aspects":["callers"],"detail":detail}));
            success(&answer);
            let callers = section(&answer, "callers");
            let meta = match detail {
                "full" => &callers["meta"]["native"]["incoming"],
                _ => &callers["meta"],
            };
            let completeness = &meta["completeness"];
            let found = (
                completeness["status"].as_str().unwrap_or(""),
                callers["rows"].as_array().unwrap().len(),
            );
            if found != (status, rows) {
                problems.push(format!("{}: {detail} {found:?}: {callers}", self.what));
            }
            let count = |value: &serde_json::Value| value.as_u64().unwrap_or(0);
            let sites = &completeness["unprovenSites"];
            if count(sites) != count(&unproven) {
                problems.push(format!("{}: {detail} unprovenSites {sites}", self.what));
            }
            if detail == "full" {
                let left_out = &meta["pointsElsewhereOmitted"];
                if count(left_out) != count(&omitted) {
                    problems.push(format!("{}: left out {left_out}", self.what));
                }
                let labels = &meta["bindingMatches"];
                if count(&labels["noTarget"]) != count(&unproven) {
                    problems.push(format!("{}: labels {labels}", self.what));
                }
            }
        }
        // #2104: a search says that its empty list is about calls that reach this declaration.
        if [
            "a library beside a manifest that can't be read",
            "another Python module",
            "another type in the same Java package",
            "another crate's module of the same name",
        ]
        .contains(&self.what)
        {
            let name = self.target.rsplit("::").next().unwrap();
            let answer = session.ask("trellis_search", json!({"schemaVersion":1,"query":name}));
            let callers = &answer["data"]["hits"][0]["callers"];
            let note = answer["data"]["note"].as_str().unwrap_or("");
            if callers["page"]["total"] != 0
                || callers["meta"]["completeness"]["pointsElsewhereOmitted"] != 1
                || !note.contains("shows 0 of 0 listed rows. Status of the whole list: `complete`.")
                || !note.contains("that reach this declaration")
            {
                problems.push(format!("{}: search {answer}", self.what));
            }
        }
        let check = checkout.whole("check", json!({})).await;
        let found: Vec<_> = check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["rule"] == "forbidden" && row.to_string().contains("\"call\""))
            .map(|row| {
                let reasons = &row["constraints"][0]["unresolved"];
                let reasons = reasons.as_array().cloned().unwrap_or_default();
                (row["status"].as_str().unwrap(), json!(reasons))
            })
            .collect();
        if found.is_empty() || found.iter().any(|row| *row != rule) {
            problems.push(format!("{}: rule {found:?}", self.what));
        }
        problems
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_external_name_that_may_be_the_checkouts_own_proves_nothing() {
    let mut problems = Vec::new();
    for case in CASES {
        problems.extend(case.problems().await);
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
