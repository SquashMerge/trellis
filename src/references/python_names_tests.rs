//! Semantic evidence on the path of a Python package and the names imported from it (#1956).
use super::*;
use incremental_tests::{full, replay};
use parallel_tests::snapshot_of;

const PATHS: [&str; 9] = [
    "from P import n",
    "from P import g, n",
    "from P import g",
    "from requests import get",
    "import P",
    "if x: from P import n",
    "from P . Q import n, missing",
    "class C: from P import __n, n",
    "class C: import __P",
];

/// One importing file per statement of [`PATHS`], beside the package.
fn fixture() -> Snapshot {
    let files: Vec<_> = PATHS
        .iter()
        .enumerate()
        .map(|(index, text)| (format!("use{index}.py"), format!("{text}\n")))
        .collect();
    let mut files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    files.push(("P/__init__.py", "if x:\n    g = 1\n"));
    files.push(("P/n.py", ""));
    files.push(("P/Q/__init__.py", ""));
    files.push(("P/Q/n.py", ""));
    files.push(("__P/__init__.py", ""));
    snapshot_of(&files)
}

fn document(snapshot: &Snapshot, path: &str) -> usize {
    snapshot
        .documents
        .iter()
        .position(|doc| doc.key.path == path)
        .unwrap()
}

/// [`fixture`] with a binding on the package path of every statement.
fn bound(outcome: impl Fn(&Snapshot) -> SemanticOutcome, freshness: &str) -> Snapshot {
    let mut snapshot = fixture();
    let outcome = outcome(&snapshot);
    for (index, statement) in PATHS.iter().enumerate() {
        let source = document(&snapshot, &format!("use{index}.py"));
        let word = ["from ", "import "]
            .into_iter()
            .find(|word| statement.contains(word))
            .unwrap();
        let start = statement.find(word).unwrap() + word.len();
        let name = statement[start..].split(" import").next().unwrap();
        let semantic = &mut snapshot.documents[source].semantic;
        semantic.producer_id = Some("pyrefly".into());
        semantic.complete = true;
        semantic.anchors = vec![SemanticAnchor {
            range: crate::native_evidence::Range {
                start,
                end: start + name.len(),
            },
            call_id: None,
            type_role: false,
            direct: false,
            constructor: false,
            outcome: outcome.clone(),
            basis_site: false,
            provenance_id: "proof".into(),
            proof: crate::semantic_records::ProofIdentity::Literal("proof".into()),
            metadata: BTreeMap::from([("freshness".into(), json!(freshness))]).into(),
        }];
    }
    snapshot
}

fn package(snapshot: &Snapshot) -> SemanticOutcome {
    let document = document(snapshot, "P/__init__.py");
    let module = snapshot.documents[document]
        .declarations
        .iter()
        .find(|declaration| declaration.kind == "module")
        .unwrap();
    SemanticOutcome::Internal(document, module.syntax_id.clone())
}

/// What one importing file's answers say: its target files, its unproved reasons, its
/// semantic sites, and how many sites an answer about users of `P/n.py` binds and leaves open.
fn answer(base: &ReferenceBase, path: &str) -> (Vec<String>, Vec<String>, u64, (u64, u64)) {
    let sources = BTreeSet::from([path.to_owned()]);
    let data = base
        .select_files(&sources, &[], 20, SiteRules::default(), &mut || Ok(()))
        .unwrap()
        .data;
    let texts = |rows: &str, pointer: &str| -> Vec<String> {
        data[rows]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row.pointer(pointer).unwrap().as_str().unwrap().to_owned())
            .collect()
    };
    let users = base
        .select_incoming(
            &sources,
            &BTreeSet::from(["P/n.py".to_owned()]),
            &[],
            20,
            &mut || Ok(()),
        )
        .unwrap();
    (
        texts("production", "/target/path"),
        texts("unresolved", "/reason"),
        data["counts"]["semanticSites"].as_u64().unwrap(),
        (users.scope.bound, users.scope.unproven),
    )
}

/// A binding on the package's path, whatever its outcome and freshness, is no evidence about
/// the imported names: targets, reason and completeness stay those of the names.
#[test]
fn evidence_on_a_package_path_never_replaces_its_imported_names() {
    let plain = full(&fixture(), 1);
    let unproved = || vec!["python_imported_name_unproved".to_owned()];
    let submodule = || vec!["P/n.py".to_owned()];
    let conditional = vec!["python_conditional_import".to_owned()];
    let names = [
        (0, (submodule(), vec![], 0, (1, 0))),
        (1, (submodule(), unproved(), 0, (0, 1))),
        (2, (vec![], unproved(), 0, (0, 1))),
        (5, (vec![], conditional, 0, (0, 1))),
        (6, (vec!["P/Q/n.py".to_owned()], unproved(), 0, (0, 1))),
        (7, (submodule(), unproved(), 0, (0, 1))),
        (8, (vec![], unproved(), 0, (0, 1))),
    ];
    for (index, expected) in &names {
        assert_eq!(&answer(&plain, &format!("use{index}.py")), expected);
    }
    let outcomes: [fn(&Snapshot) -> SemanticOutcome; 4] = [
        package,
        |_| SemanticOutcome::External(None),
        |_| SemanticOutcome::Ambiguous,
        |_| SemanticOutcome::Unresolved,
    ];
    for outcome in outcomes {
        for freshness in ["fresh", "possiblyStale"] {
            let snapshot = bound(outcome, freshness);
            let base = full(&snapshot, 1);
            for (index, expected) in &names {
                assert_eq!(
                    &answer(&base, &format!("use{index}.py")),
                    expected,
                    "{freshness} {}",
                    PATHS[*index]
                );
            }
            // A build that reuses every source resolves them the same way.
            let replayed = replay(&snapshot, &base, BTreeSet::new(), BTreeSet::new(), 1);
            assert_eq!(
                replayed.references.canonical().unwrap(),
                base.canonical().unwrap()
            );
        }
    }
}

/// Where the path is what the statement names, or leads out of the checkout, its binding
/// counts as before.
#[test]
fn evidence_on_other_python_import_paths_still_counts() {
    let plain = full(&fixture(), 1);
    assert_eq!(answer(&plain, "use3.py").1, ["module_path_not_indexed"]);
    let external = full(&bound(|_| SemanticOutcome::External(None), "fresh"), 1);
    assert_eq!(answer(&external, "use3.py").1, Vec::<String>::new());
    let internal = full(&bound(package, "fresh"), 1);
    let (targets, unresolved, semantic, _) = answer(&internal, "use4.py");
    assert_eq!(targets, ["P/__init__.py"]);
    assert!(unresolved.is_empty());
    assert_eq!(semantic, 1);
}
