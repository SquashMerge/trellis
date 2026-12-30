use super::*;
use std::sync::{Arc, atomic::AtomicBool};
fn expansion(test: impl FnOnce(&mut Resolver<'_>, usize, &mut Work)) {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("use.js", "export * from './provider.js';"),
        (
            "provider.js",
            "export function value() {} export function zebra() {}",
        ),
    ] {
        std::fs::write(root.path().join(path), text).unwrap();
    }
    let identity =
        crate::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let (graph, native) = crate::indexer::index_workspace_with_native(
        &crate::indexer::IndexOptions::new(root.path().to_owned()),
        &identity.record_id,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let documents: Vec<_> = graph
        .files
        .into_iter()
        .map(|file| {
            let key = native
                .revision
                .documents
                .iter()
                .find(|doc| doc.key.path == file.path)
                .unwrap()
                .key
                .clone();
            DocumentInput {
                semantic: Default::default(),
                declarations: native
                    .declarations
                    .iter()
                    .filter(|row| *row.document == key)
                    .cloned()
                    .collect(),
                calls: Vec::new(),
                key,
                file,
            }
        })
        .collect();
    let docs: Vec<_> = documents.iter().collect();
    let trees: Vec<_> = docs
        .iter()
        .map(|doc| parse(doc, &mut || Ok(())).unwrap())
        .collect();
    let document_map: BTreeMap<_, _> = docs
        .iter()
        .enumerate()
        .map(|(i, doc)| (doc.key.clone(), i))
        .collect();
    let provider = docs
        .iter()
        .position(|doc| doc.key.path == "provider.js")
        .unwrap();
    let mut resolver = Resolver {
        docs: &docs,
        trees: &trees,
        documents: &document_map,
        units: BTreeMap::new(),
        hazards: BTreeMap::new(),
        memo: BTreeMap::new(),
        named_memo: BTreeMap::new(),
        workspaces: &js_workspace::Workspaces::default(),
        tsconfig: None,
        specifiers: &[],
    };
    let mut work = Work::new(work::reference_limit(docs.len(), 0));
    for (document, doc) in docs.iter().enumerate() {
        let mut native = BTreeMap::<_, Vec<&Declaration>>::new();
        for row in &doc.declarations {
            native
                .entry((row.range.start, row.range.end, row.kind.as_str()))
                .or_default()
                .push(row);
        }
        let unit = inventory(
            doc,
            trees[document].root_node(),
            document,
            &native,
            &mut work,
            &mut || Ok(()),
        )
        .unwrap();
        resolver.units.insert(document, Arc::new(unit));
    }
    test(&mut resolver, provider, &mut work);
}
#[test]
fn immutable_export_memo_hit_and_route_depth_separation() {
    expansion(|resolver, provider, work| {
        let first = resolver
            .exports(provider, 1, &Route::new(), work, &mut || Ok(()))
            .unwrap();
        let hit = resolver
            .exports(provider, 1, &Route::new(), work, &mut || Ok(()))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &hit));
        assert_eq!(first.names["value"].candidates.len(), 1);
        let route = BTreeSet::from([(provider, "*".into())]);
        assert!(
            resolver
                .exports(provider, 1, &route, work, &mut || Ok(()))
                .unwrap()
                .unknown_set
        );
        assert!(
            resolver
                .exports(provider, FOLLOW + 1, &Route::new(), work, &mut || Ok(()))
                .unwrap()
                .unknown_set
        );
    });
}
fn first_export_prefix(
    resolver: &mut Resolver<'_>,
    provider: usize,
    work: &mut Work,
) -> (usize, usize) {
    resolver.hazards(provider, work, &mut || Ok(())).unwrap();
    // The same helpers measure one successful native candidate before the next
    // name. Hazards are warm, so neither refusal can stop in the body walk.
    let active = BTreeSet::from([(provider, "*".into())]);
    let first_name = resolver.units[&provider]
        .explicit
        .keys()
        .next()
        .unwrap()
        .clone();
    assert_eq!(resolver.units[&provider].explicit.len(), 2);
    let before = work.used;
    let mut checks = 0;
    let mut check = || {
        checks += 1;
        Ok(())
    };
    charge(Route::new().len() + 1, work, &mut check).unwrap();
    resolver.hazards(provider, work, &mut check).unwrap();
    let first = resolver
        .explicit(provider, &first_name, 1, &active, work, &mut check)
        .unwrap();
    assert_eq!(first.candidates.len(), 1);
    charge_bucket(&first, work, &mut check).unwrap();
    assert!(resolver.memo.is_empty());
    assert!(resolver.named_memo.is_empty());
    (work.used - before, checks)
}
#[test]
fn actual_expansion_uses_accumulated_budget_and_cancellation() {
    expansion(|resolver, provider, work| {
        assert!(work.used > 0);
        let (prefix_work, _) = first_export_prefix(resolver, provider, work);
        assert!(prefix_work > 0);
        work.limit = work.used + prefix_work;
        let before = work.used;
        let error = resolver
            .exports(provider, 1, &Route::new(), work, &mut || Ok(()))
            .err()
            .unwrap();
        assert!(error.to_string().starts_with("bounded_work:"));
        assert!(work.used - before > prefix_work);
        assert!(work.used > work.limit);
        assert!(resolver.memo.is_empty());
        assert!(resolver.named_memo.is_empty());
    });
    expansion(|resolver, provider, work| {
        let (_, prefix_checks) = first_export_prefix(resolver, provider, work);
        let mut checks = 0;
        let before = work.used;
        let error = resolver
            .exports(provider, 1, &Route::new(), work, &mut || {
                checks += 1;
                ensure!(checks <= prefix_checks, "cancelled");
                Ok(())
            })
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "cancelled");
        assert_eq!(checks, prefix_checks + 1);
        assert!(work.used > before);
        assert!(resolver.memo.is_empty());
        assert!(resolver.named_memo.is_empty());
    });
}

fn hazards_for(text: &str) -> (Hazards, usize) {
    hazards_in("javascript", text)
}
fn hazards_in(language: &str, text: &str) -> (Hazards, usize) {
    let path = if language == "typescript" {
        "use.ts"
    } else {
        "use.js"
    };
    let doc = DocumentInput {
        semantic: Default::default(),
        key: DocumentKey {
            source_set_id: "source".into(),
            language: language.into(),
            path: path.into(),
        },
        file: crate::model::SourceFile {
            path: path.into(),
            hash: "hash".into(),
            language: language.into(),
            text: text.into(),
        },
        declarations: Vec::new(),
        calls: Vec::new(),
    };
    let tree = parse(&doc, &mut || Ok(())).unwrap();
    let mut work = Work::new(5_000_000);
    let hazards = body_hazards(&doc, tree.root_node(), &mut work, &mut || Ok(())).unwrap();
    (hazards, work.used)
}

/// Default imports are recorded from their clause, not by asking each
/// identifier for its parent; bindings and charges match named imports.
#[test]
fn default_import_bindings_shadow_commonjs_names_and_charge_like_named_imports() {
    let (unbound, _) = hazards_for("module.exports = 1;");
    assert!(unbound.dynamic);
    let (default, default_used) = hazards_for("import module from './m.js'; module.exports = 1;");
    assert!(!default.dynamic);
    let (named, named_used) = hazards_for("import { module } from './m.js'; module.exports = 1;");
    assert!(!named.dynamic);
    assert_eq!(default_used, named_used);
    let (nested, _) = hazards_for("function f() { const module = 1; } module.exports = 1;");
    assert!(nested.dynamic);
    let (write, _) = hazards_for("import value from './m.js'; value = 2;");
    assert_eq!(write.writes, BTreeSet::from(["value".to_string()]));
}

/// Each literal dynamic import of `text` as `(call, specifier or reason)`, in source order.
fn dynamic_imports(language: &str, text: &str) -> Vec<(String, Result<String, &'static str>)> {
    let (hazards, _) = hazards_in(language, text);
    hazards
        .imports
        .into_iter()
        .map(|import| (text[import.start..import.end].to_owned(), import.specifier))
        .collect()
}

/// #1264: a string literal or a template literal without substitutions is literal, as the
/// one argument of `import(...)` or `require(...)`; nothing else is.
#[test]
fn dynamic_import_specifiers_are_literal_only() {
    for language in ["javascript", "typescript"] {
        let text = "import('./a');\nimport(\"./b\");\nimport(`./c`);\nrequire('./d');\n\
                    import(/* webpackChunkName: \"e\" */ './e');\nrequire(`e`,);\n\
                    import(`./${x}`);\nimport(x);\nrequire(x);\nimport('./a' + x);\n\
                    require('./a', 2);\nimport('./a', { with: { type: 'json' } });\n\
                    require`./tag`;\nimport(...xs);\nimport('\\u0041');\nimport(`\\x41`);\n\
                    require.resolve('./r');\nmodule.require('./m');\nimport();\nrequire();\n";
        assert_eq!(
            dynamic_imports(language, text),
            [
                ("import('./a')", Ok("./a")),
                ("import(\"./b\")", Ok("./b")),
                ("import(`./c`)", Ok("./c")),
                ("require('./d')", Ok("./d")),
                ("import(/* webpackChunkName: \"e\" */ './e')", Ok("./e")),
                ("require(`e`,)", Ok("e")),
            ]
            .map(|(call, specifier)| (call.to_owned(), specifier.map(str::to_owned))),
            "{language}"
        );
    }
}

/// #1264: `require` declared or imported anywhere in the file, in any form, keeps each
/// literal `require(...)` unknown with a named reason; `import(...)` still resolves.
#[test]
fn a_declared_require_keeps_require_calls_unknown() {
    let calls = "require('./x');\nimport('./y');\n";
    let declared = |language: &str, declaration: &str| {
        let text = format!("{declaration}\n{calls}");
        assert_eq!(
            dynamic_imports(language, &text),
            [
                ("require('./x')".to_owned(), Err(REQUIRE_DECLARED)),
                ("import('./y')".to_owned(), Ok("./y".to_owned())),
            ],
            "{language}: {declaration}"
        );
    };
    for language in ["javascript", "typescript"] {
        for declaration in [
            "function require() {}",
            "function* require() {}",
            "var require = 1;",
            "const { require } = globalThis;",
            "class require {}",
            "import require from 'r';",
            "import { require } from 'r';",
            "import { load as require } from 'r';",
            "import * as require from 'r';",
            "function f(require) {}",
            "const f = (require) => 1;",
            "function f() { let require = 1; }",
            "try {} catch (require) {}",
            "for (const require of []) {}",
            "const f = function require() {};",
            // A named class expression binds its name inside the class (#1450 review).
            "const C = class require { static load() { return 1; } };",
        ] {
            declared(language, declaration);
        }
    }
    for declaration in [
        "declare function require(id: string): unknown;",
        "declare const require: (id: string) => unknown;",
        "function f(require: unknown) {}",
        "import require = Other.load;",
        "import require = require('r');",
        "namespace require {}",
        // A qualified namespace binds its leftmost name (#1450 review).
        "namespace require.Inner { export const n = 1; }",
        "namespace require.Inner.Deep { export const n = 1; }",
        "module require.Inner {}",
        "enum require { A }",
        "abstract class require {}",
        "class require {}",
    ] {
        declared("typescript", declaration);
    }
    // Uses, members, properties and types bind nothing.
    for (language, text) in [
        (
            "javascript",
            "require.resolve('./z');\nconst o = { require: 1 };\no.require = 2;\n",
        ),
        ("javascript", "class C { require() {} }\n"),
        (
            "typescript",
            "interface require {}\ntype T = { require: 1 };\n",
        ),
        // Only a qualified namespace's leftmost name is bound, and a quoted ambient module
        // name binds nothing (#1450 review).
        (
            "typescript",
            "namespace Other.require { export const n = 1; }\nnamespace A.B.require {}\n",
        ),
        (
            "typescript",
            "declare module \"require\" { export const n: 1; }\n",
        ),
    ] {
        let text = format!("{text}{calls}");
        assert_eq!(
            dynamic_imports(language, &text),
            [
                ("require('./x')".to_owned(), Ok("./x".to_owned())),
                ("import('./y')".to_owned(), Ok("./y".to_owned())),
            ],
            "{language}: {text}"
        );
    }
}

/// #1264: a partial file proves nothing about `require`, so its `require(...)` calls stay
/// `dynamic_import_unsupported`, even when its readable part declares `require`;
/// `import(...)` is syntax and still resolves.
#[test]
fn a_partial_file_keeps_require_unknown() {
    for language in ["javascript", "typescript"] {
        for declaration in ["", "function require() {}\n"] {
            let text = format!("{declaration}require('./x');\nimport('./y');\nconst = ;\n");
            assert_eq!(
                dynamic_imports(language, &text),
                [("import('./y')".to_owned(), Ok("./y".to_owned()))],
                "{language}: {declaration}"
            );
        }
    }
}

/// Index `files` into the catalog's document inputs, in key order.
fn indexed(files: &[(&str, &str)]) -> Vec<DocumentInput> {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let identity =
        crate::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let (graph, native) = crate::indexer::index_workspace_with_native(
        &crate::indexer::IndexOptions::new(root.path().to_owned()),
        &identity.record_id,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let mut documents: Vec<_> = graph
        .files
        .into_iter()
        .map(|file| {
            let key = native
                .revision
                .documents
                .iter()
                .find(|doc| doc.key.path == file.path)
                .unwrap()
                .key
                .clone();
            DocumentInput {
                semantic: Default::default(),
                declarations: native
                    .declarations
                    .iter()
                    .filter(|row| *row.document == key)
                    .cloned()
                    .collect(),
                calls: Vec::new(),
                key,
                file,
            }
        })
        .collect();
    documents.sort_by(|a, b| a.key.cmp(&b.key));
    documents
}
/// Index `files` and hand the test a resolver over them, with `config` as the root
/// tsconfig of the one source set.
fn script_fixture(
    files: &[(&str, &str)],
    config: Option<&str>,
    test: impl FnOnce(&mut Resolver<'_>, &dyn Fn(&str) -> usize, &mut Work),
) {
    let documents = indexed(files);
    let docs: Vec<_> = documents.iter().collect();
    let trees: Vec<_> = docs
        .iter()
        .map(|doc| parse(doc, &mut || Ok(())).unwrap())
        .collect();
    let document_map: BTreeMap<_, _> = docs
        .iter()
        .enumerate()
        .map(|(i, doc)| (doc.key.clone(), i))
        .collect();
    let source_set = docs[0].key.source_set_id.clone();
    let mut resolver = Resolver {
        docs: &docs,
        trees: &trees,
        documents: &document_map,
        units: BTreeMap::new(),
        hazards: BTreeMap::new(),
        memo: BTreeMap::new(),
        named_memo: BTreeMap::new(),
        workspaces: &js_workspace::Workspaces::default(),
        tsconfig: config.map(|text| (source_set, tsconfig::parse(text.as_bytes()))),
        specifiers: &[],
    };
    let mut work = Work::new(work::reference_limit(docs.len(), 0));
    for (document, doc) in docs.iter().enumerate() {
        let mut native = BTreeMap::<_, Vec<&Declaration>>::new();
        for row in &doc.declarations {
            native
                .entry((row.range.start, row.range.end, row.kind.as_str()))
                .or_default()
                .push(row);
        }
        let unit = inventory(
            doc,
            trees[document].root_node(),
            document,
            &native,
            &mut work,
            &mut || Ok(()),
        )
        .unwrap();
        resolver.units.insert(document, Arc::new(unit));
    }
    let index = |path: &str| {
        docs.iter()
            .position(|doc| doc.key.path == path)
            .unwrap_or_else(|| panic!("{path} is not indexed"))
    };
    test(&mut resolver, &index, &mut work);
}
/// The path a specifier resolves to from `from`, or its reason.
fn resolve_from(
    resolver: &Resolver<'_>,
    index: &dyn Fn(&str) -> usize,
    work: &mut Work,
    from: &str,
    specifier: &str,
) -> std::result::Result<String, &'static str> {
    resolver
        .target(index(from), Some(specifier), work, &mut || Ok(()))
        .unwrap()
        .map(|target| resolver.docs[target].key.path.clone())
}
fn check(files: &[(&str, &str)], config: Option<&str>, cases: &[(&str, &str, Result<&str, &str>)]) {
    script_fixture(files, config, |resolver, index, work| {
        for (from, specifier, expected) in cases {
            assert_eq!(
                resolve_from(resolver, index, work, from, specifier),
                expected.map(str::to_owned),
                "{from}: {specifier}"
            );
        }
    });
}
const EMPTY: &str = "export const a = 1;";

#[test]
fn resolves_extensionless_to_typescript() {
    check(
        &[
            ("a.ts", EMPTY),
            ("x.ts", EMPTY),
            ("y.js", EMPTY),
            ("z/index.tsx", EMPTY),
            ("w.config.ts", EMPTY),
            ("both.ts", EMPTY),
            ("both.tsx", EMPTY),
        ],
        None,
        &[
            ("a.ts", "./x", Ok("x.ts")),
            ("a.ts", "./y", Ok("y.js")),
            ("a.ts", "./z", Ok("z/index.tsx")),
            ("a.ts", "./w.config", Ok("w.config.ts")),
            ("a.ts", "./both", Err("module_path_ambiguous")),
            ("a.ts", "./absent", Err("module_path_not_indexed")),
        ],
    );
}

#[test]
fn js_specifier_maps_to_ts() {
    check(
        &[
            ("a.ts", EMPTY),
            ("b.js", EMPTY),
            ("m.ts", EMPTY),
            ("both.js", EMPTY),
            ("both.ts", EMPTY),
            ("view.tsx", EMPTY),
        ],
        None,
        &[
            ("a.ts", "./m.js", Ok("m.ts")),
            ("a.ts", "./both.js", Ok("both.ts")),
            ("b.js", "./both.js", Ok("both.js")),
            ("b.js", "./m.js", Ok("m.ts")),
            ("a.ts", "./view.js", Ok("view.tsx")),
        ],
    );
}

#[test]
fn module_extension_mapping() {
    check(
        &[
            ("a.ts", EMPTY),
            ("x.mts", EMPTY),
            ("y.cts", EMPTY),
            ("z.tsx", EMPTY),
            ("w.d.mts", "export declare const w: number;"),
            ("v.d.cts", "export declare const v: number;"),
        ],
        None,
        &[
            ("a.ts", "./x.mjs", Ok("x.mts")),
            ("a.ts", "./y.cjs", Ok("y.cts")),
            ("a.ts", "./z.jsx", Ok("z.tsx")),
            ("a.ts", "./w.mjs", Ok("w.d.mts")),
            ("a.ts", "./v.cjs", Ok("v.d.cts")),
            ("a.ts", "./x.cjs", Err("module_path_not_indexed")),
        ],
    );
}

/// #2060: a `.jsx` file is a JavaScript implementation.
#[test]
fn jsx_files_are_candidates() {
    check(
        &[
            ("a.ts", EMPTY),
            ("b.jsx", EMPTY),
            ("one.jsx", EMPTY),
            ("both.jsx", EMPTY),
            ("both.tsx", EMPTY),
            ("typed.jsx", EMPTY),
            ("typed.d.ts", "export declare const typed: number;"),
            ("part.ts", EMPTY),
            ("two.js", EMPTY),
            ("two.jsx", EMPTY),
            ("dir/index.jsx", EMPTY),
        ],
        None,
        &[
            ("a.ts", "./one", Ok("one.jsx")),
            ("a.ts", "./one.jsx", Ok("one.jsx")),
            ("b.jsx", "./one", Ok("one.jsx")),
            // The importer's language comes first.
            ("a.ts", "./both", Ok("both.tsx")),
            ("a.ts", "./both.jsx", Ok("both.tsx")),
            ("b.jsx", "./both", Ok("both.jsx")),
            ("b.jsx", "./both.jsx", Ok("both.jsx")),
            ("a.ts", "./typed", Ok("typed.jsx")),
            ("a.ts", "./part.jsx", Ok("part.ts")),
            ("b.jsx", "./two", Err("module_path_ambiguous")),
            ("b.jsx", "./two.js", Ok("two.js")),
            ("b.jsx", "./two.jsx", Ok("two.jsx")),
            ("a.ts", "./dir", Ok("dir/index.jsx")),
            ("a.ts", "./dir/", Ok("dir/index.jsx")),
        ],
    );
}

#[test]
fn explicit_ts_extension_literal() {
    check(
        &[
            ("a.ts", EMPTY),
            ("m.ts", EMPTY),
            ("m.js", EMPTY),
            ("n.d.ts", "export declare const n: number;"),
            ("o.mts", EMPTY),
            ("o.cts", EMPTY),
            ("p.tsx", EMPTY),
        ],
        None,
        &[
            ("a.ts", "./m.ts", Ok("m.ts")),
            ("a.ts", "./m.tsx", Err("module_path_not_indexed")),
            ("a.ts", "./n.d.ts", Ok("n.d.ts")),
            ("a.ts", "./o.mts", Ok("o.mts")),
            ("a.ts", "./o.cts", Ok("o.cts")),
            ("a.ts", "./p.tsx", Ok("p.tsx")),
        ],
    );
}

#[test]
fn directory_index() {
    check(
        &[
            ("a.ts", EMPTY),
            ("dir.ts", EMPTY),
            ("dir/index.ts", EMPTY),
            ("only/index.d.ts", "export declare const o: number;"),
            ("legacy/index.js", EMPTY),
            ("nested/a.ts", EMPTY),
            ("index.ts", EMPTY),
        ],
        None,
        &[
            ("a.ts", "./dir/", Ok("dir/index.ts")),
            ("a.ts", "./dir", Err("module_path_ambiguous")),
            ("a.ts", "./only/", Ok("only/index.d.ts")),
            ("a.ts", "./legacy/", Ok("legacy/index.js")),
            ("nested/a.ts", "../", Ok("index.ts")),
            ("a.ts", "./nested/", Err("module_path_not_indexed")),
        ],
    );
}

#[test]
fn declaration_file_is_last_resort() {
    check(
        &[
            ("a.ts", EMPTY),
            ("x.js", EMPTY),
            ("x.d.ts", "export declare const a: number;"),
            ("y.d.ts", "export declare const a: number;"),
        ],
        None,
        &[
            ("a.ts", "./x", Ok("x.js")),
            ("a.ts", "./x.js", Ok("x.js")),
            ("a.ts", "./y", Ok("y.d.ts")),
            ("a.ts", "./y.js", Ok("y.d.ts")),
        ],
    );
    script_fixture(
        &[
            ("a.ts", "export * from './y';"),
            ("y.d.ts", "export declare function f(): void;"),
        ],
        None,
        |resolver, index, work| {
            let names = resolver
                .exports(index("y.d.ts"), 1, &Route::new(), work, &mut || Ok(()))
                .unwrap();
            assert_eq!(names.names["f"].candidates.len(), 1);
        },
    );
}

#[test]
fn type_only_imports_resolve() {
    script_fixture(
        &[
            (
                "use.ts",
                "import type { A } from './a';\nimport { type B, c } from './a';\nexport type { A as AA } from './a';\nimport type D from './a';\nexport * from './a';",
            ),
            (
                "a.ts",
                "export interface A {}\nexport interface B {}\nexport const c = 1;\nexport default class D {}",
            ),
        ],
        None,
        |resolver, index, work| {
            let unit = Arc::clone(&resolver.units[&index("use.ts")]);
            assert_eq!(unit.sources.len(), 5);
            for source in &unit.sources {
                let target = resolver
                    .target(
                        index("use.ts"),
                        source.specifier.as_deref(),
                        work,
                        &mut || Ok(()),
                    )
                    .unwrap();
                assert_eq!(target, Ok(index("a.ts")));
            }
            resolver
                .hazards(index("use.ts"), work, &mut || Ok(()))
                .unwrap();
            for name in ["A", "B", "c", "D"] {
                let bucket = resolver
                    .binding(
                        index("use.ts"),
                        name,
                        0,
                        &Route::new(),
                        work,
                        &mut || Ok(()),
                    )
                    .unwrap();
                assert!(!bucket.unknown, "{name}");
                assert_eq!(bucket.candidates.len(), 1, "{name}");
            }
        },
    );
}

const CONFIG: &str = r#"{
      // comment
      "compilerOptions": {
        "paths": {
          "@app/*": ["src/app/*", "lib/*"],
          "@app/special/*": ["special/*"],
          "exact": ["src/exact.ts"],
          "esc/*": ["../out/*"],
          "none/*": ["nothing/*"],
        },
      },
    }"#;

#[test]
fn paths_wildcard_first_match() {
    check(
        &[
            ("a.ts", EMPTY),
            ("src/app/foo.ts", EMPTY),
            ("lib/foo.ts", EMPTY),
            ("lib/bar.ts", EMPTY),
            ("special/x.ts", EMPTY),
            ("src/app/special/x.ts", EMPTY),
            ("src/exact.ts", EMPTY),
            ("pkg/index.ts", EMPTY),
        ],
        Some(CONFIG),
        &[
            ("a.ts", "@app/foo", Ok("src/app/foo.ts")),
            ("a.ts", "@app/bar", Ok("lib/bar.ts")),
            ("a.ts", "@app/special/x", Ok("special/x.ts")),
            ("a.ts", "exact", Ok("src/exact.ts")),
            ("a.ts", "esc/a", Err("absolute_or_bare_import")),
            ("a.ts", "none/a", Err("absolute_or_bare_import")),
            ("a.ts", "unmapped", Err("absolute_or_bare_import")),
            ("a.ts", "@app/missing", Err("absolute_or_bare_import")),
        ],
    );
}

/// #1131: an authored specifier mapping owns its prefix, before `paths`, and names literal
/// paths only.
#[test]
fn specifier_mappings_own_their_prefix() {
    use crate::architecture_inputs::SpecifierMapping;
    let mappings: &'static [SpecifierMapping] = Box::leak(Box::new([
        SpecifierMapping {
            prefix: "web:".into(),
            dir: Some("web".into()),
            suffix: ".js".into(),
            exact: [("pele".to_owned(), "web/vendor/pele.js".to_owned())].into(),
        },
        SpecifierMapping {
            prefix: "lit:".into(),
            dir: None,
            suffix: String::new(),
            exact: [("a".to_owned(), "src/a.ts".to_owned())].into(),
        },
    ]));
    script_fixture(
        &[
            ("src/a.ts", EMPTY),
            ("web/lib.js", EMPTY),
            ("web/lib.ts", EMPTY),
            ("web/vendor/pele.js", EMPTY),
            ("lib.js", EMPTY),
        ],
        // `paths` would map every `web:` specifier elsewhere; the mapping comes first.
        Some(r#"{"compilerOptions":{"paths":{"web:*":["src/a.ts"],"lit:*":["src/a.ts"]}}}"#),
        |resolver, index, work| {
            resolver.specifiers = mappings;
            for (specifier, expected) in [
                ("web:lib", Ok("web/lib.js")),
                ("web:pele", Ok("web/vendor/pele.js")),
                ("lit:a", Ok("src/a.ts")),
                // Literal: no extension candidates, no `index`, nothing outside `dir`.
                ("web:lib.ts", Err("javascript_specifier_not_indexed")),
                ("web:vendor", Err("javascript_specifier_not_indexed")),
                ("web:../lib", Err("javascript_specifier_unmapped")),
                ("web:", Err("javascript_specifier_unmapped")),
                // A prefix without `dir` maps its `exact` names only.
                ("lit:b", Err("javascript_specifier_unmapped")),
                // Other specifiers resolve as before.
                ("other", Err("absolute_or_bare_import")),
            ] {
                assert_eq!(
                    resolve_from(resolver, index, work, "src/a.ts", specifier),
                    expected.map(str::to_owned),
                    "{specifier}"
                );
            }
            assert!(!package_fallback("javascript_specifier_unmapped"));
            assert!(!package_fallback("javascript_specifier_not_indexed"));
        },
    );
}

#[test]
fn base_url_bare_specifier() {
    check(
        &[
            ("a.ts", EMPTY),
            ("src/util/x.ts", EMPTY),
            ("src/dir/index.ts", EMPTY),
            ("util/x.ts", EMPTY),
        ],
        Some(r#"{"compilerOptions":{"baseUrl":"./src"}}"#),
        &[
            ("a.ts", "util/x", Ok("src/util/x.ts")),
            ("a.ts", "dir/", Ok("src/dir/index.ts")),
            ("a.ts", "lodash", Err("absolute_or_bare_import")),
            ("a.ts", "/abs", Err("absolute_or_bare_import")),
        ],
    );
    check(
        &[("a.ts", EMPTY), ("util/x.ts", EMPTY)],
        Some(r#"{"compilerOptions":{"baseUrl":".."}}"#),
        &[("a.ts", "util/x", Err("absolute_or_bare_import"))],
    );
    check(
        &[("a.ts", EMPTY), ("util/x.ts", EMPTY)],
        Some(r#"{"compilerOptions":{}}"#),
        &[("a.ts", "util/x", Err("absolute_or_bare_import"))],
    );
}

#[test]
fn root_dirs_virtual_merge() {
    check(
        &[
            ("src/views/a.ts", EMPTY),
            ("src/views/local.ts", EMPTY),
            ("generated/views/b.ts", EMPTY),
            ("other/c.ts", EMPTY),
            ("extra/views/d.ts", EMPTY),
        ],
        Some(r#"{"compilerOptions":{"rootDirs":["src","generated","extra"]}}"#),
        &[
            ("src/views/a.ts", "./b", Ok("generated/views/b.ts")),
            ("src/views/a.ts", "./d", Ok("extra/views/d.ts")),
            ("src/views/a.ts", "./local", Ok("src/views/local.ts")),
            (
                "src/views/a.ts",
                "./missing",
                Err("module_path_not_indexed"),
            ),
            ("generated/views/b.ts", "./a", Ok("src/views/a.ts")),
            ("generated/views/b.ts", "../../other/c", Ok("other/c.ts")),
        ],
    );
    check(
        &[("src/a.ts", EMPTY), ("generated/b.ts", EMPTY)],
        Some(r#"{"compilerOptions":{}}"#),
        &[("src/a.ts", "./b", Err("module_path_not_indexed"))],
    );
}

#[test]
fn cross_boundary_imports() {
    check(
        &[
            ("a.ts", EMPTY),
            ("b.js", EMPTY),
            ("t.ts", EMPTY),
            ("u.js", EMPTY),
            ("c.cjs", EMPTY),
        ],
        None,
        &[
            ("b.js", "./t", Ok("t.ts")),
            ("b.js", "./t.js", Ok("t.ts")),
            ("a.ts", "./u", Ok("u.js")),
            ("a.ts", "./u.js", Ok("u.js")),
            ("a.ts", "./c.cjs", Ok("c.cjs")),
        ],
    );
}

#[test]
fn tsconfig_unreadable_typed() {
    check(
        &[
            ("src/a.ts", EMPTY),
            ("src/b.ts", EMPTY),
            ("generated/c.ts", EMPTY),
        ],
        Some("{ not json"),
        &[
            ("src/a.ts", "lodash", Err("tsconfig_unreadable")),
            ("src/a.ts", "@app/x", Err("tsconfig_unreadable")),
            ("src/a.ts", "./b", Ok("src/b.ts")),
            ("src/a.ts", "./missing", Err("module_path_not_indexed")),
            ("src/a.ts", "../generated/c", Ok("generated/c.ts")),
            ("src/a.ts", "/abs", Err("absolute_or_bare_import")),
        ],
    );
}

#[test]
fn existing_unknown_reasons_keep_their_strings() {
    script_fixture(
        &[("a.js", EMPTY), ("b.ts", EMPTY), ("b.tsx", EMPTY)],
        None,
        |resolver, index, work| {
            let reason = |from: &str, specifier: Option<&str>, work: &mut Work| {
                resolver
                    .target(index(from), specifier, work, &mut || Ok(()))
                    .unwrap()
            };
            assert_eq!(reason("a.js", None, work), Err("import_escape_unsupported"));
            assert_eq!(
                reason("a.js", Some("lodash"), work),
                Err("absolute_or_bare_import")
            );
            assert_eq!(
                reason("a.js", Some("../../x"), work),
                Err("relative_import_outside_source")
            );
            assert_eq!(
                reason("a.js", Some("./b"), work),
                Err("module_path_ambiguous")
            );
            assert_eq!(
                reason("a.js", Some("./nope"), work),
                Err("module_path_not_indexed")
            );
        },
    );
}

#[test]
fn import_require_clause_static() {
    script_fixture(
        &[
            (
                "use.ts",
                "import m = require(\"./model\");\nexport const v = m;\nconst w = 1;",
            ),
            ("model.ts", EMPTY),
        ],
        None,
        |resolver, index, work| {
            let use_ts = index("use.ts");
            let unit = Arc::clone(&resolver.units[&use_ts]);
            assert_eq!(unit.sources.len(), 1);
            assert_eq!(unit.sources[0].specifier.as_deref(), Some("./model"));
            assert!(unit.sources[0].supported && !unit.sources[0].star);
            assert!(matches!(
                unit.bindings["m"][0].kind,
                BindingKind::Imported { name: None, .. }
            ));
            assert_eq!(
                resolver
                    .target(use_ts, Some("./model"), work, &mut || Ok(()))
                    .unwrap(),
                Ok(index("model.ts"))
            );
            let sites = extract(
                resolver.docs[use_ts],
                &resolver.trees[use_ts],
                work,
                &mut || Ok(()),
            )
            .unwrap();
            assert_eq!(sites.len(), 1);
            assert_eq!(sites[0].spelling, "\"./model\"");
            assert_eq!(sites[0].start, unit.sources[0].start);
            // The namespace binding shadows CommonJS names.
            let hazards = body_hazards(
                resolver.docs[use_ts],
                resolver.trees[use_ts].root_node(),
                work,
                &mut || Ok(()),
            )
            .unwrap();
            assert!(!hazards.dynamic);
        },
    );
}

#[test]
fn export_assignment_unknown() {
    script_fixture(
        &[("a.ts", "export = 1;"), ("b.ts", "export const b = 1;")],
        None,
        |resolver, index, _| {
            assert!(resolver.units[&index("a.ts")].unknown_set);
            assert!(!resolver.units[&index("b.ts")].unknown_set);
        },
    );
}

#[test]
fn cts_ends_export_following() {
    script_fixture(
        &[
            (
                "use.ts",
                "export * from './c.cts';\nexport * from './d.mts';",
            ),
            ("c.cts", "export const a = 1;"),
            ("d.mts", "export const b = 1;"),
        ],
        None,
        |resolver, index, work| {
            let c = resolver
                .exports(index("c.cts"), 1, &Route::new(), work, &mut || Ok(()))
                .unwrap();
            assert!(c.unknown_set && c.names.is_empty());
            let c = resolver
                .named(index("c.cts"), "a", 1, &Route::new(), work, &mut || Ok(()))
                .unwrap();
            assert!(c.unknown);
            let d = resolver
                .exports(index("d.mts"), 1, &Route::new(), work, &mut || Ok(()))
                .unwrap();
            assert!(d.names.contains_key("b") && !d.unknown_set);
        },
    );
}

#[test]
fn typescript_declarations_export() {
    script_fixture(
        &[(
            "decl.ts",
            "export interface I {}\nexport enum E { A }\nexport abstract class C {}\nexport type T = number;\nexport namespace N { export const x = 1; }\nexport function f(a: string): void;\nexport function f(a: number): void;\nexport function f(a: any): void {}\nexport declare const d: number;\nexport declare function g(): void;\ndeclare module \"m\" {}\n",
        )],
        None,
        |resolver, index, work| {
            let decl = index("decl.ts");
            assert!(!resolver.units[&decl].unknown_set);
            for (name, count) in [
                ("I", 1),
                ("E", 1),
                ("C", 1),
                ("T", 1),
                ("N", 1),
                ("f", 1),
                ("d", 1),
                ("g", 1),
            ] {
                let bucket = resolver
                    .named(decl, name, 0, &Route::new(), work, &mut || Ok(()))
                    .unwrap();
                assert!(!bucket.unknown, "{name}");
                assert_eq!(bucket.candidates.len(), count, "{name}");
            }
        },
    );
}

#[test]
fn typescript_dotted_namespace_unknown_set() {
    script_fixture(
        &[("dotted.ts", "export namespace P.Q {}\n")],
        None,
        |resolver, index, _| {
            let dotted = index("dotted.ts");
            assert!(resolver.units[&dotted].unknown_set, "dotted namespace");
        },
    );
}

/// Where a build stops on its budget is a stability rule: the same documents charge the
/// same steps, so the same budget stops them at the same step with the same error.
#[test]
fn catalog_build_and_site_resolution_charge_exact_steps() {
    const BUILD: usize = 1024;
    let documents = indexed(&[
        (
            "use.js",
            "import { value } from './provider.js';\n\
             export * from './provider.js';\n\
             export * from './other.js';\n\
             value();\n",
        ),
        ("provider.js", "export function value() {}\n"),
        (
            "other.js",
            "import { value } from './provider.js';\nexport const other = value;\n",
        ),
    ]);
    let docs: Vec<_> = documents.iter().collect();
    let trees: Vec<_> = docs
        .iter()
        .map(|doc| parse(doc, &mut || Ok(())).unwrap())
        .collect();
    assert!(trees.iter().all(|tree| !tree.root_node().has_error()));
    let document_map: BTreeMap<_, _> = docs
        .iter()
        .enumerate()
        .map(|(i, doc)| (doc.key.clone(), i))
        .collect();
    let selected: Vec<_> = (0..docs.len()).collect();
    let build = |limit, workers| {
        let mut work = Work::new(limit);
        let mut check = || Ok(());
        let request = parallel_check::RequestCheck::new(&mut check);
        let catalog = Catalog::new(
            &docs,
            &trees,
            &document_map,
            &selected,
            &external::JavascriptPackages::default(),
            &js_workspace::Workspaces::default(),
            None,
            &[],
            &mut work,
            &request,
            workers,
        );
        (catalog, work)
    };
    let (catalog, mut work) = build(work::reference_limit(docs.len(), 0), 1);
    let catalog = catalog.unwrap();
    assert_eq!(work.used, BUILD);

    let source = docs
        .iter()
        .position(|doc| doc.key.path == "use.js")
        .unwrap();
    let sites = extract(docs[source], &trees[source], &mut work, &mut || Ok(())).unwrap();
    let extracted = work.used - BUILD;
    let resolved: Vec<_> = sites
        .iter()
        .map(|site| {
            let before = work.used;
            catalog
                .resolve(
                    source,
                    site,
                    &mut BTreeMap::new(),
                    &mut work,
                    &mut || Ok(()),
                )
                .unwrap();
            (site.spelling.as_str(), work.used - before)
        })
        .collect();
    assert_eq!(extracted, 75);
    assert_eq!(
        resolved,
        [
            ("'./provider.js'", 2),
            ("export * from './provider.js';", 3),
            ("export * from './other.js';", 4),
        ]
    );

    // Every budget short of the build's charge fails typed, and which error it is depends
    // only on the budget: two workers' hazard counts are admitted against the request total.
    let mut stops = Vec::<(String, usize)>::new();
    for limit in 0..BUILD {
        let (stopped, _) = build(limit, 2);
        let error = stopped.err().expect("budget stop").to_string();
        match stops.last_mut() {
            Some((last, budgets)) if *last == error => *budgets += 1,
            _ => stops.push((error, 1)),
        }
    }
    let stops: Vec<_> = stops
        .iter()
        .map(|(error, budgets)| (error.as_str(), *budgets))
        .collect();
    assert_eq!(
        stops,
        [
            ("bounded_work: reference owner lookup", 224),
            ("bounded_work: reference work total", 12),
            ("bounded_work: reference owner lookup", 788),
        ]
    );
    let (catalog, work) = build(BUILD, 2);
    assert!(catalog.is_ok());
    assert_eq!(work.used, BUILD);
}
