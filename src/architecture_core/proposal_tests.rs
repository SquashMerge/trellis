//! #1376 part 2: a proposal's overlay core. Each proposal is compared with the diff of the
//! same change applied and published (#1373): syntax-tier answers are exact.
use super::*;
use crate::architecture_read::DiffInput;
use crate::indexer::{IndexOptions, index_workspace_bundle};
use crate::rules::{CLI_PATCH_BYTES, parse_patch, proposed_rules};
use std::fs;
use std::sync::atomic::AtomicBool;

const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
[layers.low]\norder = 2\npaths = [\"src/low*.rs\"]\n";

const LIB: &str = "mod high; mod low;\n";
const HIGH: &str = "pub fn target() {}\n";
const LOW: &str = "pub fn run() {}\n";
const UPWARD: &str = "pub fn run() { crate::high::target(); }\n";

/// A published checkout of `files` and its rules file.
struct Checkout {
    _state: tempfile::TempDir,
    root: tempfile::TempDir,
    store: Store,
}

fn checkout(files: &[(&str, &str)]) -> Checkout {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let store =
        crate::testing::retry_admission(|| Store::open_for_tests(state.path(), root.path()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.path().into()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    store
        .publish_native(
            &graph,
            &capture,
            &native,
            &store.writer().unwrap(),
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    Checkout {
        _state: state,
        root,
        store,
    }
}

impl Checkout {
    fn config(&self) -> crate::rules::Config {
        crate::rules::load(self.root.path()).unwrap().unwrap()
    }
    fn core(&self, config: &crate::rules::Config) -> (EvidenceResponse, ArchitectureCore) {
        let response = self.store.evidence_response().unwrap();
        let pin = response.selected_pin(None).unwrap();
        let core = response
            .architecture_core_at(pin, Some(config), false, &mut || Ok(()), &|_| {})
            .unwrap();
        (response, core)
    }
}

fn input(response: &EvidenceResponse, core: &ArchitectureCore) -> ArchitectureInput {
    response
        .architecture_input(core.pin, &mut || Ok(()), &|_| {})
        .unwrap()
}

fn parsed() -> crate::architecture_core::ArchitectureArguments {
    EvidenceResponse::architecture_arguments("check", &json!({})).unwrap()
}

/// The diff of `checkout`'s head and `patch`, as `trellis rules diff --patch` answers it.
fn proposal_diff(checkout: &Checkout, patch: &str) -> Result<Value> {
    let config = checkout.config();
    let patch = parse_patch(patch, CLI_PATCH_BYTES)?;
    let proposed = proposed_rules(&patch, &config)?;
    let later = proposed.as_ref().unwrap_or(&config);
    let (response, head) = checkout.core(&config);
    let proposal = response.architecture_proposal_at(
        head.pin,
        ProposalInputs {
            patch: &patch,
            config: Some(later),
            rules_bytes: 0,
            max_file_bytes: 2_097_152,
        },
        &mut || Ok(()),
    )?;
    let mut payload = EvidenceResponse::rules_diff_of(
        &parsed(),
        DiffInput {
            response: &response,
            config: &config,
            core: &head,
            workspace: None,
            explain: true,
        },
        DiffInput {
            response: &response,
            config: later,
            core: &proposal.core,
            workspace: None,
            explain: false,
        },
        &mut || Ok(()),
    )?;
    crate::rules::proposal_answer(
        &mut payload,
        crate::rules::descriptor(&config),
        proposal_value(&patch.digest, &proposal.files),
    );
    Ok(payload)
}

/// The #1373 diff of `base`'s head and `applied`'s, each under its own rules file.
fn applied_diff(base: &Checkout, applied: &Checkout) -> Value {
    let (base_config, applied_config) = (base.config(), applied.config());
    let (base_response, base_core) = base.core(&base_config);
    let (applied_response, applied_core) = applied.core(&applied_config);
    EvidenceResponse::rules_diff_of(
        &parsed(),
        DiffInput {
            response: &base_response,
            config: &base_config,
            core: &base_core,
            workspace: None,
            explain: true,
        },
        DiffInput {
            response: &applied_response,
            config: &applied_config,
            core: &applied_core,
            workspace: None,
            explain: true,
        },
        &mut || Ok(()),
    )
    .unwrap()
}

/// Each change's portable identity and both sides, per class: what a proposal and the
/// applied change must agree on.
fn changes(diff: &Value) -> Value {
    let classes = ["new", "fixed", "unconfirmed", "unchanged", "exceptions"];
    let mut out = serde_json::Map::new();
    for class in classes {
        let rows: Vec<Value> = diff[class]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                json!({"rule":row["rule"],"source":row["source"],"destination":row["destination"],
                    "sid":row["sid"],"base":row["base"],"head":row["head"],"reasons":row["reasons"]})
            })
            .collect();
        out.insert(class.into(), Value::Array(rows));
    }
    out.insert("counts".into(), diff["counts"].clone());
    Value::Object(out)
}

/// `files` with `patched` replacing or adding each of its paths and `removed` deleted.
fn applied(files: &[(&str, &str)], patched: &[(&str, &str)], removed: &[&str]) -> Checkout {
    let mut all: BTreeMap<&str, &str> = files.iter().copied().collect();
    for path in removed {
        all.remove(path);
    }
    all.extend(patched.iter().copied());
    checkout(&all.into_iter().collect::<Vec<_>>())
}

const BASE: [(&str, &str); 4] = [
    ("src/lib.rs", LIB),
    ("src/high.rs", HIGH),
    ("src/low.rs", LOW),
    (".trellis/rules.toml", RULES),
];

const EDIT: &str = "diff --git a/src/low.rs b/src/low.rs\nindex 1111111..2222222 100644\n--- a/src/low.rs\n+++ b/src/low.rs\n@@ -1 +1 @@\n-pub fn run() {}\n+pub fn run() { crate::high::target(); }\n";

/// The issue's acceptance: a diff that adds a forbidden reference reports exactly that
/// deviation, before anything is written, and the result matches the applied change's diff.
#[test]
fn a_patch_that_adds_a_forbidden_reference_reports_exactly_that_new_deviation() {
    let base = checkout(&BASE);
    let before = base.store.index_baseline().unwrap();
    let diff = proposal_diff(&base, EDIT).unwrap();
    assert_eq!(
        diff["counts"],
        json!({"new":1,"fixed":0,"unconfirmed":0,"unchanged":0,"exceptions":0}),
        "{diff}"
    );
    let new = &diff["new"][0];
    assert_eq!(new["rule"], "$layers");
    assert_eq!(
        new["source"],
        json!({"language":"rust","path":"src/low.rs"})
    );
    assert_eq!(
        new["destination"],
        json!({"language":"rust","path":"src/high.rs"})
    );
    assert_eq!(new["sample"]["path"], "src/low.rs");
    // A proposal-only instance has no revision explain could read.
    assert!(new.get("nextCall").is_none(), "{new}");
    assert_eq!(
        diff["proposal"]["files"],
        json!([{"path":"src/low.rs","language":"rust","change":"modified","evaluated":"source"}])
    );
    assert_eq!(diff["rulesFile"], crate::rules::descriptor(&base.config()));
    assert!(
        diff["limitations"][0]
            .as_str()
            .unwrap()
            .starts_with("The later side is the head with the patch applied in memory")
    );
    // Both sides are the head's pin.
    assert_eq!(diff["base"]["indexRevision"], diff["indexRevision"]);
    let applied = applied(&BASE, &[("src/low.rs", UPWARD)], &[]);
    assert_eq!(changes(&diff), changes(&applied_diff(&base, &applied)));
    // Nothing was written: not the index, not the checkout.
    assert_eq!(base.store.index_baseline().unwrap(), before);
    assert_eq!(
        fs::read_to_string(base.root.path().join("src/low.rs")).unwrap(),
        LOW
    );
}

/// An added file's deviation is new, a deleted file's is fixed and a renamed file's moves,
/// exactly as when the change is applied.
#[test]
fn added_deleted_and_renamed_files_match_the_applied_change() {
    let files = [
        (
            "src/lib.rs",
            "mod high; mod low; mod low_old; mod low_moved;\n",
        ),
        ("src/high.rs", HIGH),
        ("src/low.rs", LOW),
        ("src/low_old.rs", UPWARD),
        ("src/low_moved.rs", UPWARD),
        (".trellis/rules.toml", RULES),
    ];
    let base = checkout(&files);
    let patch = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-mod high; mod low; mod low_old; mod low_moved;\n+mod high; mod low; mod low_new; mod low_renamed;\n\
diff --git a/src/low_new.rs b/src/low_new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/low_new.rs\n@@ -0,0 +1 @@\n+pub fn run() { crate::high::target(); }\n\
diff --git a/src/low_old.rs b/src/low_old.rs\ndeleted file mode 100644\n--- a/src/low_old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-pub fn run() { crate::high::target(); }\n\
diff --git a/src/low_moved.rs b/src/low_renamed.rs\nsimilarity index 100%\nrename from src/low_moved.rs\nrename to src/low_renamed.rs\n";
    let diff = proposal_diff(&base, patch).unwrap();
    let applied = applied(
        &files,
        &[
            (
                "src/lib.rs",
                "mod high; mod low; mod low_new; mod low_renamed;\n",
            ),
            ("src/low_new.rs", UPWARD),
            ("src/low_renamed.rs", UPWARD),
        ],
        &["src/low_old.rs", "src/low_moved.rs"],
    );
    let expected = applied_diff(&base, &applied);
    assert_eq!(changes(&diff), changes(&expected));
    assert_eq!(diff["counts"]["new"], 2, "{diff}");
    assert_eq!(diff["counts"]["fixed"], 2, "{diff}");
    // A fixed deviation's instance is the head's: its hint reads it there.
    assert_eq!(
        diff["fixed"][0]["nextCall"]["arguments"]["expectedBasis"]["indexRevision"],
        diff["base"]["indexRevision"]
    );
    let files: Vec<(String, String, String)> = diff["proposal"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap().to_owned(),
                file["change"].as_str().unwrap().to_owned(),
                file["evaluated"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let file = |path: &str, change: &str| (path.to_owned(), change.to_owned(), "source".to_owned());
    assert_eq!(
        files,
        [
            file("src/lib.rs", "modified"),
            file("src/low_new.rs", "added"),
            file("src/low_old.rs", "deleted"),
            file("src/low_moved.rs", "deleted"),
            file("src/low_renamed.rs", "added"),
        ]
    );
}

/// A patched rules file evaluates the proposal under it, as the applied change's head is.
#[test]
fn a_patched_rules_file_evaluates_the_proposal_under_it() {
    let files = [
        ("src/lib.rs", LIB),
        ("src/high.rs", HIGH),
        ("src/low.rs", UPWARD),
        (".trellis/rules.toml", RULES),
    ];
    let base = checkout(&files);
    // Swap the orders: the upward reference becomes a downward one.
    let swapped = "version = 1\n[layers.high]\norder = 2\npaths = [\"src/high.rs\"]\n\
[layers.low]\norder = 1\npaths = [\"src/low*.rs\"]\n";
    let patch = "diff --git a/.trellis/rules.toml b/.trellis/rules.toml\n--- a/.trellis/rules.toml\n+++ b/.trellis/rules.toml\n@@ -3 +3 @@\n-order = 1\n+order = 2\n@@ -6 +6 @@\n-order = 2\n+order = 1\n";
    let diff = proposal_diff(&base, patch).unwrap();
    assert_eq!(diff["counts"]["fixed"], 1, "{diff}");
    assert_eq!(diff["fixed"][0]["source"]["path"], "src/low.rs");
    // The answer names the live file the head was read against.
    assert_eq!(diff["rulesFile"], crate::rules::descriptor(&base.config()));
    assert_eq!(
        diff["proposal"]["files"],
        json!([{"path":".trellis/rules.toml","language":null,"change":"modified","evaluated":"rules"}])
    );
    let applied = applied(&files, &[(".trellis/rules.toml", swapped)], &[]);
    assert_eq!(changes(&diff), changes(&applied_diff(&base, &applied)));
}

const DENY: &str = "version = 1\n[external_policy]\ndeny = [{ language = \"rust\", package = \"axum\", stdlib = false, declarations = true }]\n[layers.app]\norder = 1\npaths = [\"src/**\"]\n";
const CARGO: &str =
    "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n";

/// A modified captured manifest is overlaid: a declaration the patch adds is new.
#[test]
fn a_modified_manifest_is_overlaid() {
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub fn run() {}\n"),
        (".trellis/rules.toml", DENY),
    ];
    let base = checkout(&files);
    let patch = "diff --git a/Cargo.toml b/Cargo.toml\n--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -6 +6,2 @@\n [dependencies]\n+axum = \"0.7\"\n";
    let diff = proposal_diff(&base, patch).unwrap();
    assert_eq!(
        diff["proposal"]["files"],
        json!([{"path":"Cargo.toml","language":null,"change":"modified","evaluated":"manifest"}])
    );
    assert_eq!(diff["counts"]["new"], 1, "{diff}");
    assert_eq!(diff["new"][0]["rule"], crate::rules::DECLARATIONS);
    let cargo = format!("{CARGO}axum = \"0.7\"\n");
    let applied = applied(&files, &[("Cargo.toml", cargo.as_str())], &[]);
    assert_eq!(changes(&diff), changes(&applied_diff(&base, &applied)));
}

/// #1982: `setup.cfg` can name the Python project.
#[test]
fn a_modified_setup_cfg_is_overlaid() {
    let base = checkout(&[
        ("setup.cfg", "[metadata]\nname = a\n"),
        ("a.py", "def run():\n    pass\n"),
        (".trellis/rules.toml", DENY),
    ]);
    let patch = "diff --git a/setup.cfg b/setup.cfg\n--- a/setup.cfg\n+++ b/setup.cfg\n@@ -2 +2 @@\n-name = a\n+name = b\n";
    let diff = proposal_diff(&base, patch).unwrap();
    assert_eq!(
        diff["proposal"]["files"],
        json!([{"path":"setup.cfg","language":null,"change":"modified","evaluated":"manifest"}])
    );
}

/// Adding or deleting a build manifest is refused in v1; a path indexing ignores is reported
/// and changes nothing.
#[test]
fn added_or_deleted_manifests_are_refused_and_other_files_are_ignored() {
    let mut files = BASE.to_vec();
    files.push(("package.json", "{}\n"));
    let base = checkout(&files);
    for patch in [
        "diff --git a/crates/b/Cargo.toml b/crates/b/Cargo.toml\nnew file mode 100644\n--- /dev/null\n+++ b/crates/b/Cargo.toml\n@@ -0,0 +1 @@\n+[package]\n",
        "diff --git a/package.json b/package.json\ndeleted file mode 100644\n--- a/package.json\n+++ /dev/null\n@@ -1 +0,0 @@\n-{}\n",
    ] {
        let error = proposal_diff(&base, patch).err().unwrap().to_string();
        assert_eq!(
            error,
            "invalid_request: proposal_unsupported: adding, deleting or renaming a build manifest"
        );
    }
    let patch = "diff --git a/README.md b/README.md\nnew file mode 100644\n--- /dev/null\n+++ b/README.md\n@@ -0,0 +1 @@\n+# app\n\
diff --git a/node_modules/x/index.js b/node_modules/x/index.js\nnew file mode 100644\n--- /dev/null\n+++ b/node_modules/x/index.js\n@@ -0,0 +1 @@\n+x\n";
    let diff = proposal_diff(&base, patch).unwrap();
    assert_eq!(
        diff["proposal"]["files"],
        json!([{"path":"README.md","language":null,"change":"added","evaluated":"ignored"},
            {"path":"node_modules/x/index.js","language":"javascript","change":"added","evaluated":"ignored"}])
    );
    assert_eq!(diff["counts"]["new"], 0);
    // Such a patch needs no core of its own.
    let parsed = |text: &str| parse_patch(text, CLI_PATCH_BYTES).unwrap();
    assert!(crate::architecture_core::inert(&parsed(patch)).is_some());
    assert!(crate::architecture_core::inert(&parsed(EDIT)).is_none());
}

/// A hunk that does not match the head, an added path the head has and a changed path it
/// does not are `patch_conflict`, naming the section and hunk.
#[test]
fn a_patch_that_does_not_apply_at_the_head_is_a_conflict() {
    let base = checkout(&BASE);
    let cases = [
        (
            "diff --git a/src/low.rs b/src/low.rs\n--- a/src/low.rs\n+++ b/src/low.rs\n@@ -1 +1 @@\n-pub fn walk() {}\n+pub fn run() {}\n",
            "patch_conflict: file section 1, hunk 1 does not apply at the pinned revision",
        ),
        (
            "diff --git a/src/low.rs b/src/low.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/low.rs\n@@ -0,0 +1 @@\n+pub fn run() {}\n",
            "patch_conflict: file section 1 adds a path that is at the pinned revision",
        ),
        (
            "diff --git a/src/absent.rs b/src/absent.rs\n--- a/src/absent.rs\n+++ b/src/absent.rs\n@@ -1 +1 @@\n-a\n+b\n",
            "patch_conflict: file section 1 changes a path that is not at the pinned revision",
        ),
    ];
    for (patch, expected) in cases {
        let error = proposal_diff(&base, patch).err().unwrap().to_string();
        assert_eq!(error, expected, "{patch}");
    }
}

/// The proposed bytes are bounded: 8 MiB over all files.
#[test]
fn the_proposed_bytes_are_bounded() {
    let base = checkout(&BASE);
    let line = format!("+// {}\n", "x".repeat(1020));
    let lines = crate::rules::PROPOSED_BYTES / 1024 + 1;
    let patch = format!(
        "diff --git a/src/big.rs b/src/big.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/big.rs\n@@ -0,0 +1,{lines} @@\n{}",
        line.repeat(lines)
    );
    // Over the CLI's patch bound too: the proposed-bytes bound is the overlay's own.
    let parsed = parse_patch(&patch, usize::MAX).unwrap();
    let config = base.config();
    let (response, head) = base.core(&config);
    let error = response
        .architecture_proposal_at(
            head.pin,
            ProposalInputs {
                patch: &parsed,
                config: Some(&config),
                rules_bytes: 0,
                max_file_bytes: 16 * 1024 * 1024,
            },
            &mut || Ok(()),
        )
        .err()
        .unwrap()
        .to_string();
    assert_eq!(
        error,
        format!(
            "invalid_request: proposal: the proposed files are larger than {} bytes",
            crate::rules::PROPOSED_BYTES
        )
    );
}

/// Semantic evidence of a proposal is conservative: a changed document has none, a binding
/// into a changed document is dropped and its source stands no higher than `projected`, and
/// every binding kept is `possiblyStale`.
#[test]
fn semantic_evidence_is_dropped_into_changed_documents_and_kept_bindings_are_possibly_stale() {
    use crate::architecture_inputs::{SemanticAnchor, SemanticTupleState};
    let files = [
        ("src/lib.rs", "mod a; mod b; mod c;\n"),
        ("src/a.rs", "pub fn a() { crate::b::b(); crate::c::c(); }\n"),
        ("src/b.rs", "pub fn b() {}\n"),
        ("src/c.rs", "pub fn c() {}\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.all]\norder = 1\npaths = [\"src/**\"]\n",
        ),
    ];
    let base = checkout(&files);
    let config = base.config();
    let (response, head) = base.core(&config);
    let index = |input: &ArchitectureInput, path: &str| {
        input
            .snapshot
            .documents
            .iter()
            .position(|doc| doc.key.path == path)
            .unwrap()
    };
    // The module SID of the document at `target`.
    let sid = |input: &ArchitectureInput, target: usize| {
        input.snapshot.documents[target].declarations[0]
            .syntax_id
            .clone()
    };
    // Two bindings from a.rs, one into b.rs and one into c.rs, from a complete tuple, each at
    // its call's path.
    let seeded = |input: &mut ArchitectureInput| {
        let (a, b, c) = (
            index(input, "src/a.rs"),
            index(input, "src/b.rs"),
            index(input, "src/c.rs"),
        );
        let text = input.snapshot.documents[a].file.text.clone();
        let anchor = |target: usize, spelling: &str, id: &str| SemanticAnchor {
            range: {
                let start = text.find(spelling).unwrap();
                crate::native_records::Range {
                    start,
                    end: start + spelling.len(),
                }
            },
            call_id: None,
            type_role: false,
            direct: true,
            constructor: false,
            outcome: SemanticOutcome::Internal(target, sid(input, target)),
            basis_site: true,
            provenance_id: id.into(),
            proof: crate::semantic_records::ProofIdentity::Literal(id.into()),
            metadata: SemanticMetadata::from(BTreeMap::from([(
                "freshness".to_owned(),
                json!("fresh"),
            )])),
        };
        let anchors = vec![
            anchor(b, "crate::b::b", "into-b"),
            anchor(c, "crate::c::c", "into-c"),
        ];
        let key = input.snapshot.documents[a].key.clone();
        input.snapshot.documents[a].semantic.anchors = anchors;
        input.fingerprints.semantic_states.insert(
            key,
            SemanticInputState {
                default_producer: Some("rust-analyzer".into()),
                projection: None,
                tuple: Some(SemanticTupleState {
                    selected: true,
                    state: "complete".into(),
                    payload_id: Some(1),
                }),
                freshness: None,
            },
        );
    };
    let patch = parse_patch(
        "diff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1 +1 @@\n-pub fn b() {}\n+pub fn b() { let _ = 1; }\n",
        CLI_PATCH_BYTES,
    )
    .unwrap();
    let inputs = || ProposalInputs {
        patch: &patch,
        config: Some(&config),
        rules_bytes: 0,
        max_file_bytes: 2_097_152,
    };
    let mut overlaid = input(&response, &head);
    seeded(&mut overlaid);
    let (_, lost) = overlay(&mut overlaid, &inputs(), &mut || Ok(())).unwrap();
    assert_eq!(
        lost,
        BTreeSet::from([("rust".to_owned(), "src/a.rs".to_owned())])
    );
    let c = index(&overlaid, "src/c.rs");
    let c_sid = sid(&overlaid, c);
    let a = &overlaid.snapshot.documents[index(&overlaid, "src/a.rs")].semantic;
    assert_eq!(a.anchors.len(), 1, "the binding into b.rs is dropped");
    assert_eq!(a.anchors[0].provenance_id, "into-c");
    assert_eq!(a.anchors[0].outcome, SemanticOutcome::Internal(c, c_sid));
    assert_eq!(
        a.anchors[0].metadata.get("freshness").as_deref(),
        Some(&json!("possiblyStale"))
    );
    let b = &overlaid.snapshot.documents[index(&overlaid, "src/b.rs")];
    assert!(b.semantic.anchors.is_empty() && b.semantic.producer_id.is_none());
    assert!(b.file.text.contains("let _ = 1;"));
    // The standing a diff compares: none for the changed file, at most projected for a.rs.
    let mut seeded_input = input(&response, &head);
    seeded(&mut seeded_input);
    let proposed = propose(&base.store, seeded_input, inputs(), &mut || Ok(()), &|_| {}).unwrap();
    let standing = proposed.core.semantic_standing();
    let of = |path: &str| standing.get(&("rust".to_owned(), path.to_owned())).copied();
    assert_eq!(
        of("src/a.rs"),
        Some(crate::rules::SemanticStanding::Projected)
    );
    assert_eq!(of("src/b.rs"), Some(crate::rules::SemanticStanding::None));
    assert_eq!(of("src/c.rs"), Some(crate::rules::SemanticStanding::None));
}

/// Prime review: a rename from an admitted source to a path indexing ignores still applies its
/// hunks to the source's stored bytes, as `git apply --check` does: a mismatch is a conflict,
/// and a match removes the source.
#[test]
fn a_rename_to_an_ignored_path_verifies_the_source_preimage() {
    let base = checkout(&BASE);
    let rename = |removed: &str| {
        format!(
            "diff --git a/src/low.rs b/README.md\nsimilarity index 50%\nrename from src/low.rs\nrename to README.md\n--- a/src/low.rs\n+++ b/README.md\n@@ -1 +1 @@\n-{removed}\n+# low\n"
        )
    };
    let error = proposal_diff(&base, &rename("pub fn walk() {}"))
        .err()
        .unwrap()
        .to_string();
    assert_eq!(
        error,
        "patch_conflict: file section 1, hunk 1 does not apply at the pinned revision"
    );
    let diff = proposal_diff(&base, &rename("pub fn run() {}")).unwrap();
    assert_eq!(
        diff["proposal"]["files"],
        json!([{"path":"src/low.rs","language":"rust","change":"deleted","evaluated":"source"},
            {"path":"README.md","language":null,"change":"added","evaluated":"ignored"}])
    );
}

/// Prime review: an ignore file can change which existing sources indexing admits, so a
/// patch that changes one is refused in v1, before any core is built.
#[test]
fn a_patch_that_changes_an_ignore_file_is_refused() {
    let base = checkout(&BASE);
    for path in [".gitignore", "src/.ignore"] {
        let patch = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+low.rs\n"
        );
        let error = proposal_diff(&base, &patch).err().unwrap().to_string();
        assert_eq!(
            error,
            "invalid_request: proposal_unsupported: changing an ignore file (.gitignore or .ignore), which can change the sources indexing admits"
        );
        let parsed = parse_patch(&patch, CLI_PATCH_BYTES).unwrap();
        assert!(crate::architecture_core::inert(&parsed).is_none());
        assert!(crate::architecture_core::check_supported(&parsed).is_err());
    }
}
