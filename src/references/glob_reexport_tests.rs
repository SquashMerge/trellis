//! #1717: a Rust module's `pub` and `pub(crate)` glob re-exports are recorded as their
//! source modules only, never the names a glob passes on; a lookup reads those on demand.
use super::*;
use parallel_tests::snapshot_of;

fn base(files: &[(&str, &str)]) -> ReferenceBase {
    let snapshot = snapshot_of(files);
    let mut check = || Ok(());
    let request = parallel_check::RequestCheck::new(&mut check);
    request
        .result(resolve(
            &snapshot,
            Sources::all(),
            MAX_SAMPLE_LIMIT,
            1,
            &request,
        ))
        .unwrap()
}

fn globs(base: &ReferenceBase, path: &str) -> BTreeMap<String, ModuleGlobs> {
    base.identities
        .iter()
        .zip(&base.sources)
        .find(|(identity, _)| identity.path == path)
        .and_then(|(_, source)| source.as_ref())
        .map(|source| source.globs.clone())
        .unwrap_or_default()
}

fn sources(globs: &BTreeMap<String, ModuleGlobs>) -> BTreeMap<&str, Vec<(String, String)>> {
    globs
        .iter()
        .map(|(suffix, module)| {
            let sources = module
                .sources
                .iter()
                .map(|source| match source {
                    GlobSource::Module(document, below) => (document.path.clone(), below.clone()),
                    GlobSource::Bounded => ("bounded".into(), String::new()),
                })
                .collect();
            (suffix.as_str(), sources)
        })
        .collect()
}

/// Each module's globs are its source modules (one per `cfg` variant) and the names it
/// binds by named imports; a private glob, a glob of another crate and a named `pub use`
/// record none, and however many items a source defines, none is recorded.
#[test]
fn glob_records_hold_source_modules_not_export_sets() {
    let many: String = (0..50).map(|i| format!("pub struct Item{i};\n")).collect();
    let base = base(&[
        (
            "Cargo.toml",
            "[package]\nname = \"globs\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod prelude;\npub mod items;\npub mod sys;\npub mod deps;\n",
        ),
        (
            "src/prelude.rs",
            "pub use crate::items::*;\npub use std::collections::*;\nuse crate::items::Item0;\n\
             pub use crate::items::Item1;\nmod quiet {\n    #[allow(unused_imports)]\n    \
             use crate::items::*;\n}\npub fn first(_: Item0) {}\n",
        ),
        ("src/items.rs", many.as_str()),
        (
            "src/sys.rs",
            "#[cfg(unix)]\nmod unix;\n#[cfg(windows)]\nmod windows;\n\
             #[cfg(unix)]\npub use self::unix::*;\n#[cfg(windows)]\npub use self::windows::*;\n",
        ),
        ("src/sys/unix.rs", "pub struct Handle;\n"),
        ("src/sys/windows.rs", "pub struct Handle;\n"),
        (
            "src/deps.rs",
            "pub(crate) use staged::*;\nmod staged {\n    pub(crate) struct Staged;\n}\n",
        ),
    ]);
    let prelude = globs(&base, "src/prelude.rs");
    assert_eq!(
        sources(&prelude),
        BTreeMap::from([("", vec![("src/items.rs".into(), String::new())])])
    );
    assert_eq!(
        prelude[""].named,
        BTreeSet::from(["Item0".to_owned(), "Item1".to_owned()])
    );
    assert_eq!(
        sources(&globs(&base, "src/sys.rs")),
        BTreeMap::from([(
            "",
            vec![
                ("src/sys/unix.rs".into(), String::new()),
                ("src/sys/windows.rs".into(), String::new())
            ]
        )])
    );
    assert_eq!(
        sources(&globs(&base, "src/deps.rs")),
        BTreeMap::from([("", vec![("src/deps.rs".into(), "staged".into())])])
    );
    for path in ["src/lib.rs", "src/items.rs", "src/sys/unix.rs"] {
        assert!(globs(&base, path).is_empty(), "{path}");
    }
    // A lookup hop spells one key per source module for the name asked, nothing else.
    let step = base
        .rust_glob_step(
            &BTreeMap::from([(
                "src/prelude.rs".to_owned(),
                BTreeSet::from([
                    "src/prelude.rs::Item7".to_owned(),
                    "src/prelude.rs::Item0".to_owned(),
                    "src/prelude.rs::quiet::Item8".to_owned(),
                ]),
            )]),
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(
        step.keys,
        BTreeMap::from([(
            "src/items.rs".to_owned(),
            BTreeSet::from(["src/items.rs::Item7".to_owned()])
        )])
    );
    assert!(!step.bounded);
}

/// #1720: a `cfg` glob does not reach a `mod` whose file a `#[cfg_attr(.., path = ..)]` may
/// choose, and a module a macro call leaves open records none of its globs, even one past
/// the chain bound, while the same glob in a transparent module records the bound.
#[test]
fn glob_records_skip_cfg_attr_modules_and_open_modules() {
    let base = base(&[
        (
            "Cargo.toml",
            "[package]\nname = \"holds\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod sys;\npub mod pathcut;\npub mod opaque;\n",
        ),
        (
            "src/sys.rs",
            "#[cfg_attr(unix, path = \"sys/real.rs\")]\nmod imp;\n\
             #[cfg(unix)]\npub use self::imp::*;\n",
        ),
        ("src/sys/real.rs", "pub struct Real;\n"),
        ("src/sys/imp.rs", "pub struct Fake;\n"),
        (
            "src/pathcut.rs",
            "pub mod m {\n    pub mod Export {\n        pub struct Deep;\n    }\n}\n\
             pub mod s5 {\n    pub use super::m::Export;\n}\n\
             pub mod s4 {\n    pub use super::s5::Export;\n}\n\
             pub mod s3 {\n    pub use super::s4::Export;\n}\n\
             pub mod s2 {\n    pub use super::s3::Export;\n}\n\
             pub mod s1 {\n    pub use super::s2::Export;\n}\n\
             pub mod s0 {\n    pub use super::s1::Export;\n}\n\
             pub use crate::pathcut::s0::Export::*;\n",
        ),
        (
            "src/opaque.rs",
            "macro_rules! make {\n    () => {\n        pub struct Made;\n    };\n}\nmake!();\n\
             pub use crate::pathcut::s0::Export::*;\n",
        ),
    ]);
    assert!(globs(&base, "src/sys.rs").is_empty());
    assert_eq!(
        sources(&globs(&base, "src/pathcut.rs")),
        BTreeMap::from([("", vec![("bounded".into(), String::new())])])
    );
    assert!(globs(&base, "src/opaque.rs").is_empty());
}
