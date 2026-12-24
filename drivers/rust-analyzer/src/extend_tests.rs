//! The expansion sidecar pass (#1690) on `tests/fixtures/resident-ra/expansions`: each trigger
//! kind, origin and call shape, generated members, statuses, bounds and determinism. The fixture
//! is loaded once, as the driver loads a workspace, from a private copy with its own target
//! directory.

use super::{Driver, emit, extend, extend_all};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use vfs::{AbsPathBuf, FileId};

const LIB: &str = "app/src/lib.rs";
const ERRORS: &str = "app/src/errors.rs";
const BOUNDED: &str = "app/src/bounded.rs";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            if entry.file_name() != "target" {
                copy_dir(&entry.path(), &target);
            }
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn loaded() -> MutexGuard<'static, Driver> {
    static FIXTURE: OnceLock<Mutex<Driver>> = OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let scratch: PathBuf =
                std::env::temp_dir().join(format!("trellis-ra-expansions-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&scratch);
            let root = scratch.join("worktree");
            copy_dir(&repo.join("tests/fixtures/resident-ra/expansions"), &root);
            // The fixture builds its proc macros with the pinned toolchain, whose proc-macro
            // server the driver uses.
            std::fs::copy(
                repo.join("rust-toolchain.toml"),
                root.join("rust-toolchain.toml"),
            )
            .unwrap();
            let root = AbsPathBuf::assert_utf8(std::fs::canonicalize(&root).unwrap());
            let mut env = FxHashMap::default();
            env.insert(
                "CARGO_TARGET_DIR".to_owned(),
                Some(scratch.join("target").to_string_lossy().into_owned()),
            );
            Mutex::new(Driver::load_at(root, None, &env).expect("load the fixture"))
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One emission's written documents: path -> (SCIP document, sidecar entry), in order.
fn emission(
    driver: &Driver,
    only: Option<FxHashSet<FileId>>,
    seed: Option<Arc<emit::Order>>,
) -> (Vec<(String, Value)>, emit::Emitted) {
    let job = emit::Job {
        analysis: driver.host.analysis(),
        paths: Arc::new(driver.paths()),
        workspace_root: driver.root.clone(),
        only,
        seed,
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let emitted = emit::emit(&job);
    let expansions = extend_all(&job, driver.host.raw_database(), &emitted);
    let entries = emitted
        .documents
        .iter()
        .filter_map(|(file_id, document)| {
            let document = document.as_ref()?;
            let entry = serde_json::from_str(&expansions[file_id]).unwrap();
            Some((document.relative_path.clone(), entry))
        })
        .collect();
    (entries, emitted)
}

fn entry_of<'a>(entries: &'a [(String, Value)], path: &str) -> &'a Value {
    entry(entries, path)
}

fn entry<'a>(entries: &'a [(String, Value)], path: &str) -> &'a Value {
    &entries.iter().find(|(p, _)| p == path).expect(path).1
}

fn document<'a>(emitted: &'a emit::Emitted, path: &str) -> &'a scip::types::Document {
    emitted
        .documents
        .iter()
        .filter_map(|(_, document)| document.as_ref())
        .find(|document| document.relative_path == path)
        .expect(path)
}

fn text_of(driver: &Driver, path: &str) -> String {
    std::fs::read_to_string(driver.root.join(path).as_str()).unwrap()
}

/// The byte range of a SCIP range in `text` (UTF-8 columns).
fn slice<'a>(text: &'a str, range: &Value) -> &'a str {
    let numbers: Vec<usize> = range
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap() as usize)
        .collect();
    let (start_line, start, end_line, end) = match numbers[..] {
        [line, start, end] => (line, start, line, end),
        [start_line, start, end_line, end] => (start_line, start, end_line, end),
        _ => panic!("range {range}"),
    };
    let offset = |line: usize, col: usize| {
        text.split_inclusive('\n')
            .take(line)
            .map(str::len)
            .sum::<usize>()
            + col
    };
    &text[offset(start_line, start)..offset(end_line, end)]
}

fn triggers(entry: &Value) -> &Vec<Value> {
    entry["triggers"].as_array().unwrap()
}

/// The trigger whose source text is `text`.
fn trigger<'a>(entry: &'a Value, source: &str, text: &str) -> (usize, &'a Value) {
    triggers(entry)
        .iter()
        .enumerate()
        .find(|(_, trigger)| slice(source, &trigger["range"]) == text)
        .unwrap_or_else(|| panic!("no trigger {text}: {entry:#}"))
}

/// The use annotating the occurrence at `text`, inside trigger `at`.
fn use_in<'a>(entry: &'a Value, source: &str, at: usize, text: &str) -> &'a Value {
    entry["uses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["trigger"] == at && slice(source, &row["range"]) == text)
        .unwrap_or_else(|| panic!("no use {text} in trigger {at}: {entry:#}"))
}

fn generated_of(entry: &Value, at: usize) -> Vec<&Value> {
    entry["generated"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["trigger"] == at)
        .collect()
}

fn members_of(entry: &Value, at: usize) -> Vec<&Value> {
    entry["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["trigger"] == at)
        .collect()
}

/// The symbol of the definition occurrence named `name` in `document`.
fn defined(document: &scip::types::Document, source: &str, name: &str) -> String {
    document
        .occurrences
        .iter()
        .find(|occurrence| {
            occurrence.symbol_roles & scip::types::SymbolRole::Definition as i32 != 0
                && slice(source, &serde_json::json!(occurrence.range)) == name
                && !occurrence.symbol.starts_with("local ")
        })
        .unwrap_or_else(|| panic!("no definition {name}"))
        .symbol
        .clone()
}

#[test]
fn macro_rules_arguments_are_source_uses_with_their_call_shape() {
    let driver = loaded();
    let (entries, emitted) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    assert_eq!(lib["status"], "complete");
    let cases = [
        ("call_it!(helper)", "helper", true),
        ("value_of!(helper)", "helper", false),
        // An argument used both as a value and as a call is a call.
        ("twice!(helper)", "helper", true),
        ("nested!(helper)", "helper", true),
        // A tuple-struct constructor is a call, as natively.
        ("construct!(Pair, 3)", "Pair", true),
        ("call_method!(p, get)", "get", true),
    ];
    for (invocation, token, call) in cases {
        let (at, row) = trigger(lib, &source, invocation);
        assert_eq!(row["kind"], "fnLike", "{invocation}");
        assert_eq!(row["expansion"], "complete", "{invocation}");
        assert_eq!(row["annotated"], Value::Null, "{invocation}");
        let found = use_in(lib, &source, at, token);
        assert_eq!(found["call"], call, "{invocation}");
        assert_eq!(found["origin"], "source", "{invocation}");
        let occurrence =
            &document(&emitted, LIB).occurrences[found["occurrence"].as_u64().unwrap() as usize];
        assert_eq!(serde_json::json!(occurrence.range), found["range"]);
        assert_eq!(
            occurrence.symbol_roles & 1,
            0,
            "a use is never a definition"
        );
        assert!(row["descended"].as_u64().unwrap() >= 1, "{invocation}");
    }
    // `macro_rules!` arguments project onto source: no generated records for them. `nested!`'s
    // body names `call_it!`, a reference from the definition body (a macro, never a call).
    for (invocation, _, _) in cases {
        let (at, _) = trigger(lib, &source, invocation);
        let generated = generated_of(lib, at);
        if invocation == "nested!(helper)" {
            assert_eq!(generated.len(), 1, "{lib:#}");
            assert!(
                generated[0]["symbol"]
                    .as_str()
                    .unwrap()
                    .ends_with(" call_it!")
            );
            assert_eq!(generated[0]["origin"], "definitionBody");
            assert_eq!(generated[0]["call"], false);
        } else {
            assert!(generated.is_empty(), "{invocation}: {lib:#}");
        }
    }
}

#[test]
fn definition_body_tokens_are_generated_records() {
    let driver = loaded();
    let (entries, emitted) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    let helper = defined(document(&emitted, LIB), &source, "helper");
    let (at, _) = trigger(lib, &source, "from_body!()");
    let rows = generated_of(lib, at);
    assert_eq!(rows.len(), 1, "{lib:#}");
    assert_eq!(rows[0]["symbol"], helper.as_str());
    assert_eq!(rows[0]["origin"], "definitionBody");
    assert_eq!(rows[0]["call"], true);
}

#[test]
fn generated_members_name_their_resolved_parent() {
    let driver = loaded();
    let (entries, emitted) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    let scip = document(&emitted, LIB);
    let point = defined(scip, &source, "Point");
    let shape = defined(scip, &source, "Shape");
    let helper = defined(scip, &source, "helper");
    // A module-level `make_impl!(Point)`: its member's parent is `Point`, not the module.
    let (at, row) = trigger(lib, &source, "make_impl!(Point)");
    let members = members_of(lib, at);
    assert_eq!(members.len(), 1, "{lib:#}");
    assert_eq!(members[0]["displayName"], "made");
    assert_eq!(members[0]["kind"], "StaticMethod");
    assert_eq!(members[0]["parent"], point.as_str());
    assert_eq!(row["members"], 1);
    let generated = generated_of(lib, at);
    assert!(
        generated.iter().any(|g| g["symbol"] == helper.as_str()
            && g["origin"] == "definitionBody"
            && g["call"] == true),
        "{lib:#}"
    );
    // A proc-macro derive: a sibling of the item, annotating the item's name.
    let (at, row) = trigger(lib, &source, "macros::Describe");
    assert_eq!(row["kind"], "derive");
    assert_eq!(slice(&source, &row["annotated"]), "Shape");
    assert_eq!(row["expansion"], "complete");
    let members = members_of(lib, at);
    assert_eq!(members.len(), 1, "{lib:#}");
    assert_eq!(members[0]["displayName"], "describe");
    assert_eq!(members[0]["kind"], "Method");
    assert_eq!(members[0]["parent"], shape.as_str());
    let generated = generated_of(lib, at);
    assert!(
        generated.iter().any(|g| g["symbol"] == helper.as_str()
            && g["origin"] == "generated"
            && g["call"] == true),
        "{lib:#}"
    );
    // Built-in derives have no syntax to walk; their impl's methods are the members, and with no
    // observable calls the region is `unobservable`, never complete.
    for (path, method) in [("Debug", "fmt"), ("Clone", "clone")] {
        let (at, row) = trigger(lib, &source, path);
        assert_eq!(row["kind"], "derive");
        assert_eq!(slice(&source, &row["annotated"]), "Shape");
        assert_eq!(row["expansion"], "unobservable", "{path}");
        let members = members_of(lib, at);
        assert!(
            members
                .iter()
                .any(|m| m["displayName"] == method && m["parent"] == shape.as_str()),
            "{path}: {lib:#}"
        );
    }
    // An attribute macro and a function-like proc macro add module-level members.
    let (at, row) = trigger(lib, &source, "#[macros::traced]");
    assert_eq!(row["kind"], "attr");
    assert_eq!(slice(&source, &row["annotated"]), "traced");
    let members = members_of(lib, at);
    assert_eq!(members.len(), 1, "{lib:#}");
    assert_eq!(members[0]["displayName"], "traced_marker");
    assert_eq!(members[0]["kind"], "Function");
    assert!(
        generated_of(lib, at)
            .iter()
            .any(|g| g["symbol"] == helper.as_str()
                && g["origin"] == "generated"
                && g["call"] == true),
        "{lib:#}"
    );
    let (at, _) = trigger(lib, &source, "macros::make_answer!()");
    let members = members_of(lib, at);
    assert_eq!(members.len(), 1, "{lib:#}");
    assert_eq!(members[0]["displayName"], "answer");
}

#[test]
fn a_call_inside_an_attribute_macro_item_is_its_own_trigger() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    let (at, row) = trigger(lib, &source, "call_it!(helper)");
    // The first `call_it!(helper)` in the text is the one inside `#[macros::traced]`'s item.
    assert!(source.find("call_it!(helper)") > source.find("#[macros::traced]"));
    assert_eq!(row["expansion"], "complete", "{lib:#}");
    assert_eq!(use_in(lib, &source, at, "helper")["call"], true);
    // Its records are its own: the attribute's trigger holds only what the attribute added, and
    // is complete because the call it re-emits is.
    assert_eq!(
        trigger(lib, &source, "#[macros::traced]").1["expansion"],
        "complete"
    );
    let (attr, _) = trigger(lib, &source, "#[macros::traced]");
    assert!(
        generated_of(lib, attr)
            .iter()
            .all(|g| g["origin"] == "generated")
    );
}

#[test]
fn every_trigger_is_recorded_with_counts_equal_to_its_records() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    for (path, entry) in &entries {
        let rows = triggers(entry);
        for (at, row) in rows.iter().enumerate() {
            let count = |kind: &str| {
                entry[kind]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| r["trigger"] == at)
                    .count() as u64
            };
            assert_eq!(row["uses"], count("uses"), "{path} {row}");
            assert_eq!(row["generated"], count("generated"), "{path} {row}");
            assert_eq!(row["members"], count("members"), "{path} {row}");
            assert_eq!(row["uses"], row["descended"], "{path} {row}");
        }
    }
    // The fixture's lib has every trigger of the source, including ones with nothing to report.
    let lib = entry(&entries, LIB);
    // Thirteen invocations outside the `macro_rules!` bodies, `call_it!(helper)` twice.
    let fn_like = triggers(lib)
        .iter()
        .filter(|t| t["kind"] == "fnLike")
        .count();
    assert_eq!(fn_like, 13, "{lib:#}");
    assert_eq!(
        triggers(lib)
            .iter()
            .filter(|t| t["kind"] == "derive")
            .count(),
        3
    );
    assert_eq!(
        triggers(lib).iter().filter(|t| t["kind"] == "attr").count(),
        3
    );
}

#[test]
fn stacked_attribute_macros_are_separate_triggers_with_their_own_output() {
    let driver = loaded();
    let (entries, emitted) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    let helper = defined(document(&emitted, LIB), &source, "helper");
    let (outer, row) = trigger(lib, &source, "#[macros::identity]");
    assert_eq!(row["kind"], "attr");
    assert_eq!(slice(&source, &row["annotated"]), "stacked");
    // `identity` keeps the item as it was: it generates nothing.
    assert!(generated_of(lib, outer).is_empty(), "{lib:#}");
    assert!(members_of(lib, outer).is_empty(), "{lib:#}");
    assert_eq!(row["expansion"], "complete");
    // `traced_alt` runs inside `identity`'s expansion, and owns what it adds.
    let (inner, row) = trigger(lib, &source, "#[macros::traced_alt]");
    assert_eq!(row["kind"], "attr");
    assert_eq!(slice(&source, &row["annotated"]), "stacked");
    assert_eq!(row["expansion"], "complete", "{lib:#}");
    assert!(row["macro"].as_str().unwrap().ends_with(" traced_alt:"));
    let members = members_of(lib, inner);
    assert_eq!(members.len(), 1, "{lib:#}");
    assert_eq!(members[0]["displayName"], "stacked_marker");
    assert!(
        generated_of(lib, inner)
            .iter()
            .any(|g| g["symbol"] == helper.as_str() && g["call"] == true),
        "{lib:#}"
    );
}

#[test]
fn derives_inside_cfg_attr_are_not_inventoried() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    // Active or not, a `cfg_attr` derive has no trigger in this phase (so no credit) and no
    // records: an omitted trigger is not an empty expansion.
    for attr in [
        "#[cfg_attr(all(), derive(macros::Describe))]",
        "#[cfg_attr(any(), derive(Debug))]",
    ] {
        let start = source.find(attr).unwrap();
        let end = start + attr.len();
        for row in triggers(lib) {
            let text = slice(&source, &row["range"]);
            let at = text.as_ptr() as usize - source.as_ptr() as usize;
            assert!(!(start..end).contains(&at), "{attr}: {row}");
        }
    }
    assert!(
        !lib["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["parent"]
                .as_str()
                .is_some_and(|p| p.ends_with(" Conditional#"))),
        "{lib:#}"
    );
}

#[test]
fn an_emitted_cfg_attr_derive_leaves_its_invocation_unobservable() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    // `make_conditional!()` emits `#[cfg_attr(all(), derive(macros::Describe))]`: the derive is
    // out of scope and not walked, so the invocation is not complete (SCIP still resolves
    // `MadeConditional.describe()`).
    let (at, row) = trigger(lib, &source, "make_conditional!()");
    assert_eq!(row["expansion"], "unobservable", "{lib:#}");
    // The struct the macro defines is a member; the derive's `describe` is not observed.
    let members = members_of(lib, at);
    assert!(
        members
            .iter()
            .any(|m| m["displayName"] == "MadeConditional"),
        "{lib:#}"
    );
    assert!(
        !members.iter().any(|m| m["displayName"] == "describe"),
        "{lib:#}"
    );
}

#[test]
fn a_nested_builtin_derive_leaves_its_invocation_unobservable() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    let lib = entry(&entries, LIB);
    let source = text_of(&driver, LIB);
    let (at, row) = trigger(lib, &source, "make_debug_value!()");
    // The derived `fmt` is recorded, but its calls are not observable: no zero-call proof.
    assert_eq!(row["expansion"], "unobservable", "{lib:#}");
    assert!(
        members_of(lib, at).iter().any(|m| m["displayName"] == "fmt"
            && m["parent"].as_str().is_some_and(|p| p.ends_with(" Made#"))),
        "{lib:#}"
    );
}

#[test]
fn unfinished_expansions_record_their_status() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    let errors = entry(&entries, ERRORS);
    let source = text_of(&driver, ERRORS);
    assert_eq!(errors["status"], "complete");
    let (_, row) = trigger(errors, &source, "missing_macro!()");
    assert_eq!(row["expansion"], "expandError");
    assert_eq!(row["macro"], Value::Null);
    let (_, row) = trigger(errors, &source, "forever!()");
    // The recursion inside the definition is not a source trigger; the invocation is.
    assert_eq!(row["expansion"], "depthLimit", "{errors:#}");
    // An attribute whose item re-emits an unfinished source trigger is not complete either,
    // though their ranges are disjoint.
    let (_, row) = trigger(errors, &source, "missing_again!()");
    assert_eq!(row["expansion"], "expandError", "{errors:#}");
    let (_, row) = trigger(errors, &source, "#[macros::identity]");
    assert_eq!(row["expansion"], "expandError", "{errors:#}");
}

#[test]
fn every_bound_gives_a_record_free_capped_document() {
    let driver = loaded();
    let (_, emitted) = emission(&driver, None, None);
    let scip = document(&emitted, LIB);
    let analysis = driver.host.analysis();
    let file_id = driver.file_id(LIB).unwrap();
    let text = analysis.file_text(file_id).unwrap();
    let line_index = analysis.file_line_index(file_id).unwrap();
    let base = extend::BOUNDS;
    for (bound, bounds) in [
        (
            "triggers",
            extend::Bounds {
                triggers: 1,
                ..base
            },
        ),
        ("tokens", extend::Bounds { tokens: 1, ..base }),
        (
            "generated",
            extend::Bounds {
                generated: 1,
                ..base
            },
        ),
        ("members", extend::Bounds { members: 1, ..base }),
    ] {
        let entry = extend::document(
            driver.host.raw_database(),
            file_id,
            &text,
            &line_index,
            scip,
            bounds,
        );
        assert_eq!(entry["status"], format!("capped:{bound}"));
        for records in ["triggers", "uses", "generated", "members"] {
            assert_eq!(entry[records], serde_json::json!([]), "{bound} {records}");
        }
    }
    // A trigger over its own expansion count is `capped`, and the document is not.
    let entry = extend::document(
        driver.host.raw_database(),
        file_id,
        &text,
        &line_index,
        scip,
        extend::Bounds {
            expansions: 1,
            ..base
        },
    );
    let source = text_of(&driver, LIB);
    assert_eq!(entry["status"], "complete");
    assert_eq!(
        trigger(&entry, &source, "nested!(helper)").1["expansion"],
        "capped"
    );
}

#[test]
fn the_same_analysis_gives_the_same_bytes_alone_or_in_full() {
    let driver = loaded();
    let (first, emitted) = emission(&driver, None, None);
    let (second, _) = emission(&driver, None, None);
    let bytes = |entries: &[(String, Value)]| {
        serde_json::to_vec(&entries.iter().map(|(_, e)| e).collect::<Vec<_>>()).unwrap()
    };
    assert_eq!(bytes(&first), bytes(&second));
    let order = Arc::new(emitted.added);
    for path in [LIB, ERRORS] {
        let only: FxHashSet<FileId> = [driver.file_id(path).unwrap()].into_iter().collect();
        let (alone, _) = emission(&driver, Some(only), Some(order.clone()));
        assert_eq!(alone.len(), 1);
        assert_eq!(&alone[0].1, entry(&first, path), "{path}");
    }
    // Sorted as the format says: triggers by range, uses by occurrence.
    let lib = entry(&first, LIB);
    let occurrences: Vec<u64> = lib["uses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["occurrence"].as_u64().unwrap())
        .collect();
    assert!(occurrences.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn call_position_is_the_callee_path_or_method_name() {
    use syntax::{AstNode, Edition, SourceFile};
    let text = "fn f() { a::b(1); c.d(); e::g; h(i); S(1); m!(x); (k)(); }";
    let file = SourceFile::parse(text, Edition::Edition2024).tree();
    let calls: FxHashSet<String> = file
        .syntax()
        .descendants_with_tokens()
        .filter_map(|it| it.into_token())
        .filter(extend::in_call_position)
        .map(|token| token.text().to_owned())
        .collect();
    let expected: FxHashSet<String> = ["b", "d", "h", "S"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(calls, expected);
}

/// The pass's work on `path` under `bounds`: its entry and the expansions it requested.
fn bounded(driver: &Driver, path: &str, bounds: extend::Bounds) -> (Value, usize) {
    let (_, emitted) = emission(driver, None, None);
    let analysis = driver.host.analysis();
    let file_id = driver.file_id(path).unwrap();
    extend::document_counted(
        driver.host.raw_database(),
        file_id,
        &analysis.file_text(file_id).unwrap(),
        &analysis.file_line_index(file_id).unwrap(),
        document(&emitted, path),
        bounds,
    )
}

#[test]
fn nested_expansions_are_admitted_before_they_are_requested() {
    let driver = loaded();
    let source = text_of(&driver, BOUNDED);
    let base = extend::BOUNDS;
    // Three expansions per trigger: `wide!()` requests itself and two of its six calls, and
    // `deeper!()` itself and two levels; neither requests one it then discards.
    let (entry, requests) = bounded(
        &driver,
        BOUNDED,
        extend::Bounds {
            expansions: 3,
            ..base
        },
    );
    assert_eq!(trigger(&entry, &source, "wide!()").1["expansion"], "capped");
    assert_eq!(
        trigger(&entry, &source, "deeper!()").1["expansion"],
        "capped"
    );
    // Plus one each for `call_free!()` and `call_closure!()`, which nest nothing, and three for
    // `#[macros::duplicated]` and the two copies of its item's `leaf!()`.
    assert_eq!(requests, 6 + 2 + 3, "{entry:#}");
    // Depth 2: `wide!()`'s six calls are at depth 1 and complete; `deeper!()` requests its
    // first level only.
    let (entry, requests) = bounded(&driver, BOUNDED, extend::Bounds { depth: 2, ..base });
    assert_eq!(
        trigger(&entry, &source, "wide!()").1["expansion"],
        "complete"
    );
    assert_eq!(
        trigger(&entry, &source, "deeper!()").1["expansion"],
        "depthLimit"
    );
    assert_eq!(requests, 7 + 2 + 2 + 3, "{entry:#}");
}

#[test]
fn re_emitted_copies_are_admitted_before_they_are_requested() {
    let driver = loaded();
    let source = text_of(&driver, BOUNDED);
    let base = extend::BOUNDS;
    // With the bounds, both exact copies of the attribute's `leaf!()` are expanded.
    let (entry, _) = bounded(&driver, BOUNDED, base);
    assert_eq!(
        trigger(&entry, &source, "leaf!()").1["expansion"],
        "complete"
    );
    // With room for one, the second copy is never requested and the trigger is `capped`, not
    // `complete`; the attribute that re-emits it is not complete either.
    let (entry, requests) = bounded(
        &driver,
        BOUNDED,
        extend::Bounds {
            expansions: 1,
            ..base
        },
    );
    assert_eq!(
        trigger(&entry, &source, "leaf!()").1["expansion"],
        "capped",
        "{entry:#}"
    );
    assert_eq!(
        trigger(&entry, &source, "#[macros::duplicated]").1["expansion"],
        "capped"
    );
    // One request per trigger: each of the six triggers gets exactly its budget's one.
    assert_eq!(requests, 6, "{entry:#}");
}

#[test]
fn a_derive_attribute_is_charged_for_every_path() {
    let driver = loaded();
    let source = text_of(&driver, LIB);
    let base = extend::BOUNDS;
    // `#[derive(Debug, Clone, macros::Describe)]` expands all three paths at once: with room
    // for two, none is requested, and each of its triggers is `capped`.
    let (entry, _) = bounded(
        &driver,
        LIB,
        extend::Bounds {
            expansions: 2,
            ..base
        },
    );
    for path in ["Debug", "Clone", "macros::Describe"] {
        let (at, row) = trigger(&entry, &source, path);
        assert_eq!(row["expansion"], "capped", "{path}");
        assert!(members_of(&entry, at).is_empty(), "{path}: {entry:#}");
    }
    // With room for three, they are.
    let (entry, _) = bounded(
        &driver,
        LIB,
        extend::Bounds {
            expansions: 3,
            ..base
        },
    );
    assert_eq!(
        trigger(&entry, &source, "Debug").1["expansion"],
        "unobservable"
    );
    assert_eq!(
        trigger(&entry, &source, "macros::Describe").1["expansion"],
        "complete"
    );
}

#[test]
fn an_invocation_with_no_callee_name_is_counted() {
    let driver = loaded();
    let (entries, _) = emission(&driver, None, None);
    let entry = entry(&entries, BOUNDED);
    let source = text_of(&driver, BOUNDED);
    // Only the call-free expansion can prove zero calls: the closure literal called in place
    // has no callee name, so no use or generated record shows it.
    let (_, free) = trigger(entry, &source, "call_free!()");
    assert_eq!(free["expansion"], "complete");
    assert_eq!(free["unrepresentedCalls"], 0);
    let (at, closure) = trigger(entry, &source, "call_closure!()");
    assert_eq!(closure["expansion"], "complete");
    assert_eq!(closure["unrepresentedCalls"], 1, "{entry:#}");
    assert!(generated_of(entry, at).is_empty(), "{entry:#}");
    // Named calls are represented: `wide!()`'s six are macro calls, not invocations, and the
    // fixture's path, method and constructor calls count none.
    let lib = entry_of(&entries, LIB);
    for row in triggers(lib) {
        assert_eq!(row["unrepresentedCalls"], 0, "{row}");
    }
}
