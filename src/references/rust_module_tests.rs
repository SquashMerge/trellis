//! Imports of a module declared as `mod name;` lead to the module's own file (#1959).
use super::*;
use incremental_tests::{full, replay};
use parallel_tests::snapshot_of;

const USER: &str = "src/user.rs";
const DECLARING: &str = "src/a/mod.rs";
const MODULE: &str = "src/a/b.rs";
const ROOT: &str = "src/lib.rs";
/// `a` with a file module `b`, and with a function `b` beside it.
const ONE: &str = "pub mod b;\n";
const BOTH: &str = "pub mod b;\npub fn b() {}\n";

/// A crate whose `a` is `declaring` and whose `user` holds `statement`, with `extra` files.
/// A file of `extra` replaces the crate's own of that path.
fn fixture(declaring: &str, statement: &str, extra: &[(&str, &str)]) -> Snapshot {
    let mut files = BTreeMap::from([
        (ROOT, "pub mod a;\nmod user;\n"),
        (DECLARING, declaring),
        (MODULE, "pub fn f() {}\n"),
        (USER, statement),
    ]);
    files.extend(extra.iter().copied());
    let files: Vec<_> = files.into_iter().collect();
    snapshot_of(&files)
}

/// The target files of the user's sites, their unproved reasons and its semantic sites.
fn answer(base: &ReferenceBase) -> (Vec<String>, Vec<String>, u64) {
    let sources = BTreeSet::from([USER.to_owned()]);
    let data = base
        .select_files(&sources, &[], 20, SiteRules::default(), &mut || Ok(()))
        .unwrap()
        .data;
    let texts = |rows: &str, pointer: &str| -> Vec<String> {
        let rows = data[rows].as_array().unwrap().iter();
        let mut texts: Vec<_> = rows
            .map(|row| row.pointer(pointer).unwrap().as_str().unwrap().to_owned())
            .collect();
        texts.sort();
        texts
    };
    (
        texts("production", "/target/path"),
        texts("unresolved", "/reason"),
        data["counts"]["semanticSites"].as_u64().unwrap(),
    )
}

#[track_caller]
fn expect(snapshot: &Snapshot, targets: &[&str], unproved: &[&str]) {
    let (found, reasons, _) = answer(&full(snapshot, 1));
    let user = snapshot.documents.iter().find(|doc| doc.key.path == USER);
    let text = &user.unwrap().file.text;
    assert_eq!(
        (found, reasons),
        (strings(targets), strings(unproved)),
        "{text}"
    );
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn every_form_of_a_module_import_leads_to_its_file() {
    for statement in [
        "use crate::a::b;",
        "use crate::a::b as m;",
        "pub(crate) use crate::a::b;",
        "use crate::{a::{b}};",
        "use super::a::b;",
        "fn g() { use crate::a::b; }",
        "use crate::a::b::{self};",
        "use crate::a::b::{self as m};",
    ] {
        expect(&fixture(ONE, statement, &[]), &[MODULE], &[]);
    }
}

#[test]
fn a_name_that_is_a_module_and_a_function_leads_to_both() {
    let both = |statement, extra: &[_]| {
        expect(&fixture(BOTH, statement, extra), &[MODULE, DECLARING], &[])
    };
    let module = |statement, extra: &[_]| expect(&fixture(BOTH, statement, extra), &[MODULE], &[]);
    both("use crate::a::b;", &[]);
    module("use crate::a::b::{self as m};", &[]);
    both(
        "use crate::c;",
        &[(ROOT, "mod a;\nmod user;\npub use a::b as c;\n")],
    );
    // The re-export itself names the module only, so an import through it does too.
    module(
        "use crate::c;",
        &[(ROOT, "mod a;\nmod user;\npub use a::b::{self as c};\n")],
    );
}

/// `{self}` binds no value, so a glob's function of the module's name stays (#1959).
#[test]
fn an_import_of_the_module_alone_hides_no_function_of_a_glob() {
    let uses = |glob: &str| {
        format!("use crate::a::b::{{self}};\nuse crate::{glob}::*;\nfn run() {{ b(); }}\n")
    };
    let expect = |glob, root, targets| {
        let other = ("src/other.rs", "pub fn b() {}\n");
        expect(&fixture(BOTH, &uses(glob), &[root, other]), targets, &[]);
    };
    let root = (ROOT, "pub mod a;\npub mod other;\nmod user;\n");
    expect("a", root, &[MODULE, DECLARING]);
    expect("other", root, &[MODULE, "src/other.rs"]);
}

#[test]
fn a_module_import_is_unproven_where_its_file_or_its_name_is() {
    let ambiguous = ["rust_name_ambiguous"];
    let import = "use crate::a::b;";
    // The macro call could define a function `b`, never the module `{self}` names.
    let generated = "pub mod b;\ngenerate!();\n";
    expect(&fixture(generated, import, &[]), &[MODULE], &ambiguous);
    expect(
        &fixture(generated, "use crate::a::b::{self};", &[]),
        &[MODULE],
        &[],
    );
    let missing = fixture("pub mod c;\n", "use crate::a::c;", &[]);
    expect(&missing, &[], &["rust_name_unproved"]);
    let two = fixture(ONE, import, &[("src/a/b/mod.rs", "")]);
    expect(&two, &[], &["rust_name_unproved"]);
    // As before: an unread condition or path, and a module inside its file.
    expect(
        &fixture("#[cfg(unix)]\npub mod b;\n", import, &[]),
        &[],
        &ambiguous,
    );
    expect(
        &fixture("#[path = \"b.rs\"]\npub mod b;\n", import, &[]),
        &[],
        &ambiguous,
    );
    expect(&fixture("pub mod b {}\n", import, &[]), &[DECLARING], &[]);
}

/// Macro names aren't followed, so a macro that can have the module's name leaves the import
/// unproven, beside the targets that are proved.
#[test]
fn a_macro_that_can_have_the_modules_name_leaves_its_import_unproven() {
    const MACRO: &str = "#[macro_export]\nmacro_rules! b { () => {} }\n";
    const OTHER: &str = "#[macro_export]\nmacro_rules! implementation { () => {} }\n";
    const CRATE: &str = "mod macros;\nmod a;\nmod user;\npub fn implementation() {}\n";
    const ALIAS: &str = "pub mod b;\npub use crate::implementation as b;\n";
    let ambiguous = ["rust_name_ambiguous"];
    let import = "use crate::a::b;";
    let file = ("src/macros.rs", MACRO);
    expect(&fixture(ONE, import, &[file]), &[MODULE], &ambiguous);
    expect(
        &fixture(ONE, "use crate::a::b::{self};", &[file]),
        &[MODULE],
        &[],
    );
    // A mention in a long comment doesn't hide the definition below it.
    let documented = "//! Helpers defined with macro_rules!\n\
        //! These macros are exported at the crate root and used across modules\n\
        //! to keep boilerplate small in callers throughout the workspace.\n\
        #[macro_export]\nmacro_rules! b { () => {} }\n";
    let file = ("src/macros.rs", documented);
    expect(&fixture(ONE, import, &[file]), &[MODULE], &ambiguous);
    // Under another name, in one step and in two.
    let two = "mod macros;\nmod a;\nmod user;\npub fn implementation() {}\npub use crate::implementation as step;\n";
    let step = "pub mod b;\npub use crate::step as b;\n";
    for (root, declaring) in [(CRATE, ALIAS), (two, step)] {
        for (text, unproved) in [(OTHER, &ambiguous[..]), ("", &[])] {
            let extra = [(ROOT, root), ("src/macros.rs", text)];
            expect(
                &fixture(declaring, import, &extra),
                &[MODULE, ROOT],
                unproved,
            );
        }
    }
}

/// Puts one binding on the last name of the user's import, in place of any other.
fn bind(snapshot: &mut Snapshot, outcome: SemanticOutcome, freshness: &str) {
    let user = document(snapshot, USER);
    let user = &mut snapshot.documents[user];
    let end = user.file.text.find(';').unwrap();
    let semantic = &mut user.semantic;
    semantic.producer_id = Some("rust-analyzer".into());
    semantic.complete = true;
    semantic.anchors = vec![SemanticAnchor {
        range: crate::native_evidence::Range {
            start: end - 1,
            end,
        },
        call_id: None,
        type_role: false,
        direct: false,
        constructor: false,
        outcome,
        basis_site: false,
        provenance_id: "proof".into(),
        proof: crate::semantic_records::ProofIdentity::Literal("proof".into()),
        metadata: BTreeMap::from([("freshness".into(), json!(freshness))]).into(),
    }];
}

fn document(snapshot: &Snapshot, path: &str) -> usize {
    let mut documents = snapshot.documents.iter();
    documents.position(|doc| doc.key.path == path).unwrap()
}

/// The first declaration of `kind` in the file at `path`.
fn declared(snapshot: &Snapshot, path: &str, kind: &str) -> SemanticOutcome {
    let document = document(snapshot, path);
    let mut declarations = snapshot.documents[document].declarations.iter();
    let found = declarations.find(|found| found.kind == kind).unwrap();
    SemanticOutcome::Internal(document, found.syntax_id.clone())
}

/// A binding for one meaning of the name says nothing about the other: it neither replaces a
/// target nor clears what is unproven.
#[test]
fn evidence_never_replaces_a_module_import() {
    let import = "use crate::a::b;";
    let macros = [("src/macros.rs", "macro_rules! b { () => {} }\n")];
    let conditional = "#[cfg(unix)]\npub mod b;\npub fn b() {}\n";
    for mut snapshot in [
        fixture(BOTH, import, &[]),
        fixture("pub mod b;\npub fn b() {}\ngenerate!();\n", import, &[]),
        fixture(ONE, import, &macros),
        fixture(conditional, import, &[]),
    ] {
        let plain = answer(&full(&snapshot, 1));
        for outcome in [
            declared(&snapshot, MODULE, "module"),
            declared(&snapshot, DECLARING, "module"),
            SemanticOutcome::External(None),
            SemanticOutcome::Ambiguous,
            SemanticOutcome::Unresolved,
        ] {
            for freshness in ["fresh", "possiblyStale"] {
                bind(&mut snapshot, outcome.clone(), freshness);
                let base = full(&snapshot, 1);
                assert_eq!(answer(&base), plain, "{freshness}");
                let replayed = replay(&snapshot, &base, BTreeSet::new(), BTreeSet::new(), 1);
                assert_eq!(
                    replayed.references.canonical().unwrap(),
                    base.canonical().unwrap()
                );
            }
        }
    }
}

/// Where only the module can have the name and nothing proves its file, a binding counts as
/// it does for any other import.
#[test]
fn evidence_still_proves_a_module_nothing_else_does() {
    let declaring = "#[path = \"b.rs\"]\npub mod b;\n";
    let mut snapshot = fixture(declaring, "use crate::a::b;", &[]);
    let module = declared(&snapshot, MODULE, "module");
    bind(&mut snapshot, module, "fresh");
    let found = answer(&full(&snapshot, 1));
    assert_eq!(found, (strings(&[MODULE]), vec![], 1));
}
