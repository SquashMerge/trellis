#![cfg(feature = "test-support")]
//! #2016: a plain call to a `const` that holds a function is `direct`, and no longer once the
//! `const`'s file differs from the capture. The bindings come from real scip-typescript output
//! (`tests/fixtures/callers_const`), whose workspace says for each call what is expected.
use crate::semantic_batch_store::{
    World, assert_head_matches_full, copied, copy_tree, issue_826_env, local_edit, world,
};
use protobuf::Message;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use trellis::semantic_evidence::{Dispatch, Resolution, Target};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/callers_const");
const LANGUAGES: [&str; 2] = ["javascript", "typescript"];

/// A call's file and line.
type Line = (String, usize);

fn imported() -> (World, (PathBuf, String)) {
    let (world, descriptor) = prepared();
    drop(world.publish(&descriptor).unwrap());
    (world, descriptor)
}

/// The world and its evidence, not imported yet.
fn prepared() -> (World, (PathBuf, String)) {
    let world = world(|root| {
        copy_tree(&Path::new(FIXTURE).join("workspace"), root);
        let broken = root.join("app/broken.ts");
        fs::rename(broken.with_extension("ts.txt"), broken).unwrap();
    });
    let mut batch = world.fixture().reference("scip-typescript");
    let docs: Vec<_> = LANGUAGES
        .iter()
        .flat_map(|language| batch.paths(language))
        .collect();
    let bytes = batch.scip_bytes("typescript", &docs);
    let mut index = scip::types::Index::parse_from_bytes(&bytes).unwrap();
    let captured = fs::read(Path::new(FIXTURE).join("typescript.scip")).unwrap();
    index.documents = scip::types::Index::parse_from_bytes(&captured)
        .unwrap()
        .documents;
    let ordinal = batch.artifact_languages(&LANGUAGES, docs);
    batch.override_artifact_raw(ordinal, index.write_to_bytes().unwrap());
    let descriptor = world.write(&batch);
    (world, descriptor)
}

/// The lines that the workspace marks with `mark`.
fn marked(mark: &str) -> BTreeSet<Line> {
    let app = Path::new(FIXTURE).join("workspace/app");
    let mut lines = BTreeSet::new();
    for entry in fs::read_dir(app).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let path = format!("app/{}", name.trim_end_matches(".txt"));
        for (at, line) in fs::read_to_string(entry.path())
            .unwrap()
            .lines()
            .enumerate()
        {
            if line.ends_with(&format!("// {mark}")) {
                lines.insert((path.clone(), at + 1));
            }
        }
    }
    lines
}

/// The answers for the calls on each line at the head, whose bytes `world` has on disk.
fn calls(world: &World) -> BTreeMap<Line, Vec<(Resolution, Dispatch)>> {
    let head = world.store.index_baseline().unwrap();
    let mut calls = BTreeMap::<Line, Vec<_>>::new();
    for call in &world.store.semantic_at(head).unwrap().call_bindings {
        let anchor = &call.join.anchor;
        let source = fs::read_to_string(world.root.join(&anchor.document.path)).unwrap();
        let line = source[..anchor.range.start].matches('\n').count() + 1;
        calls
            .entry((anchor.document.path.clone(), line))
            .or_default()
            .push((call.resolution, call.dispatch));
    }
    calls
}

fn direct(calls: &BTreeMap<Line, Vec<(Resolution, Dispatch)>>) -> BTreeSet<Line> {
    calls
        .iter()
        .filter(|(_, answers)| answers.iter().any(|(_, d)| *d == Dispatch::Direct))
        .map(|(line, _)| line.clone())
        .collect()
}

fn lib(world: &World) -> String {
    fs::read_to_string(world.root.join("app/lib.ts")).unwrap()
}

/// Every form that counts and every form that doesn't, in the batch import and, equal to it, in
/// memory.
#[test]
fn only_the_named_forms_are_proved() {
    let (world, descriptor) = imported();
    assert_head_matches_full(&world, &descriptor);
    let calls = calls(&world);
    let (proved, unproven) = (marked("proved"), marked("unproven"));
    assert!(proved.len() > 25 && unproven.len() > 40);
    // `lib.ts` also calls the ordinary function of `leaf.ts`.
    let found: BTreeSet<_> = direct(&calls)
        .into_iter()
        .filter(|line| proved.contains(line) || unproven.contains(line))
        .collect();
    assert_eq!(found, proved);
    for line in proved.union(&unproven) {
        assert!(calls.contains_key(line), "{line:?}: a measured call");
    }
    for line in &proved {
        assert_eq!(calls[line], [(Resolution::Resolved, Dispatch::Direct)]);
    }
}

/// An import parses a file for its `export`s at most once, also when the checkout has changed
/// since the capture and two revisions are joined.
#[test]
fn an_import_parses_a_file_for_its_exports_once() {
    let parsed = |edit: bool| {
        let (world, descriptor) = prepared();
        if edit {
            fs::write(
                world.root.join("app/leaf.ts"),
                "export function leaf(): number { return 2; }\n",
            )
            .unwrap();
            world.republish();
        }
        trellis::semantic_import::take_export_parses_for_tests();
        let published = world.publish(&descriptor).unwrap();
        let mut parsed = trellis::semantic_import::take_export_parses_for_tests();
        drop(published);
        assert_head_matches_full(&world, &descriptor);
        assert!(!direct(&calls(&world)).is_empty());
        parsed.sort();
        parsed
    };
    let unchanged = parsed(false);
    assert!(
        unchanged.contains(&"app/lib.ts".to_owned()),
        "{unchanged:?}"
    );
    // It has no `export`.
    assert!(
        !unchanged.contains(&"app/script_two_js.js".to_owned()),
        "{unchanged:?}"
    );
    let files: BTreeSet<_> = unchanged.iter().collect();
    assert_eq!(files.len(), unchanged.len(), "{unchanged:?}");
    assert_eq!(parsed(true), unchanged);
}

/// An edit of the `const`'s file, with nothing changed in its callers, takes the proof from the
/// calls in other files: after a witnessed and a full rejoin, in memory, and while the stored
/// payloads of the callers are used again, also by a later publication. The captured text brings
/// it back. Every other answer for those callers, an ordinary call to a variable included, is
/// exactly the same throughout.
#[test]
fn an_edited_file_has_no_proved_function_constants_for_other_files() {
    let (world, descriptor) = imported();
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    let captured = lib(&world);
    let before = calls(&world);
    let callers = ["app/from_ts.ts", "app/from_js.js"];
    let in_callers = |calls: &BTreeMap<Line, Vec<(Resolution, Dispatch)>>| {
        let mut calls = calls.clone();
        calls.retain(|(path, _), _| callers.contains(&path.as_str()));
        calls
    };
    // `arrowJs` is in another file, which isn't edited.
    let into_lib: BTreeSet<_> = marked("proved")
        .into_iter()
        .filter(|(path, line)| callers.contains(&path.as_str()) && *line < 17)
        .collect();
    assert_eq!(into_lib.len(), 16);
    let mut demoted = in_callers(&before);
    for line in &into_lib {
        demoted.insert(
            line.clone(),
            vec![(Resolution::Resolved, Dispatch::Unknown)],
        );
    }
    let assert_answers = |edited: bool| {
        let expected = if edited {
            demoted.clone()
        } else {
            in_callers(&before)
        };
        assert_eq!(in_callers(&calls(&world)), expected);
        assert_head_matches_full(&world, &descriptor);
    };
    let changeable = captured
        .replace("export const arrow = ", "export let arrow = ")
        .replace("const first = ", "let first = ");
    assert_ne!(changeable, captured);
    for (text, edited) in [
        (format!("{captured}// edited\n"), true),
        (changeable.clone(), true),
        (captured.clone(), false),
        (changeable, true),
    ] {
        let work = local_edit(&world, "app/lib.ts", &text, &counts);
        for caller in callers {
            assert!(copied(&work, caller), "{caller} keeps its payload: {work}");
        }
        assert_answers(edited);
    }
    local_edit(
        &world,
        "app/leaf.ts",
        "export function leaf(): number { return 2; }\n",
        &counts,
    );
    assert_answers(true);
    world.republish_with_rejoin();
    assert_answers(true);
    fs::write(world.root.join("app/lib.ts"), &captured).unwrap();
    world.republish_with_rejoin();
    assert_answers(false);
}

/// The callers are settled again, from the witnesses of the capture, when the edit that makes
/// `arrow` a `let` also takes another function they call. The calls to `arrow` keep their target
/// and lose the proof, as in a full rejoin.
#[test]
fn a_witnessed_settlement_has_no_proof_of_a_former_constant() {
    let (world, descriptor) = imported();
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    let callers = ["app/from_ts.ts", "app/from_js.js"];
    // The callers' calls whose target is `arrow`.
    let answers = || {
        let head = world.store.index_baseline().unwrap();
        let (native, _) = world.store.retained_native_snapshot_at(head).unwrap();
        let arrow = native
            .declarations
            .iter()
            .find(|d| d.document.path == "app/lib.ts" && d.name.as_deref() == Some("arrow"))
            .unwrap();
        let semantic = world.store.semantic_at(head).unwrap();
        callers.map(|caller| {
            let into_arrow = semantic.call_bindings.iter().filter(|call| {
                call.join.anchor.document.path == caller
                    && matches!(&call.declared_target, Some(Target::Internal { syntax_id, .. })
                        if *syntax_id == arrow.syntax_id)
            });
            into_arrow
                .map(|call| (call.resolution, call.dispatch))
                .collect::<Vec<_>>()
        })
    };
    let before = answers();
    for calls in &before {
        assert!(calls.contains(&(Resolution::Resolved, Dispatch::Direct)));
    }
    let captured = lib(&world);
    let edited = captured
        .replace("export const arrow = ", "export let arrow = ")
        .replace("export var old = ", "export var older = ");
    assert_eq!(edited.len(), captured.len());
    let work = local_edit(&world, "app/lib.ts", &edited, &counts);
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
    for caller in callers {
        assert!(!copied(&work, caller), "{caller} is settled again: {work}");
    }
    let unknown = before.map(|calls| vec![(Resolution::Resolved, Dispatch::Unknown); calls.len()]);
    assert_eq!(answers(), unknown);
    assert_head_matches_full(&world, &descriptor);
}

/// Between a source update and its catch-up, no proof into the edited file is read.
#[test]
fn a_catch_up_read_has_no_proof_into_the_edited_file() {
    let (world, _) = imported();
    let edited = lib(&world).replace("export const arrow = ", "export let arrow = ");
    let followed = || {
        let graph = world.store.graph().unwrap();
        let id = |path: &str, name: &str| {
            let node = graph
                .nodes
                .iter()
                .find(|node| node.path == path && node.name == name);
            node.unwrap().id.clone()
        };
        let query = json!({"seed":id("app/from_ts.ts", "called"),"depth":1,"maxNodes":40});
        let query = serde_json::from_value(query).unwrap();
        let view = world.store.query_view(&query).unwrap().unwrap();
        ["arrow", "typed"].map(|name| {
            let target = id("app/lib.ts", name);
            view.nodes.iter().any(|node| node.id == target)
        })
    };
    assert_eq!(followed(), [true, true]);
    fs::write(world.root.join("app/lib.ts"), edited).unwrap();
    let options = trellis::indexer::IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    assert!(world.store.semantic_catch_up_pending_for_tests().unwrap());
    assert_eq!(followed(), [false, false]);
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    assert_eq!(followed(), [false, false]);
}
