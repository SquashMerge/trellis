//! Names of scip-typescript that the kept evidence can't prove (#1995): the import dropped a
//! definition of the name, or several files define it and only some have a measured declaration
//! that fits. Each case runs the ordinary import, the continued one and the in-memory join.
#![cfg(feature = "test-support")]
use std::{collections::BTreeSet, fs, sync::atomic::Ordering};
use trellis::{
    semantic_batch::{AdmittedBatch, BatchCounters, BatchLimits, LookupBudget, testing},
    semantic_evidence::{CoverageState, Resolution, SemanticPublication, Target},
    semantic_import::{DestinationMutations, join_staged},
};

use crate::{
    semantic_batch_store::{World, assert_same_publication, report_tallies, world},
    semantic_batch_support::DocSpec,
};

const RUN: &str = "scip-typescript npm p 1.0.0 src/`index.js`/run().";
const PACKAGE: &str = r#"{"name": "p", "version": "1.0.0"}"#;
const FUNCTION: i32 = 17;
const CLASS: i32 = 7;
/// A range that ends before it starts, which leaves its whole document out.
const REVERSED: [i32; 4] = [0, 10, 0, 9];

/// A checkout of `files` and the run over it.
struct Case {
    files: Vec<(&'static str, Vec<u8>)>,
    docs: Vec<DocSpec>,
    limits: BatchLimits,
}

/// The evidence of a case, which all joins agree on.
struct Joined {
    publication: SemanticPublication,
    lost: BTreeSet<String>,
    split: BTreeSet<String>,
    /// `uncertainUses` of JavaScript and TypeScript together.
    uncertain: u64,
}

/// The range of the `nth` `needle` of `text`, in a line without other characters than ASCII
/// before it.
fn at(text: &str, needle: &str, nth: usize) -> [i32; 3] {
    let start = text.match_indices(needle).nth(nth).unwrap().0;
    let line = text[..start].matches('\n').count() as i32;
    let column = (start - text[..start].rfind('\n').map_or(0, |end| end + 1)) as i32;
    [line, column, column + needle.len() as i32]
}

fn names(admitted: &mut AdmittedBatch, table: &str) -> BTreeSet<String> {
    let conn = admitted.stage_mut().conn().unwrap();
    conn.prepare(&format!("SELECT symbol FROM {table}"))
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

impl Case {
    fn new(files: &[(&'static str, &str)], docs: Vec<DocSpec>) -> Self {
        Self {
            files: files
                .iter()
                .map(|(path, text)| (*path, text.as_bytes().to_vec()))
                .collect(),
            docs,
            limits: BatchLimits::PRODUCTION,
        }
    }

    fn world(&self) -> World {
        world(|root| {
            for (path, bytes) in &self.files {
                let path = root.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
        })
    }

    fn descriptor(&self, world: &World) -> (std::path::PathBuf, String) {
        let mut fixture = world.fixture();
        if self.files.iter().any(|(path, _)| path.ends_with(".ts")) {
            fixture = fixture.reference("scip-typescript");
        }
        let mut languages = Vec::new();
        for (language, extension) in [("javascript", ".js"), ("typescript", ".ts")] {
            if self.files.iter().any(|(path, _)| path.ends_with(extension)) {
                languages.push(language);
            }
        }
        fixture.artifact_languages(&languages, self.docs.clone());
        world.write(&fixture)
    }

    fn join(&self) -> Joined {
        let world = self.world();
        let descriptor = self.descriptor(&world);
        let memory = world
            .memory_rejoin_with(&descriptor, DestinationMutations::default(), &self.limits)
            .unwrap();
        let join = |admitted: &mut AdmittedBatch| {
            join_staged(
                admitted,
                &world.store,
                world.store.index_baseline().unwrap(),
                &self.limits,
                &mut LookupBudget::new(&self.limits),
                &mut BatchCounters::default(),
                DestinationMutations::default(),
                &world.cancel,
            )
            .unwrap()
        };
        let mut found: Option<(BTreeSet<String>, BTreeSet<String>)> = None;
        for mode in ["ordinary", "units of one row", "again", "continued"] {
            let mut admitted = world
                .stage(&descriptor, &self.limits, &mut BatchCounters::default())
                .unwrap();
            if mode == "units of one row" {
                testing::set_split_unit(Some((1, Box::new(|| {}))));
            }
            let joined = if mode == "continued" {
                testing::continue_staged_join(
                    &mut admitted,
                    &world.store,
                    &self.limits,
                    &world.cancel,
                )
                .unwrap()
            } else {
                join(&mut admitted)
            };
            // Joins the same stage once more, with nothing of the first join left.
            let joined = if mode == "again" {
                admitted
                    .stage_mut()
                    .conn()
                    .unwrap()
                    .execute(
                        "INSERT INTO split_names VALUES('scip-typescript left over')",
                        [],
                    )
                    .unwrap();
                join(&mut admitted)
            } else {
                joined
            };
            testing::set_split_unit(None);
            let staged = testing::staged_publication(&mut admitted).unwrap();
            assert_same_publication(&staged, &memory.publication, mode);
            assert_eq!(
                report_tallies(joined.report()),
                report_tallies(&memory.report),
                "{mode}"
            );
            let tables = (
                names(&mut admitted, "lost_definitions"),
                names(&mut admitted, "split_names"),
            );
            assert_eq!(
                *found.get_or_insert_with(|| tables.clone()),
                tables,
                "{mode}"
            );
        }
        let (lost, split) = found.unwrap();
        Joined {
            uncertain: report_tallies(&memory.report)
                .values()
                .map(|tally| tally[5])
                .sum(),
            publication: memory.publication,
            lost,
            split,
        }
    }

    fn text(&self, path: &str) -> String {
        let (_, bytes) = self.files.iter().find(|(file, _)| *file == path).unwrap();
        String::from_utf8(bytes.clone()).unwrap()
    }

    /// The resolution and the files of the targets of the last `name` in `path`: of the
    /// reference there, and of the call if there is one, which agrees.
    fn target(&self, joined: &Joined, path: &str, name: &str) -> (Resolution, Vec<String>) {
        let start = self.text(path).rfind(name).unwrap();
        let files = |target: &Option<Target>, candidates: &[Target]| {
            let mut files: Vec<_> = target
                .iter()
                .chain(candidates)
                .filter_map(|target| match target {
                    Target::Internal { document, .. } => Some(document.path.clone()),
                    _ => None,
                })
                .collect();
            files.sort();
            files.dedup();
            files
        };
        let references: Vec<_> = joined
            .publication
            .references
            .iter()
            .filter(|row| row.document.path == path && row.range.start == start)
            .collect();
        assert_eq!(references.len(), 1, "{path}: {name}: {references:?}");
        let found = (
            references[0].resolution,
            files(&references[0].declared_target, &references[0].candidates),
        );
        for call in &joined.publication.call_bindings {
            if call.join.anchor.document.path == path && call.join.anchor.range.start == start {
                assert_eq!(
                    (
                        call.resolution,
                        files(&call.declared_target, &call.candidates)
                    ),
                    found,
                    "{call:?}"
                );
            }
        }
        found
    }
}

const NONE: (Resolution, Vec<String>) = (Resolution::Unresolved, vec![]);

fn resolved(path: &str) -> (Resolution, Vec<String>) {
    (Resolution::Resolved, vec![path.to_owned()])
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn limits(edit: impl FnOnce(&mut BatchLimits)) -> BatchLimits {
    let mut limits = BatchLimits::PRODUCTION;
    edit(&mut limits);
    limits
}

const RUN_FILE: &str = "function run(){ }\n";

/// `path`, which defines [`RUN`] at its first `run`.
fn defines_run(path: &str) -> DocSpec {
    DocSpec::new(path)
        .occurrence(&[0, 9, 12], &[], RUN, 1)
        .symbol(RUN, FUNCTION, &[])
}

/// Two packages with a file of the same name, and a use of their `run`.
fn two_packages(b: &str, second: DocSpec) -> Case {
    Case::new(
        &[
            ("a/index.js", RUN_FILE),
            ("b/index.js", b),
            ("u.js", "run();\n"),
        ],
        vec![
            defines_run("a/index.js"),
            second,
            DocSpec::new("u.js").occurrence(&[0, 0, 3], &[], RUN, 0),
        ],
    )
}

/// While every file that defines the name has a declaration that fits, a use keeps them all as
/// candidates. A name of one file, or of another package, keeps its target.
#[test]
fn names_whose_files_all_supply_a_target_are_unchanged() {
    let case = two_packages(RUN_FILE, defines_run("b/index.js"));
    let joined = case.join();
    let both = vec!["a/index.js".to_owned(), "b/index.js".to_owned()];
    assert_eq!(
        case.target(&joined, "u.js", "run"),
        (Resolution::Ambiguous, both)
    );
    assert_eq!((joined.lost, joined.split), (set(&[]), set(&[])));
    assert_eq!(joined.uncertain, 0);

    let other = "scip-typescript npm q 1.0.0 src/`index.js`/run().";
    let mut second = DocSpec::new("b/index.js").occurrence(&[0, 9, 12], &[], other, 1);
    second = second.symbol(other, CLASS, &[]);
    let case = two_packages(RUN_FILE, second);
    let joined = case.join();
    assert_eq!(case.target(&joined, "u.js", "run"), resolved("a/index.js"));
    assert_eq!(joined.split, set(&[]));
}

/// One of two files defines the name where Trellis measures no declaration, or one of another
/// kind. The use has no target, although the other file's declaration fits. The unmeasured file
/// may be the user's own.
#[test]
fn a_name_that_only_one_of_its_files_supplies_has_no_target() {
    let unmeasured = "let x = run;\n";
    let cases = [
        (
            unmeasured,
            DocSpec::new("b/index.js")
                .occurrence(&[0, 8, 11], &[], RUN, 1)
                .symbol(RUN, FUNCTION, &[]),
        ),
        // No symbol record.
        (
            unmeasured,
            DocSpec::new("b/index.js").occurrence(&[0, 8, 11], &[], RUN, 1),
        ),
        // A method isn't a function.
        (
            "class B { run(){ } }\n",
            DocSpec::new("b/index.js")
                .occurrence(&[0, 10, 13], &[], RUN, 1)
                .symbol(RUN, FUNCTION, &[]),
        ),
    ];
    for (text, second) in cases {
        let case = two_packages(text, second);
        let joined = case.join();
        assert_eq!(joined.split, set(&[RUN]), "{text}");
        assert_eq!(joined.lost, set(&[]), "{text}");
        assert_eq!(case.target(&joined, "u.js", "run"), NONE, "{text}");
        assert_eq!(joined.uncertain, 1, "{text}");
    }
    let own = "let x = run;\nrun();\n";
    let second = DocSpec::new("b/index.js")
        .occurrence(&[0, 8, 11], &[], RUN, 1)
        .symbol(RUN, FUNCTION, &[])
        .occurrence(&[1, 0, 3], &[], RUN, 0);
    let case = two_packages(own, second);
    let joined = case.join();
    assert_eq!(case.target(&joined, "b/index.js", "run"), NONE);
    assert_eq!(case.target(&joined, "u.js", "run"), NONE);
    assert_eq!(joined.uncertain, 2);
}

/// The import drops the second file's definition: the file is over a limit, has an invalid range
/// or wasn't read. A file over the occurrence limit keeps its definitions, so nothing is lost.
#[test]
fn a_name_whose_definition_was_dropped_has_no_target() {
    let second = || defines_run("b/index.js");
    let many = (0..3).fold(second(), |doc, _| {
        doc.occurrence(&[0, 0, 8], &[], "local 1", 0)
    });
    let more_symbols = second().symbol("local 1", FUNCTION, &[]);
    let two_definitions = second().occurrence(&[0, 0, 8], &[], "local 1", 1);
    let symbols = limits(|limits| limits.document_symbols = 1);
    let occurrences = limits(|limits| limits.document_occurrences = 1);
    let unread = [RUN_FILE.as_bytes(), b"// caf\xe9\n"].concat();
    let read = RUN_FILE.as_bytes().to_vec();
    for (reason, bytes, doc, limits) in [
        ("symbols", &read, more_symbols.clone(), &symbols),
        ("definitions", &read, two_definitions, &occurrences),
        (
            "range",
            &read,
            second().occurrence(&REVERSED, &[], "local 1", 0),
            &BatchLimits::PRODUCTION,
        ),
        ("unread", &unread, second(), &BatchLimits::PRODUCTION),
        ("symbols, unread", &unread, more_symbols, &symbols),
        ("occurrences, unread", &unread, many.clone(), &occurrences),
    ] {
        let mut case = two_packages("", doc);
        case.files[1].1 = bytes.clone();
        case.limits = limits.clone();
        let joined = case.join();
        assert_eq!(joined.lost, set(&[RUN]), "{reason}");
        assert_eq!(joined.split, set(&[]), "{reason}");
        assert_eq!(case.target(&joined, "u.js", "run"), NONE, "{reason}");
        assert_eq!(joined.uncertain, 1, "{reason}");
    }
    let mut case = two_packages(RUN_FILE, many);
    case.limits = occurrences;
    let joined = case.join();
    assert_eq!(joined.lost, set(&[]));
    assert_eq!(case.target(&joined, "u.js", "run").0, Resolution::Ambiguous);
}

/// Every name at one place counts: a use of a union's method loses the target that one of the two
/// classes still has. That holds within a language and from JavaScript to TypeScript.
#[test]
fn a_lost_name_beside_another_at_one_place_takes_its_target() {
    let class = "class Small { run(){ } }\n";
    for (small, big) in [("small.js", "big.js"), ("small.ts", "big.ts")] {
        let name = |class: &str, file: &str| {
            format!("scip-typescript npm p 1.0.0 `{file}`/{class}#run().")
        };
        let (kept, lost) = (name("Small", small), name("Big", big));
        let case = Case::new(
            &[
                (small, class),
                (big, "class Big { run(){ } }\n"),
                ("u.js", "x.run();\ny.run();\n"),
            ],
            vec![
                DocSpec::new(small)
                    .occurrence(&at(class, "run", 0), &[], &kept, 1)
                    .symbol(&kept, 26, &[]),
                DocSpec::new(big)
                    .occurrence(&[0, 12, 15], &[], &lost, 1)
                    .occurrence(&REVERSED, &[], "local 1", 0),
                DocSpec::new("u.js")
                    .occurrence(&[0, 2, 5], &[], &kept, 0)
                    .occurrence(&[1, 2, 5], &[], &kept, 0)
                    .occurrence(&[1, 2, 5], &[], &lost, 0),
            ],
        );
        let joined = case.join();
        assert_eq!(joined.lost, set(&[&lost]));
        assert_eq!(case.target(&joined, "u.js", "run"), NONE, "{small}");
        let first = joined
            .publication
            .references
            .iter()
            .find(|row| row.document.path == "u.js" && row.range.start == 2)
            .unwrap();
        assert_ne!(first.resolution, Resolution::Unresolved, "{small}");
    }
}

/// A lost name isn't external, also across JavaScript and TypeScript and in `extends`. A library's
/// name, which no kept or dropped file defines, stays external.
#[test]
fn a_lost_name_is_never_external() {
    let library = "scip-typescript npm lib 1.0.0 `index.d.ts`/get().";
    for (own, user) in [("base.ts", "u.js"), ("base.js", "u.ts")] {
        let name = |rest: &str| format!("scip-typescript npm p 1.0.0 `{own}`/{rest}");
        let (run, base) = (name("run()."), name("Base#"));
        let sub = format!("scip-typescript npm p 1.0.0 `{user}`/Sub#");
        let text = "run();\nclass Sub extends Base { }\nget();\n";
        let case = Case::new(
            &[(own, "function run(){ }\nclass Base { }\n"), (user, text)],
            vec![
                DocSpec::new(own)
                    .occurrence(&[0, 9, 12], &[], &run, 1)
                    .occurrence(&[1, 6, 10], &[], &base, 1)
                    .occurrence(&REVERSED, &[], "local 1", 0),
                DocSpec::new(user)
                    .occurrence(&at(text, "run", 0), &[], &run, 0)
                    .occurrence(&at(text, "Sub", 0), &[], &sub, 1)
                    .occurrence(&at(text, "Base", 0), &[], &base, 0)
                    .occurrence(&at(text, "get", 0), &[], library, 0)
                    .symbol(&sub, CLASS, &[&base]),
            ],
        );
        let joined = case.join();
        assert_eq!(joined.lost, set(&[&run, &base]));
        assert_eq!(case.target(&joined, user, "run"), NONE, "{own}");
        assert_eq!(case.target(&joined, user, "Base"), NONE, "{own}");
        assert_eq!(case.target(&joined, user, "get").0, Resolution::External);
        assert_eq!(joined.publication.type_relationships, vec![], "{own}");
        assert_eq!(joined.uncertain, 2, "{own}");
    }
}

/// A namespace is code too, also when its name needs quoting in a symbol: neither `Café` nor its
/// member has a target when one of two files with the name is left out or isn't measured.
#[test]
fn a_namespace_with_a_non_ascii_name_is_covered() {
    let namespace = "scip-typescript npm p 1.0.0 `n.ts`/`Café`/";
    let run = "scip-typescript npm p 1.0.0 `n.ts`/`Café`/run().";
    let text = "namespace Café {\nexport function run(){ }\n}\n";
    let user = "Café\n.run();\n";
    for left_out in [true, false] {
        // Trellis measures nothing at these places.
        let other = "let x =\nCafé\n.run;\n";
        let mut second = DocSpec::new("b/n.ts")
            .occurrence(&[1, 0, 4], &[], namespace, 1)
            .occurrence(&[2, 1, 4], &[], run, 1);
        if left_out {
            second = second.occurrence(&[1, 3, 1, 2], &[], "local 1", 0);
        }
        let case = Case::new(
            &[("a/n.ts", text), ("b/n.ts", other), ("u.ts", user)],
            vec![
                DocSpec::new("a/n.ts")
                    .occurrence(&[0, 10, 14], &[], namespace, 1)
                    .symbol(namespace, 0, &[])
                    .occurrence(&at(text, "run", 0), &[], run, 1)
                    .symbol(run, FUNCTION, &[]),
                second,
                DocSpec::new("u.ts")
                    .occurrence(&[0, 0, 4], &[], namespace, 0)
                    .occurrence(&[1, 1, 4], &[], run, 0),
            ],
        );
        let joined = case.join();
        let found = if left_out {
            &joined.lost
        } else {
            &joined.split
        };
        assert_eq!(*found, set(&[namespace, run]), "left out: {left_out}");
        assert_eq!(case.target(&joined, "u.ts", "run"), NONE);
        assert_eq!(case.target(&joined, "u.ts", "Café"), NONE);
    }
}

/// A file's own name, a quoted module and a name with a `Meta` part are in neither table; the
/// member of a quoted module is. A file's name has an empty range, as scip-typescript writes it.
#[test]
fn files_quoted_modules_and_meta_names_are_left_out() {
    let name = |rest: &str| format!("scip-typescript npm p 1.0.0 `größe.ts`/{rest}");
    let left_out = [
        name(""),
        name("`\"é\"`/"),
        name("`'x'`/"),
        name("Props#typeLiteral0:open."),
    ];
    let member = name("`\"é\"`/click().");
    let text = "function click(){ }\nlet x = 1;\n";
    for dropped in [true, false] {
        let mut docs = Vec::new();
        for folder in ["a", "b"] {
            let mut doc = DocSpec::new(&format!("{folder}/größe.ts")).occurrence(
                &[0, 0, 0],
                &[],
                &left_out[0],
                1,
            );
            // Only `a` has a declaration there.
            let place: &[i32] = if folder == "a" {
                &[0, 9, 14]
            } else {
                &[1, 8, 9]
            };
            for symbol in left_out[1..].iter().chain([&member]) {
                doc = doc.occurrence(place, &[], symbol, 1);
                if folder == "a" {
                    doc = doc.symbol(symbol, 0, &[]);
                }
            }
            if dropped && folder == "b" {
                doc = doc.occurrence(&REVERSED, &[], "local 1", 0);
            }
            docs.push(doc);
        }
        let case = Case::new(
            &[
                ("a/package.json", PACKAGE),
                ("a/größe.ts", text),
                ("b/package.json", PACKAGE),
                ("b/größe.ts", text),
            ],
            docs,
        );
        let joined = case.join();
        let expected = set(&[&member]);
        let found = if dropped { joined.lost } else { joined.split };
        assert_eq!(found, expected, "dropped: {dropped}");
    }
}

/// `aug.ts`, which extends the module `./b`, is left out. An importer of `./b` that uses only
/// what `b.ts` defines keeps its target, and the file isn't `partial`, although the import's
/// string has the lost module's name too. A use of a lost name without a measured place is a gap.
#[test]
fn an_importer_keeps_what_the_dropped_file_does_not_define() {
    let name = |rest: &str| format!("scip-typescript npm p 1.0.0 {rest}");
    let method = name("`b.ts`/Box#a().");
    let file = name("`b.ts`/");
    let module = name("`aug.ts`/`\"./b\"`/");
    let lost = name("`aug.ts`/`\"./b\"`/Box#b().");
    let user = "import { x } from \"./b\";\nx.a();\n";
    let gap = "x[\"b\"]();\n";
    let own = "class Box { a(){ } }\n";
    let case = Case::new(
        &[
            (
                "aug.ts",
                "declare module \"./b\" {\ninterface Box { b(): void }\n}\n",
            ),
            ("package.json", PACKAGE),
            ("b.ts", own),
            ("gap.ts", gap),
            ("u.ts", user),
        ],
        vec![
            DocSpec::new("aug.ts")
                .occurrence(&[0, 15, 20], &[], &module, 1)
                .occurrence(&[1, 16, 17], &[], &lost, 1)
                .occurrence(&REVERSED, &[], "local 1", 0),
            DocSpec::new("b.ts")
                .occurrence(&[0, 0, 0], &[], &file, 1)
                .occurrence(&[0, 12, 13], &[], &method, 1)
                .symbol(&method, 26, &[]),
            DocSpec::new("gap.ts").occurrence(&[0, 2, 5], &[], &lost, 0),
            DocSpec::new("u.ts")
                .occurrence(&at(user, "\"./b\"", 0), &[], &file, 0)
                .occurrence(&at(user, "\"./b\"", 0), &[], &module, 0)
                .occurrence(&[1, 2, 3], &[], &method, 0),
        ],
    );
    let joined = case.join();
    assert_eq!(joined.lost, set(&[&lost]));
    assert_eq!(case.target(&joined, "u.ts", "a();"), resolved("b.ts"));
    for (path, state, other) in [
        ("u.ts", CoverageState::Complete, 0),
        ("gap.ts", CoverageState::Partial, 1),
    ] {
        let row = joined
            .publication
            .coverage
            .iter()
            .find(|row| row.document_path == path)
            .unwrap();
        assert_eq!(row.state, state, "{path}");
        assert_eq!(row.reasons.as_ref().map_or(0, |r| r.other), other, "{path}");
    }
    assert_eq!(joined.uncertain, 1);
}

/// A name with more definitions than a unit reads, all in one file and none measured, splits
/// nothing and costs a step per record. Past the lookup limit the import fails typed.
#[test]
fn many_definitions_of_one_name_are_read_in_bounded_units() {
    let count = 1500;
    let text = format!("let x = run;\n{}", "run;\n".repeat(count));
    let mut doc = DocSpec::new("a.js");
    for line in 1..=count as i32 {
        doc = doc.occurrence(&[line, 0, 3], &[], RUN, 1);
    }
    let mut case = Case::new(&[("a.js", "")], vec![doc]);
    case.files[0].1 = text.into_bytes();
    let world = case.world();
    let descriptor = case.descriptor(&world);
    let units = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = units.clone();
    testing::set_split_unit(Some((1024, Box::new(move || seen.set(seen.get() + 1)))));
    let joined = world.join_with(&descriptor, &case.limits, DestinationMutations::default());
    let (mut admitted, _, _) = joined.unwrap();
    assert_eq!(units.get(), 2);
    assert_eq!(names(&mut admitted, "split_names"), set(&[]));
    drop(admitted);
    let mut stopped_between_units = false;
    for steps in (1000..).step_by(200) {
        units.set(0);
        let limits = limits(|limits| limits.lookup_steps = steps);
        let joined = world.join_with(&descriptor, &limits, DestinationMutations::default());
        let Some(error) = joined.err() else { break };
        assert!(format!("{error:?}").contains("lookup steps"), "{error:?}");
        stopped_between_units |= units.get() == 1;
    }
    testing::set_split_unit(None);
    assert!(stopped_between_units);
}

/// The pass notices a cancelled import between two units, also when no name splits. The same
/// evidence imports afterwards.
#[test]
fn a_cancelled_split_pass_leaves_the_evidence_usable() {
    let case = two_packages(RUN_FILE, defines_run("b/index.js"));
    let world = case.world();
    let descriptor = case.descriptor(&world);
    for continued in [false, true] {
        let mut admitted = world.admit(&descriptor).unwrap();
        let join = |admitted: &mut AdmittedBatch| {
            if continued {
                testing::continue_staged_join(admitted, &world.store, &case.limits, &world.cancel)
            } else {
                join_staged(
                    admitted,
                    &world.store,
                    world.store.index_baseline()?,
                    &case.limits,
                    &mut LookupBudget::new(&case.limits),
                    &mut BatchCounters::default(),
                    DestinationMutations::default(),
                    &world.cancel,
                )
            }
        };
        let head = world.store.index_baseline().unwrap();
        let (cancel, mut unit) = (world.cancel.clone(), 0);
        testing::set_split_unit(Some((
            1,
            Box::new(move || {
                unit += 1;
                cancel.store(unit == 2, Ordering::Relaxed);
            }),
        )));
        let error = join(&mut admitted).err().unwrap();
        testing::set_split_unit(None);
        assert!(
            format!("{error:?}").to_lowercase().contains("cancel"),
            "{error:?}"
        );
        assert_eq!(world.store.index_baseline().unwrap(), head);
        world.cancel.store(false, Ordering::Relaxed);
        join(&mut admitted).unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let memory = world.memory_publication(&descriptor, DestinationMutations::default());
        assert_same_publication(&staged, &memory, &format!("continued: {continued}"));
    }
}
