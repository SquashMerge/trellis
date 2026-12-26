//! What `from P import n` resolves to, from `P`'s initializer (#1956).
use super::*;
use std::collections::BTreeMap;

/// What one initializer proves about `n`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Proves {
    /// The submodule, when it is captured; nothing when it is not.
    Submodule,
    /// The initializer's own binding, when no submodule is captured; nothing when one is.
    Initializer,
    /// Nothing, either way.
    Unproved,
}
use Proves::*;

/// Every way an initializer can touch `n` that the design and its reviews collected. Each was
/// run in CPython with and without `P/n.py`: where it loads, no row proves another file than
/// the one that gives `n`.
const FORMS: &[(&str, Proves)] = &[
    ("", Submodule),
    ("def n(): pass", Initializer),
    ("from . import n", Submodule),
    ("import P.n as n", Unproved),
    ("from .n import n", Unproved),
    ("from .n import v", Submodule),
    ("from .o import *", Unproved),
    ("from .o import *\nfrom . import n", Unproved),
    ("from . import n\nfrom .o import *", Unproved),
    ("from __future__ import annotations as n", Unproved),
    ("f\"{(n := 42)}\"", Unproved),
    ("g=globals(); g[\"n\"]=42", Unproved),
    ("__getattr__=lambda x:42", Unproved),
    ("from .l import __getattr__", Unproved),
    ("from .l import *", Unproved),
    ("__getattr__,q=(lambda x:42),1", Unproved),
    ("def __getattr__(x): return 42", Unproved),
    (
        "import builtins\nbuiltins.exec(\"n=42\",globals())",
        Unproved,
    ),
    ("d=locals(); d[\"n\"]=42", Unproved),
    ("d=vars(); d[\"n\"]=42", Unproved),
    ("if False: n=42", Unproved),
    ("if True: n=42", Unproved),
    ("n=42\ndel n", Unproved),
    ("try: 1/0\nexcept Exception as n: pass", Unproved),
    ("x=[n for n in (1,)]", Unproved),
    ("n: int", Unproved),
    ("n: int = 1", Initializer),
    ("def f():\n global n\n n=42\nf()", Unproved),
    ("for n in (1,2): pass", Unproved),
    ("with open(__file__) as n: pass", Unproved),
    ("class n: pass", Initializer),
    ("n=m=42", Unproved),
    ("(n,m)=(1,2)", Unproved),
    ("from os import path as n", Initializer),
    ("import os as n", Initializer),
    ("from . import o as n", Initializer),
    (
        "try:\n from . import n\nexcept ImportError:\n n=None",
        Unproved,
    ),
    (
        "try:\n from . import n\nexcept ImportError: pass",
        Submodule,
    ),
    (
        "import sys\nsetattr(sys.modules[__name__],\"n\",42)",
        Unproved,
    ),
    ("match 42:\n case n: pass", Unproved),
    ("n=42\nfrom .n import v", Unproved),
    ("import P.n", Submodule),
    ("class C:\n n=1", Unproved),
    ("def f(n): return n", Unproved),
    ("n=1\nn+=1", Unproved),
    ("import n", Initializer),
    ("x=1\nx if (n:=5) else 0", Unproved),
    ("n=7\nif False: del n", Unproved),
    ("a = n = 42", Unproved),
    ("n=1\ndel (n,)", Unproved),
    ("import P\nP.n=1\ndel P.n", Unproved),
    ("ｎ = 42", Initializer),
    ("𝐧 = 42", Initializer),
    ("𝗀𝗅𝗈𝖻𝖺𝗅𝗌()[\"n\"] = 42", Unproved),
    ("# coding: unicode_escape\n# \\u000an = 42", Unproved),
    ("# x\rn = 42", Unproved),
    ("n = 1\nimport P.n", Unproved),
    ("from P import n", Unproved),
    ("from . import n as m", Submodule),
    ("from . import o as n", Initializer),
    ("# -*- coding: utf-8 -*-\nn = 1", Initializer),
    ("n = 1\nfrom .o import *", Unproved),
    // In a class, `__n` is `_C__n`, another name.
    ("class C:\n global __n\n __n = 42", Submodule),
    // Reads and unrelated bindings leave the submodule alone.
    (
        "import os\nx: int = os.n(n=1)[n:2]\n@x.n\ndef f(a=n) -> n: return [n for a in n]",
        Submodule,
    ),
    (
        "from . import n\n__all__ = ['n']\nprint(f'{n.v!r:>{n.w}}')",
        Submodule,
    ),
    (
        "from . import n\nif n.v:\n    m = n.v\nelse:\n    raise ValueError(n)",
        Submodule,
    ),
    // Reads leave the initializer's own binding alone too.
    ("n = 1\n__all__ = ['n']\ndef f(): return n + 1", Initializer),
    ("@decorated\ndef n(): pass", Initializer),
    ("async def n(): pass", Initializer),
    ("from .o import n", Initializer),
    ("from ..other import n", Initializer),
    // The package's own attribute again, spelled relative to its parent.
    ("from ..P import n", Unproved),
    ("from . . import n", Initializer),
    ("import x.P as n\nimport q.n", Unproved),
    ("lambda n: 1", Unproved),
    ("lambda a=(n := 1): a", Unproved),
    ("with a as (n, b): pass", Unproved),
    ("[n, *m] = x", Unproved),
    ("n[0] = 1", Submodule),
    ("x.n = 1", Unproved),
    ("type n = int", Unproved),
    ("def f[n](): pass", Unproved),
    ("while (n := 0): pass", Unproved),
    ("try: pass\nexcept* E as n: pass", Unproved),
    ("def f():\n def g():\n  nonlocal n", Unproved),
    (
        "import sys\nsys.modules[__name__].__dict__['n'] = 42",
        Unproved,
    ),
    ("__path__.append('x')\nn = 1", Unproved),
    ("exec('n = 42')", Unproved),
    ("# vim: set fileencoding=latin-1 :\nn = 1", Unproved),
    ("#!/usr/bin/python\n# coding=utf8\nn = 1", Initializer),
    ("x = 1\nn = 2 +", Unproved),
    // Syntax the parser accepts and the reader doesn't list, here Python 2's.
    ("print 1", Unproved),
    ("n = 1\nprint 1", Unproved),
    ("print >>f, 1", Unproved),
    ("def f():\n print 1", Unproved),
    // Newer syntax leaves an unrelated name alone.
    ("try: pass\nexcept* E as m: pass", Submodule),
    ("try: pass\nexcept* E: pass\nn = 1", Initializer),
    ("from . import n as 𝐧", Submodule),
    ("from __future__ import annotations", Submodule),
    ("from __future__ import annotations\nn = 1", Initializer),
    ("from . \\\n import (n, # here\n o)", Submodule),
    ("from . o import n", Initializer),
    ("import P . n as m", Submodule),
];

fn documents(files: &[(&str, &str)]) -> Vec<DocumentInput> {
    super::tests::documents_with(files)
}

/// The resolution of every import statement of the file `importer`, by its module's
/// spelling: target paths, and the residual.
fn resolved(
    documents: &[DocumentInput],
    manifests: &[external::ManifestInput],
    importer: &str,
) -> Vec<(Vec<String>, Option<&'static str>)> {
    let docs: Vec<_> = documents.iter().collect();
    let trees: Vec<_> = docs
        .iter()
        .map(|doc| parse(doc, &mut || Ok(())).unwrap())
        .collect();
    let selected: Vec<_> = (0..docs.len()).collect();
    let mut work = Work::new(work::reference_limit(docs.len(), 1 << 24));
    let catalog = Catalog::new(&docs, &trees, manifests, &selected, &mut work, &mut || {
        Ok(())
    })
    .unwrap();
    let source = docs
        .iter()
        .position(|doc| doc.key.path == importer)
        .unwrap();
    let mut sites = extract(docs[source], &trees[source], &mut work, &mut || Ok(())).unwrap();
    sites.dedup_by_key(|site| (site.start, site.end));
    sites
        .iter()
        .map(|site| {
            let result = catalog
                .resolve(
                    source,
                    site,
                    &mut BTreeMap::new(),
                    &mut work,
                    &mut || Ok(()),
                )
                .unwrap();
            let targets = result
                .targets
                .iter()
                .map(|target| match target {
                    Target::Native(document) => docs[*document].key.path.clone(),
                    Target::External(identity) => identity.package.clone(),
                })
                .collect();
            (targets, result.residual)
        })
        .collect()
}

const UNPROVED: Option<&str> = Some("python_imported_name_unproved");

fn single(files: &[(&str, &str)], text: &str) -> (Vec<String>, Option<&'static str>) {
    let mut files = files.to_vec();
    files.push(("use.py", text));
    let mut found = resolved(&documents(&files), &[], "use.py");
    assert_eq!(found.len(), 1, "{text}");
    found.pop().unwrap()
}
fn paths(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

#[test]
fn initializer_forms_prove_only_what_they_leave_or_bind() {
    // One checkout with every form twice: `with<i>/P` has the submodule, `without<i>/P` has not.
    let mut files = Vec::new();
    let mut importer = String::new();
    for (index, (form, _)) in FORMS.iter().enumerate() {
        for variant in ["with", "without"] {
            let package = format!("{variant}{index}");
            files.push((format!("{package}/__init__.py"), String::new()));
            files.push((format!("{package}/P/__init__.py"), format!("{form}\n")));
            files.push((format!("{package}/P/o.py"), "v = 1\n".to_owned()));
            importer.push_str(&format!("from {package}.P import n\n"));
            if variant == "with" {
                files.push((format!("{package}/P/n.py"), "v = 1\n".to_owned()));
            }
        }
    }
    files.push(("use.py".to_owned(), importer));
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let found = resolved(&documents(&files), &[], "use.py");
    assert_eq!(found.len(), 2 * FORMS.len());
    let unproved = (Vec::new(), UNPROVED);
    let mut wrong = Vec::new();
    for (index, (form, proves)) in FORMS.iter().enumerate() {
        let submodule = (vec![format!("with{index}/P/n.py")], None);
        let initializer = (vec![format!("without{index}/P/__init__.py")], None);
        let expected = match proves {
            Submodule => [submodule, unproved.clone()],
            Initializer => [unproved.clone(), initializer],
            Unproved => [unproved.clone(), unproved.clone()],
        };
        if found[2 * index..2 * index + 2] != expected {
            wrong.push((form, proves, &found[2 * index..2 * index + 2]));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The imported name itself: compared as Python compares identifiers, whatever its alias.
#[test]
fn imported_names_are_compared_as_python_identifiers() {
    let files = [
        ("P/__init__.py", "class C:\n    global __n\n    __n = 42\n"),
        ("P/_C__n.py", ""),
        ("Q/__init__.py", "from .o import f\nm = 1\n"),
        ("Q/n.py", ""),
        ("Q/o.py", "def f(): pass\n"),
        ("Q/__file__.py", ""),
        ("Q/annotations.py", ""),
        ("R/__init__.py", "from __future__ import annotations\n"),
        ("R/annotations.py", ""),
        ("R/n.py", ""),
        ("plain.py", "def f(): pass\n"),
        ("S/__init__.py", ""),
        ("S/n.py", ""),
        ("Ｓ/__init__.py", ""),
        ("Ｓ/n.py", ""),
        ("S/T/__init__.py", ""),
        ("S/T/n.py", ""),
    ];
    let init = || (paths(&["Q/__init__.py"]), None);
    let none = || (Vec::new(), UNPROVED);
    for (text, expected) in [
        ("from P import _C__n\n", none()),
        ("from Q import n\n", (paths(&["Q/n.py"]), None)),
        ("from Q import n as other\n", (paths(&["Q/n.py"]), None)),
        ("from Q import 𝐧 as n\n", (paths(&["Q/n.py"]), None)),
        ("from Q import 𝐦\n", init()),
        ("from Q import f\n", init()),
        ("from Q import missing\n", none()),
        ("from Q import __file__\n", none()),
        ("from Q import __path__\n", none()),
        (
            "from Q import annotations\n",
            (paths(&["Q/annotations.py"]), None),
        ),
        ("from R import annotations\n", none()),
        ("from R import n\n", (paths(&["R/n.py"]), None)),
        // A plain module is the target of all its names, found or not.
        (
            "from plain import f, missing\n",
            (paths(&["plain.py"]), None),
        ),
        ("import Q.n\n", (paths(&["Q/n.py"]), None)),
        ("import Q\n", init()),
        // The path is compared the same way, and file names stay as they are.
        ("from Ｓ import n\n", (paths(&["S/n.py"]), None)),
        ("import Ｓ.𝐧\n", (paths(&["S/n.py"]), None)),
        (
            "from S . T import n, missing\n",
            (paths(&["S/T/n.py"]), UNPROVED),
        ),
        ("import S . T . n as m\n", (paths(&["S/T/n.py"]), None)),
        (
            "if x:\n    from Q import n\n",
            (Vec::new(), Some("python_conditional_import")),
        ),
    ] {
        assert_eq!(single(&files, text), expected, "{text}");
    }
}

/// Python renames `__n` inside `class C` to `_C__n`, in an import as elsewhere.
#[test]
fn names_a_class_renames_prove_nothing() {
    let files = [
        ("P/__init__.py", "__n = 1\n_C__m = 1\n"),
        ("P/a.py", ""),
        ("P/_C__n.py", ""),
        ("__P/__init__.py", ""),
        ("__P/n.py", ""),
        ("_C__P/__init__.py", ""),
        ("_C__P/n.py", ""),
        (
            "Q/__init__.py",
            "import Q\nclass C:\n    def __init__(self): self.__x = 1\n    Q.__n = 42\n",
        ),
        ("Q/_C__n.py", ""),
        ("Q/_n_.py", ""),
        ("Q/a.py", ""),
    ];
    let none = || (Vec::new(), UNPROVED);
    for (text, expected) in [
        ("class C:\n    from __P import n\n", none()),
        ("class C:\n    import __P\n", none()),
        ("class C:\n    import __P as p\n", none()),
        ("class C:\n    from P import __n\n", none()),
        ("class C:\n    from P import _＿n\n", none()),
        (
            "class C:\n    def f(self):\n        from __P import n\n",
            none(),
        ),
        (
            "class C:\n    from P import __n, a\n",
            (paths(&["P/a.py"]), UNPROVED),
        ),
        (
            "class C:\n    if x:\n        from __P import n\n",
            (Vec::new(), Some("python_conditional_import")),
        ),
        (
            "class C:\n    from P import a\n",
            (paths(&["P/a.py"]), None),
        ),
        ("from __P import n\n", (paths(&["__P/n.py"]), None)),
        ("import __P\n", (paths(&["__P/__init__.py"]), None)),
        ("from P import __n\n", (paths(&["P/__init__.py"]), None)),
        // The package can bind such a name out of sight, whatever its initializer shows.
        ("from P import _C__n\n", none()),
        ("from P import _C__m\n", none()),
        ("from Q import _C__n\n", none()),
        (
            "from Q import a, _n_\n",
            (paths(&["Q/_n_.py", "Q/a.py"]), None),
        ),
    ] {
        assert_eq!(single(&files, text), expected, "{text}");
    }
}

/// A grammar update can't add a node kind that the reader has not been taught.
#[test]
fn the_reader_accounts_for_every_node_kind_of_the_grammar() {
    let left_out = [
        ("chevron", "part of Python 2's `print >>f`"),
        (
            "exec_statement",
            "Python 2: runs code the syntax does not show",
        ),
        ("print_statement", "Python 2"),
        ("wildcard_import", "binds names it does not show"),
    ];
    let language: tree_sitter::Language = tree_sitter_python::LANGUAGE.into();
    let kinds: std::collections::BTreeSet<_> = (0..language.node_kind_count() as u16)
        .filter(|id| language.node_kind_is_named(*id) && language.node_kind_is_visible(*id))
        .filter_map(|id| language.node_kind_for_id(id))
        .collect();
    let known: std::collections::BTreeSet<_> = initializer::KINDS
        .into_iter()
        .chain(left_out.map(|(kind, _)| kind))
        .collect();
    assert_eq!(kinds, known);
    assert!(initializer::KINDS.is_sorted());
}

/// The names of one statement share one site: every proved name's target, in any order, and
/// one residual when a name is unproved.
#[test]
fn a_statement_keeps_proved_names_beside_an_unproved_one() {
    let files = [
        ("P/__init__.py", "def f(): pass\nif f: g = 1\n"),
        ("P/a.py", ""),
        ("P/b.py", ""),
    ];
    let all = paths(&["P/__init__.py", "P/a.py", "P/b.py"]);
    for (text, expected) in [
        ("from P import a, b\n", (all[1..].to_vec(), None)),
        ("from P import b, f, a\n", (all.clone(), None)),
        ("from P import g, a\n", (paths(&["P/a.py"]), UNPROVED)),
        ("from P import a, g\n", (paths(&["P/a.py"]), UNPROVED)),
        (
            "from P import f, g, b\n",
            (paths(&["P/__init__.py", "P/b.py"]), UNPROVED),
        ),
        ("from P import (g)\n", (Vec::new(), UNPROVED)),
    ] {
        assert_eq!(single(&files, text), expected, "{text}");
    }
}

/// Relative imports, and a package's import of its own submodule.
#[test]
fn relative_imports_name_submodules() {
    let found = resolved(
        &documents(&[
            ("P/__init__.py", "from . import a\nfrom .util import run\n"),
            (
                "P/a.py",
                "from . import util\nfrom .util import run\nfrom . import run\nfrom . util import run\n",
            ),
            ("P/util.py", "def run(): pass\n"),
        ]),
        &[],
        "P/a.py",
    );
    assert_eq!(
        found,
        [
            (paths(&["P/util.py"]), None),
            (paths(&["P/util.py"]), None),
            (paths(&["P/__init__.py"]), None),
            (paths(&["P/util.py"]), None),
        ]
    );
    let own = resolved(
        &documents(&[("P/__init__.py", "from . import a\n"), ("P/a.py", "")]),
        &[],
        "P/__init__.py",
    );
    assert_eq!(own, [(paths(&["P/a.py"]), None)]);
}

/// Only exactly one captured file is a submodule, and only no captured file is none.
#[test]
fn ambiguous_and_directory_only_submodules_prove_nothing() {
    let bound = ("P/__init__.py", "n = 1\n");
    let empty = ("P/__init__.py", "");
    let none = (Vec::new(), UNPROVED);
    for files in [
        vec![bound, ("P/n.py", ""), ("P/n/__init__.py", "")],
        vec![empty, ("P/n.py", ""), ("P/n/__init__.py", "")],
        vec![bound, ("P/n/below.py", "")],
        vec![empty, ("P/n/below.py", "")],
        vec![empty],
    ] {
        assert_eq!(single(&files, "from P import n\n"), none, "{files:?}");
    }
    assert_eq!(
        single(&[empty, ("P/n/__init__.py", "")], "from P import n\n"),
        (paths(&["P/n/__init__.py"]), None)
    );
    assert_eq!(
        single(&[bound, ("P/nn.py", "")], "from P import n\n"),
        (paths(&["P/__init__.py"]), None)
    );
}

/// A package under a declared source root whose directory is a package itself: the reader
/// needs no package path, so `import P.n` still counts as loading the submodule.
#[test]
fn a_source_root_that_is_a_package_hides_no_submodule_import() {
    let manifest = |text: &str, source_set_id: &str| external::ManifestInput {
        source_set_id: source_set_id.into(),
        native_revision_id: "revision".into(),
        dependency_hash: "dependencies".into(),
        path: "pyproject.toml".into(),
        content_hash: Some("hash".into()),
        bytes: Some(text.as_bytes().to_vec()),
    };
    for (initializer, expected) in [
        ("n = 1\nimport P.n\n", (Vec::new(), UNPROVED)),
        ("n = 1\n", (paths(&["src/P/__init__.py"]), None)),
    ] {
        let documents = documents(&[
            ("src/__init__.py", ""),
            ("src/P/__init__.py", initializer),
            ("use.py", "from P import n\n"),
        ]);
        let manifest = manifest(
            "[tool.setuptools.packages.find]\nwhere = ['src']\n",
            &documents[0].key.source_set_id,
        );
        assert_eq!(resolved(&documents, &[manifest], "use.py"), [expected]);
    }
}

/// An initializer whose syntax is beyond the walk's bounds proves nothing, for either target.
#[test]
fn an_initializer_past_the_syntax_bounds_proves_nothing() {
    let deep = format!("n = 1\nx = {}1{}\n", "(".repeat(DEPTH), ")".repeat(DEPTH));
    for (files, text) in [
        (vec![("P/__init__.py", deep.as_str())], "from P import n\n"),
        (
            vec![("P/__init__.py", deep.as_str()), ("P/a.py", "")],
            "from P import a\n",
        ),
    ] {
        assert_eq!(single(&files, text), (Vec::new(), UNPROVED));
    }
}
