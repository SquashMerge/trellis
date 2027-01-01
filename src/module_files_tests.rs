use super::*;
use std::cell::RefCell;
use std::rc::Rc;

fn with_look_hook<T>(hook: impl FnMut(&str) + 'static, run: impl FnOnce() -> T) -> T {
    LOOK_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LOOK_HOOK.with(|slot| *slot.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    run()
}

fn source(path: &str, text: &str, language: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        hash: crate::native_ids::digest(b"", format!("{path}\0{text}").as_bytes()),
        language: language.into(),
        text: text.into(),
    }
}

/// A checkout of `files`, where a text `-> target` is a link, and the files of `indexed`.
fn checkout(files: &[(&str, &str)], indexed: &[&str]) -> (tempfile::TempDir, Vec<SourceFile>) {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let at = dir.path().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        match text.strip_prefix("-> ") {
            Some(target) => std::os::unix::fs::symlink(target, &at).unwrap(),
            None if *text == "folder" => std::fs::create_dir(&at).unwrap(),
            None => std::fs::write(&at, text).unwrap(),
        }
    }
    let sources = indexed
        .iter()
        .map(|path| {
            let (_, text) = files.iter().find(|(at, _)| at == path).unwrap();
            let language = if path.ends_with(".rs") {
                "rust"
            } else {
                "javascript"
            };
            source(path, text, language)
        })
        .collect();
    (dir, sources)
}

/// The files with an unclear `mod name;`, and where.
fn unclear(files: &[(&str, &str)], indexed: &[&str]) -> Vec<(String, usize)> {
    let (dir, sources) = checkout(files, indexed);
    let modules = ModuleFiles::default();
    let cancel = CancelFlag::default();
    modules.look(dir.path(), &sources, &cancel).unwrap();
    modules.look_again(dir.path());
    sources
        .iter()
        .filter_map(|file| {
            let at = modules.unclear(dir.path(), &file.path).unwrap()?;
            Some((file.path.clone(), at))
        })
        .collect()
}

const X: &str = "pub fn x() {}\n";

/// A file's `mod name;` leads into its own folder or the one named like it, whoever loads it.
#[test]
fn a_module_file_that_is_indexed_is_clear_in_either_folder() {
    for (owner, text, file) in [
        ("src/main.rs", "mod x;", "src/x.rs"),
        ("src/main.rs", "mod x;", "src/x/mod.rs"),
        ("main.rs", "pub(crate) mod x;", "x.rs"),
        ("src/a.rs", "mod x;", "src/a/x.rs"),
        ("src/a.rs", "mod x;", "src/x.rs"),
        ("src/a/mod.rs", "mod x;", "src/a/x.rs"),
        ("src/a.rs", "mod b { mod c { mod x; } }", "src/a/b/c/x.rs"),
        ("src/a.rs", "mod b { mod x; }", "src/b/x/mod.rs"),
        ("src/a.rs", "mod r#type;", "src/a/type.rs"),
        ("src/a.rs", "mod r#type { mod x; }", "src/a/type/x.rs"),
        ("src/a.rs", "mod cafe\u{301};", "src/a/caf\u{e9}.rs"),
        ("src/a.rs", "#[path = \"x.rs\"] mod y;", "src/x.rs"),
        ("src/a.rs", "#[path = \"../b/./x.rs\"] mod y;", "b/x.rs"),
        ("src/a.rs", "#[path /* a */ = \"x.rs\"] mod y;", "src/x.rs"),
        (
            "src/a.rs",
            "mod b { #[path = \"x.rs\"] mod y; }",
            "src/a/b/x.rs",
        ),
        (
            "src/a.rs",
            "#![allow(unused)] // path\n#[cfg(test)]\n/// doc\n#[doc = \"path\"]\nmod /* a */ x /* b */ ;",
            "src/a/x.rs",
        ),
    ] {
        assert_eq!(
            unclear(&[(owner, text), (file, X)], &[owner, file]),
            [],
            "{text} {file}"
        );
        // The same file, not indexed.
        let at = text.rfind("mod ").unwrap();
        assert_eq!(
            unclear(&[(owner, text), (file, X)], &[owner]),
            [(owner.to_owned(), at)],
            "{text} {file}"
        );
    }
    // Two candidates, both indexed.
    let files = [("src/a.rs", "mod x;"), ("src/x.rs", X), ("src/a/x.rs", X)];
    assert_eq!(unclear(&files, &["src/a.rs", "src/x.rs", "src/a/x.rs"]), []);
}

/// One candidate is indexed, and another is there but isn't an indexed Rust file under its
/// path: rustc may load that one.
#[test]
fn a_decoy_never_hides_a_candidate_that_is_not_indexed() {
    for (path, text) in [
        ("src/x.rs", X),
        ("src/x/mod.rs", X),
        ("src/a/x/mod.rs", X),
        ("src/x.rs", "folder"),
        ("src/x.rs", "-> a/x.rs"),
        ("src/x.rs", "-> nowhere.rs"),
        ("src/x", "-> a"),
        ("src/x", "-> nowhere"),
        ("src/x", "a file where a folder would be"),
    ] {
        let files = [("src/a.rs", "mod x;"), ("src/a/x.rs", X), (path, text)];
        assert_eq!(
            unclear(&files, &["src/a.rs", "src/a/x.rs"]),
            [("src/a.rs".to_owned(), 0)],
            "{path} {text}"
        );
    }
    // Indexed, but as another language: callers in Rust never search it.
    let files = [
        ("src/a.rs", "#[path = \"x.js\"] mod x;"),
        ("src/x.js", "pub fn f() {}"),
    ];
    assert_eq!(unclear(&files, &["src/a.rs", "src/x.js"]).len(), 1);
}

/// A name that differs in case or Unicode form isn't the indexed file, whatever the file
/// system says.
#[test]
fn a_name_is_the_indexed_one_only_if_it_is_spelled_the_same() {
    let files = [("src/a.rs", "mod X;"), ("src/x.rs", X)];
    assert_eq!(unclear(&files, &["src/a.rs", "src/x.rs"]).len(), 1);
    let files = [
        ("src/a.rs", "#[path = \"cafe\u{301}.rs\"] mod x;"),
        ("src/caf\u{e9}.rs", X),
    ];
    assert_eq!(unclear(&files, &["src/a.rs", "src/caf\u{e9}.rs"]).len(), 1);
}

/// Every form of `mod name;` the rule doesn't read, each with every file indexed it could
/// mean.
#[test]
fn a_form_of_mod_the_rule_does_not_read_is_unclear() {
    for text in [
        "#[path = r\"x.rs\"] mod x;",
        "#[path = \"\\x78.rs\"] mod x;",
        "#[path = \"/x.rs\"] mod x;",
        "#[path = \"../../x.rs\"] mod x;",
        "#[path = \"..\"] mod x;",
        "#[path = \"\"] mod x;",
        "#[path = concat!(\"x\", \".rs\")] mod x;",
        "#[r#path = \"x.rs\"] mod x;",
        "#[path = \"x.rs\"] #[path = \"x.rs\"] mod x;",
        "#[cfg_attr(all(), path = \"x.rs\")] mod x;",
        "#[path = \"b\"] mod b { mod x; }",
        "#![path = \"x.rs\"]\nmod x;",
        "#![cfg_attr(all(), path = \"x.rs\")]\nmod x;",
        "mod b { #![path = \"b\"] mod x; }",
        "fn f() { mod x; }",
        "fn f() { mod b { mod x; } }",
        "const V: u8 = { mod b { #[path = \"x.rs\"] mod x; } 1 };",
        "static V: u8 = { mod x; 1 };",
        "mod x; fn broken( {",
        "mod x; const S: &str = \"open",
    ] {
        let files = [
            ("src/a.rs", text),
            ("src/x.rs", X),
            ("src/a/x.rs", X),
            ("src/b/x.rs", X),
            ("src/a/b/x.rs", X),
        ];
        let indexed = files.map(|(path, _)| path);
        assert_eq!(unclear(&files, &indexed).len(), 1, "{text}");
    }
}

/// A `mod` in a macro, a comment or a string is no `mod name;` here.
#[test]
fn a_mod_in_a_macro_or_text_is_left_to_its_own_rules() {
    for text in [
        "cfg_if! { if #[cfg(unix)] { mod x; } }",
        "macro_rules! m { () => { mod x; } }",
        "fn f() { m! { mod x; } }",
        "// mod x;\n/* mod x; */ const S: &str = \"mod x;\";",
        "#[doc(mod x;)] fn f() {}",
        "mod x { fn f() {} }",
        "fn r#mod(x: u8) {}",
    ] {
        assert_eq!(unclear(&[("src/a.rs", text)], &["src/a.rs"]), [], "{text}");
    }
}

/// The file's first unclear `mod name;` is reported, and each file by itself.
#[test]
fn each_file_has_its_first_unclear_place() {
    let text = "mod x;\nmod gone;\nmod lost;\n";
    let files = [
        ("src/a.rs", text),
        ("src/x.rs", X),
        ("src/b.rs", "mod x;\nmod gone;"),
    ];
    assert_eq!(
        unclear(&files, &["src/a.rs", "src/x.rs", "src/b.rs"]),
        [("src/a.rs".to_owned(), 7), ("src/b.rs".to_owned(), 7)]
    );
}

/// Renames `from` to `to` in `root` before the entry `at` is looked at for the `nth` time, for
/// each of `moves`.
type Move = (&'static str, usize, &'static str, &'static str);
fn moving(root: &Path, moves: &[Move]) -> impl FnMut(&str) + use<> {
    let root = root.to_owned();
    let moves = moves.to_vec();
    let counts: Rc<RefCell<HashMap<String, usize>>> = Rc::default();
    move |path| {
        let mut counts = counts.borrow_mut();
        let count = counts.entry(path.to_owned()).or_default();
        *count += 1;
        for (at, nth, from, to) in &moves {
            if at == &path && nth == count {
                std::fs::rename(root.join(from), root.join(to)).unwrap();
            }
        }
    }
}

/// #2154, the race of two lookups: the module's file, which isn't indexed, moves from one
/// candidate to the other after the first was looked at. It is there all the time, and both
/// candidates look absent. Both orders, once, and moved back so that the next look sees the
/// same.
#[test]
fn a_file_that_moves_between_two_lookups_is_noticed() {
    const A: &str = "src/a/x.rs";
    const B: &str = "src/a/x/mod.rs";
    // Each look reads `src/x.rs`, `src/x`, `src/a`, A, `src/a/x`, then B.
    for moves in [
        // At B while A is read, at A while B is read.
        vec![(B, 1, B, A)],
        vec![(B, 1, B, A), ("src/a", 2, A, B), (B, 2, B, A)],
    ] {
        let files = [
            ("src/a.rs", "mod x;"),
            ("src/x.rs", X),
            ("src/a/x/mod.rs", X),
        ];
        let (dir, sources) = checkout(&files, &["src/a.rs", "src/x.rs"]);
        let modules = ModuleFiles::default();
        let cancel = CancelFlag::default();
        with_look_hook(moving(dir.path(), &moves), || {
            modules.look(dir.path(), &sources, &cancel).unwrap();
            modules.look_again(dir.path());
        });
        assert_eq!(
            modules.unclear(dir.path(), "src/a.rs").unwrap(),
            Some(0),
            "{moves:?}"
        );
    }
}

/// Another change in a folder on the way is no reason for a gap once a further look agrees.
#[test]
fn a_change_that_settles_leaves_the_module_clear() {
    let files = [("src/a.rs", "mod x;"), ("src/x.rs", X), ("src/note", "")];
    let (dir, sources) = checkout(&files, &["src/a.rs", "src/x.rs"]);
    let modules = ModuleFiles::default();
    modules
        .look(dir.path(), &sources, &CancelFlag::default())
        .unwrap();
    std::fs::rename(dir.path().join("src/note"), dir.path().join("src/other")).unwrap();
    modules.look_again(dir.path());
    assert_eq!(modules.unclear(dir.path(), "src/a.rs").unwrap(), None);

    // Changes that go on past the last look aren't settled.
    let modules = ModuleFiles::default();
    let root = dir.path().to_owned();
    let mut count = 0;
    with_look_hook(
        move |path| {
            if path == "src/x.rs" {
                count += 1;
                std::fs::write(root.join(format!("src/new{count}")), "").unwrap();
            }
        },
        || {
            modules
                .look(dir.path(), &sources, &CancelFlag::default())
                .unwrap();
            modules.look_again(dir.path());
        },
    );
    assert_eq!(modules.unclear(dir.path(), "src/a.rs").unwrap(), Some(0));
}

/// A file past the number of modules looked up is unclear at its first.
#[test]
fn a_bound_leaves_a_module_unclear() {
    let many = "mod x;\n".repeat(DECLARATIONS + 1);
    let files = [("src/a.rs", many.as_str()), ("src/x.rs", X)];
    assert_eq!(
        unclear(&files, &["src/a.rs", "src/x.rs"]),
        [("src/a.rs".to_owned(), 0)]
    );
}
