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

/// Runs `hook` for each name that a folder lists; where it says true, the look misses the name.
fn with_list_hook<T>(hook: impl FnMut(&str) -> bool + 'static, run: impl FnOnce() -> T) -> T {
    LIST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LIST_HOOK.with(|slot| *slot.borrow_mut() = None);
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
    modules.settle(dir.path(), &cancel).unwrap();
    sources
        .iter()
        .filter_map(|file| {
            let at = modules.unclear(&file.path).unwrap()?;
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
    // Also if another candidate is indexed, and for a folder on the way.
    for (module, file, decoy) in [
        ("mod x;", "src/x.rs", "src/a/X/mod.rs"),
        ("mod x;", "src/x.rs", "src/a/X.rs"),
        ("mod x;", "src/x.rs", "src/A/x.rs"),
        ("mod caf\u{e9};", "src/caf\u{e9}.rs", "src/a/cafe\u{301}.rs"),
        (
            "mod caf\u{e9};",
            "src/caf\u{e9}.rs",
            "src/a/cafe\u{301}/mod.rs",
        ),
        // The small and the capital sharp s.
        ("mod \u{df};", "src/\u{df}.rs", "src/a/\u{1e9e}/mod.rs"),
        ("mod \u{df};", "src/\u{df}.rs", "src/a/\u{1e9e}.rs"),
        ("mod stra\u{df}e;", "src/stra\u{df}e.rs", "src/a/STRASSE.rs"),
    ] {
        let files = [("src/a.rs", module), (file, X), (decoy, X)];
        assert_eq!(unclear(&files, &["src/a.rs", file]).len(), 1, "{decoy}");
    }
}

/// Every letter has the form of its lower and upper case, and of each Unicode form.
#[test]
fn a_letter_has_the_folded_form_of_its_other_forms() {
    use icu_normalizer::ComposingNormalizerBorrowed;
    let composed = ComposingNormalizerBorrowed::new_nfc();
    let decomposed = DecomposingNormalizerBorrowed::new_nfd();
    for letter in '\0'..=char::MAX {
        let text = letter.to_string();
        let form = folded(&text);
        let title: String = letter.to_uppercase().flat_map(char::to_lowercase).collect();
        for other in [
            letter.to_lowercase().to_string(),
            letter.to_uppercase().to_string(),
            title,
            composed.normalize(&text).into_owned(),
            decomposed.normalize(&text).into_owned(),
        ] {
            assert_eq!(folded(&other), form, "{letter:?} {other:?}");
        }
    }
    // The final sigma, a ligature, the dotless i, and the capital i with a dot.
    for (one, other) in [
        ("\u{3c2}", "\u{3c3}"),
        ("\u{fb01}", "FI"),
        ("\u{131}", "I"),
        ("\u{130}", "i\u{307}"),
    ] {
        assert_eq!(folded(one), folded(other));
    }
}

/// A byte order mark belongs to no word, and shifts no place.
#[test]
fn a_byte_order_mark_hides_no_module() {
    for (text, expected) in [
        ("\u{feff}mod gone;", vec![3]),
        ("\u{feff}mod x;", vec![]),
        ("\u{feff}mod x;\nmod gone;", vec![10]),
        ("\u{feff}mod x; fn broken( {", vec![3]),
    ] {
        let found = unclear(
            &[("src/a.rs", text), ("src/x.rs", X)],
            &["src/a.rs", "src/x.rs"],
        );
        let places: Vec<_> = found.into_iter().map(|(_, at)| at).collect();
        assert_eq!(places, expected, "{text:?}");
    }
}

/// The tree finds a `mod name;` wherever the tokenizer would have stopped, or not seen it.
#[test]
fn a_mod_after_a_form_the_tokenizer_does_not_know_is_found() {
    for before in [
        "macro_rules! m { ($n:literal $s:literal) => {}; }\nm!(0\"a\");\n",
        "macro_rules! m { () => { extern\"C\" fn f() {} }; }\n",
        "#[doc = \"mod a {\"]\n",
    ] {
        for (module, file) in [
            ("mod x;", "src/x.rs"),
            ("#[path = \"x.rs\"] mod r#\u{3b1};", "src/x.rs"),
            ("mod r#\u{3b1};", "src/\u{3b1}.rs"),
            ("mod\n// {\nx;", "src/x.rs"),
        ] {
            let text = format!("{before}{module}");
            let at = before.len() + module.find("mod").unwrap();
            let files = [("src/a.rs", text.as_str()), (file, X)];
            assert_eq!(unclear(&files, &["src/a.rs", file]), [], "{text}");
            let found = unclear(&files, &["src/a.rs"]);
            assert_eq!(found, [("src/a.rs".to_owned(), at)], "{text}");
        }
    }
}

/// A file whose parse is given up has no clear `mod name;`.
#[test]
fn a_file_past_the_parser_limit_is_unclear() {
    let text = format!("mod x;\nfn f() {{ {} }}", "] * ".repeat(40_000));
    assert!(matches!(
        crate::measured_parse::parse(&text, None).unwrap(),
        crate::measured_parse::Parse::Beyond
    ));
    let files = [("src/a.rs", text.as_str()), ("src/x.rs", X)];
    assert_eq!(
        unclear(&files, &["src/a.rs", "src/x.rs"]),
        [("src/a.rs".to_owned(), 0)]
    );
}

/// `..` after a link would lead elsewhere than the path says, and after nothing nowhere.
#[test]
fn a_parent_is_followed_from_a_real_folder_only() {
    let text = "#[path = \"b/../x.rs\"] mod y;";
    for (folder, expected) in [("folder", 0), ("-> ../other", 1), ("a file", 1)] {
        let files = [
            ("src/a.rs", text),
            ("src/x.rs", X),
            ("other/note", ""),
            ("src/b", folder),
        ];
        let found = unclear(&files, &["src/a.rs", "src/x.rs"]);
        assert_eq!(found.len(), expected, "{folder}");
    }
    let files = [("src/a.rs", text), ("src/x.rs", X)];
    assert_eq!(unclear(&files, &["src/a.rs", "src/x.rs"]).len(), 1);
}

/// Inline modules whose path is too long leave a `mod` in them unclear, at no growing cost.
#[test]
fn deep_inline_modules_are_unclear() {
    let depth = PATH_BYTES;
    let text = format!("{}mod x;{}", "mod a {".repeat(depth), "}".repeat(depth));
    let files = [("src/a.rs", text.as_str())];
    assert_eq!(unclear(&files, &["src/a.rs"]).len(), 1);
}

/// A folder that is replaced by a link after its parent was read is never followed.
#[test]
fn a_folder_replaced_by_a_link_is_not_followed() {
    let files = [("src/a.rs", "mod x;"), ("src/x.rs", X), ("src/a/note", "")];
    let (dir, sources) = checkout(&files, &["src/a.rs", "src/x.rs"]);
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("x")).unwrap();
    let root = dir.path().to_owned();
    let target = outside.path().to_owned();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let modules = ModuleFiles::default();
    let cancel = CancelFlag::default();
    with_look_hook(
        {
            let opened = opened.clone();
            move |path| {
                if path == "src/a" && opened.borrow().iter().all(|at| at != path) {
                    std::fs::rename(root.join("src/a"), root.join("src/moved")).unwrap();
                    std::os::unix::fs::symlink(&target, root.join("src/a")).unwrap();
                }
                opened.borrow_mut().push(path.to_owned());
            }
        },
        || {
            modules.look(dir.path(), &sources, &cancel).unwrap();
            modules.settle(dir.path(), &cancel).unwrap();
        },
    );
    assert_eq!(modules.unclear("src/a.rs").unwrap(), Some(0));
    assert!(!opened.borrow().contains(&"src/a/x".to_owned()));
}

/// A folder that can't be read says nothing of what is in it, also if only its names can.
#[test]
fn a_folder_that_cannot_be_read_is_unclear() {
    use std::os::unix::fs::PermissionsExt;
    let files = [("src/a.rs", "mod x;"), ("src/x.rs", X), ("src/a/x", "")];
    let (dir, sources) = checkout(&files, &["src/a.rs", "src/x.rs"]);
    let folder = dir.path().join("src/a");
    std::fs::remove_file(folder.join("x")).unwrap();
    let result = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let modules = ModuleFiles::default();
        let cancel = CancelFlag::default();
        modules.look(dir.path(), &sources, &cancel).unwrap();
        modules.settle(dir.path(), &cancel).unwrap();
        modules.unclear("src/a.rs").unwrap()
    };
    assert_eq!(result(0o755), None);
    // A process with every right, as root in a container, can still read it.
    let denied = {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::read_dir(&folder).is_err()
    };
    assert_eq!(result(0o000), denied.then_some(0));
    assert_eq!(result(0o400), denied.then_some(0));
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A `#[path]` whose value isn't its text is unclear, even if a file of that text is indexed:
/// Rust loads the other one. A line break without a carriage return is as written.
#[test]
fn a_path_that_rust_reads_differently_is_unclear() {
    for (literal, written, loaded) in [
        ("\"a\r\nb.rs\"", "src/a\r\nb.rs", "src/a\nb.rs"),
        ("r\"a\r\nb.rs\"", "src/a\r\nb.rs", "src/a\nb.rs"),
        ("\"a\\\n b.rs\"", "src/a\\\n b.rs", "src/ab.rs"),
    ] {
        let text = format!("#[path = {literal}] mod x;");
        let files = [("src/a.rs", text.as_str()), (written, X), (loaded, X)];
        let found = unclear(&files, &["src/a.rs", written]);
        assert_eq!(found.len(), 1, "{literal:?}");
    }
    let files = [
        ("src/a.rs", "#[path = \"a\nb.rs\"] mod x;"),
        ("src/a\nb.rs", X),
    ];
    assert_eq!(unclear(&files, &["src/a.rs", "src/a\nb.rs"]), []);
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
        "#[path = \"x.rs/\"] mod x;",
        "#[path = \"x.rs/.\"] mod x;",
        "#[path = \"x.rs/..\"] mod x;",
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
        "mod r#\u{3b1}; fn broken( {",
        // The tokenizer stops in the macro.
        "m!(0\"a\"); mod x; fn broken( {",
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
        // Also in a file with a syntax error elsewhere.
        "macro_rules! m { () => { mod x; } }\nfn broken( {",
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

/// Renames `from` to `to` in `root` before the folder `at` is opened for the `nth` time, for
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
    // Each look reads `src/a` with A, then `src/a/x` with B.
    for moves in [
        // At B while A is read, at A while B is read.
        vec![("src/a/x", 1, B, A)],
        vec![
            ("src/a/x", 1, B, A),
            ("src/a", 2, A, B),
            ("src/a/x", 2, B, A),
        ],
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
            modules.settle(dir.path(), &cancel).unwrap();
        });
        assert_eq!(modules.unclear("src/a.rs").unwrap(), Some(0), "{moves:?}");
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
    modules.settle(dir.path(), &CancelFlag::default()).unwrap();
    assert_eq!(modules.unclear("src/a.rs").unwrap(), None);

    // Changes that go on past the last look aren't settled.
    let modules = ModuleFiles::default();
    let root = dir.path().to_owned();
    let mut count = 0;
    with_look_hook(
        move |path| {
            if path == "src" {
                count += 1;
                std::fs::write(root.join(format!("src/new{count}")), "").unwrap();
            }
        },
        || {
            modules
                .look(dir.path(), &sources, &CancelFlag::default())
                .unwrap();
            modules.settle(dir.path(), &CancelFlag::default()).unwrap();
        },
    );
    assert_eq!(modules.unclear("src/a.rs").unwrap(), Some(0));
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

/// Two looks open each folder twice, however many modules there are, and no folder that no
/// candidate leads through.
#[test]
fn a_look_opens_each_folder_once() {
    let names: Vec<_> = (0..500).map(|n| format!("m{n}")).collect();
    let text: String = names.iter().map(|name| format!("mod {name};\n")).collect();
    let paths: Vec<_> = names.iter().map(|name| format!("src/{name}.rs")).collect();
    let mut files = vec![("src/lib.rs", text.as_str()), ("other/note", "")];
    files.extend(paths.iter().map(|path| (path.as_str(), X)));
    let mut indexed = vec!["src/lib.rs"];
    indexed.extend(paths.iter().map(String::as_str));
    let (dir, sources) = checkout(&files, &indexed);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let modules = ModuleFiles::default();
    let cancel = CancelFlag::default();
    with_look_hook(
        {
            let opened = opened.clone();
            move |path| opened.borrow_mut().push(path.to_owned())
        },
        || {
            modules.look(dir.path(), &sources, &cancel).unwrap();
            modules.settle(dir.path(), &cancel).unwrap();
        },
    );
    assert_eq!(modules.unclear("src/lib.rs").unwrap(), None);
    assert_eq!(*opened.borrow(), ["", "src", "", "src"]);
}

/// A look that reaches a limit leaves the modules it didn't come to unclear; a path that
/// leads too deep is unclear, and as deep as allowed is not.
#[test]
fn a_limit_of_a_look_leaves_a_module_unclear() {
    let files = [("src/a.rs", "mod x;"), ("src/x.rs", X)];
    let (dir, sources) = checkout(&files, &["src/a.rs", "src/x.rs"]);
    // Two folders, with one name and two. The paths of the four candidates have twelve names.
    for (places, folders, names, expected) in [
        (12, 2, 3, None),
        (12, 1, 3, Some(0)),
        (12, 2, 2, Some(0)),
        (11, 2, 3, Some(0)),
    ] {
        let modules = ModuleFiles::default();
        let cancel = CancelFlag::default();
        let limits = Limits {
            places,
            folders,
            names,
        };
        modules
            .look_within(dir.path(), &sources, limits, &cancel)
            .unwrap();
        modules.settle(dir.path(), &cancel).unwrap();
        let found = modules.unclear("src/a.rs").unwrap();
        assert_eq!(found, expected, "{places} {folders} {names}");
    }
    // A path past a limit, or that leaves the checkout, adds nothing.
    let mut places = Places::new(10);
    let indexed = BTreeSet::new();
    for path in [
        "a/../".repeat(6) + "x.rs",
        "a/../../x.rs".into(),
        "a/".repeat(DEPTH + 1) + "x",
    ] {
        assert!(places.ways(&["a/x.rs".into(), path], &indexed).is_none());
        assert_eq!((places.all.len(), places.left), (1, 10));
    }
    assert!(places.ways(&["a/../x.rs".into()], &indexed).is_some());
    assert_eq!((places.all.len(), places.left), (3, 7));
    // Siblings are read in the order of their names, whatever the order of the modules.
    let text =
        "#[path = \"c/x.rs\"] mod c; #[path = \"a/x.rs\"] mod a; #[path = \"b/x.rs\"] mod b;";
    let files = [("m.rs", text), ("a/x.rs", X), ("b/x.rs", X), ("c/x.rs", X)];
    let (dir, sources) = checkout(&files, &files.map(|(path, _)| path));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let record = opened.clone();
    with_look_hook(
        move |path| record.borrow_mut().push(path.to_owned()),
        || {
            let cancel = CancelFlag::default();
            ModuleFiles::default()
                .look(dir.path(), &sources, &cancel)
                .unwrap();
        },
    );
    assert_eq!(*opened.borrow(), ["", "a", "b", "c"]);
    for (depth, expected) in [(DEPTH, 0), (DEPTH + 1, 1)] {
        let folder = vec!["d"; depth].join("/");
        let text = format!("#[path = \"{folder}/x.rs\"] mod x;");
        let file = format!("{folder}/x.rs");
        let files = [("a.rs", text.as_str()), (&file, X)];
        assert_eq!(unclear(&files, &["a.rs", &file]).len(), expected, "{depth}");
    }
}

/// A file or a folder on the way that isn't listed, but that the system finds, isn't absent.
#[test]
fn a_name_that_only_the_system_finds_is_unclear() {
    let files = [("src/a.rs", "mod x;"), ("src/x.rs", X), ("src/a/x.rs", X)];
    // How many of the files there are, and the folder and the name in it that the look misses.
    for (count, folder, missed, expected) in [
        (2, "src/a", "x.rs", None),
        (3, "src/a", "x.rs", Some(0)),
        (2, "src", "a", None),
        (3, "src", "a", Some(0)),
    ] {
        let (dir, sources) = checkout(&files[..count], &["src/a.rs", "src/x.rs"]);
        std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        let reading = Rc::new(RefCell::new(String::new()));
        let now = reading.clone();
        let modules = ModuleFiles::default();
        let cancel = CancelFlag::default();
        with_look_hook(
            move |path| *now.borrow_mut() = path.to_owned(),
            || {
                with_list_hook(
                    move |name| *reading.borrow() == folder && name == missed,
                    || {
                        modules.look(dir.path(), &sources, &cancel).unwrap();
                        modules.settle(dir.path(), &cancel).unwrap();
                    },
                )
            },
        );
        let found = modules.unclear("src/a.rs").unwrap();
        assert_eq!(found, expected, "{folder}/{missed} {count}");
    }
}

/// Many spellings of one name are one group, in which each is found by its exact name. So neither
/// planning nor a listed name goes through the whole group.
#[test]
fn many_spellings_of_a_name_are_one_group() {
    let spelling = |n: u32| -> String {
        let letters = (0..12).map(|bit| ['\u{df}', '\u{1e9e}'][(n >> bit & 1) as usize]);
        letters.chain(".rs".chars()).collect()
    };
    let text: String = (0..4096)
        .map(|n| format!("#[path = \"{}\"] mod m{n};\n", spelling(n)))
        .collect();
    let file = spelling(0);
    let files = [("a.rs", text.as_str()), (&file, X)];
    let (dir, sources) = checkout(&files, &["a.rs", &file]);
    let modules = ModuleFiles::default();
    let cancel = CancelFlag::default();
    modules.look(dir.path(), &sources, &cancel).unwrap();
    {
        let state = modules.state();
        let places = &state.as_ref().unwrap().places;
        let groups = &places.all[0].inside;
        assert_eq!((places.all.len(), groups.len()), (4097, 1));
        assert!(groups.values().all(|group| group.len() == 4096));
    }
    modules.settle(dir.path(), &cancel).unwrap();
    // The first has its exact file, and the system may take it for the second.
    let second = text.find("mod m1;").unwrap();
    assert_eq!(modules.unclear("a.rs").unwrap(), Some(second));
}

/// A look that is cancelled while it reads the names in a folder reads no more of them.
#[test]
fn a_look_stops_within_a_folder() {
    let files = [("a.rs", "mod x;"), ("x.rs", X), ("y.rs", X), ("z.rs", X)];
    let (dir, sources) = checkout(&files, &["a.rs", "x.rs"]);
    for settling in [false, true] {
        let modules = ModuleFiles::default();
        let cancel = CancelFlag::default();
        if settling {
            modules.look(dir.path(), &sources, &cancel).unwrap();
        }
        let flag = cancel.clone();
        let names = Rc::new(RefCell::new(0));
        let count = names.clone();
        let result = with_list_hook(
            move |_| {
                *count.borrow_mut() += 1;
                flag.store(true, Ordering::Release);
                false
            },
            || {
                if settling {
                    modules.settle(dir.path(), &cancel)
                } else {
                    modules.look(dir.path(), &sources, &cancel)
                }
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "indexing cancelled");
        assert_eq!(*names.borrow(), 1);
        assert!(modules.unclear("a.rs").is_err());
    }
}
