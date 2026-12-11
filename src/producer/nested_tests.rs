//! Planning, keys and rewriting of nested Cargo workspace roots (#1636).
use super::nested::{self, Plan, Root};
use super::worktree::{RetainedSource, SyncEntry, SyncSource};
use anyhow::Result;
use protobuf::Message;
use serde_json::{Value, json};

/// A captured revision: Rust documents and `Cargo.toml` config inputs.
struct Revision {
    files: Vec<(String, String)>,
}

impl Revision {
    fn new(files: &[(&str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect(),
        }
    }

    fn with(&self, path: &str, text: &str) -> Self {
        let mut files = self.files.clone();
        files.retain(|(p, _)| p != path);
        files.push((path.to_owned(), text.to_owned()));
        Self { files }
    }

    fn documents(&self) -> impl Iterator<Item = &(String, String)> {
        self.files.iter().filter(|(path, _)| path.ends_with(".rs"))
    }
}

impl RetainedSource for Revision {
    fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
        for (path, text) in self.documents() {
            visit(path, text.as_bytes().to_vec())?;
        }
        Ok(())
    }

    fn components(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        let config = self
            .files
            .iter()
            .filter(|(path, _)| path.ends_with("Cargo.toml"))
            .map(
                |(path, text)| json!({"type": "present", "path": path, "bytes": hex::encode(text)}),
            )
            .collect();
        Ok((config, Vec::new()))
    }
}

impl SyncSource for Revision {
    fn each_entry(
        &self,
        visit: &mut dyn FnMut(SyncEntry<'_>, &mut dyn FnMut() -> Result<Vec<u8>>) -> Result<()>,
    ) -> Result<()> {
        for (path, text) in self.documents() {
            let hash = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(text.as_bytes()));
            let entry = SyncEntry {
                path,
                language: "rust",
                content_hash: &hash,
            };
            visit(entry, &mut || Ok(text.as_bytes().to_vec()))?;
        }
        Ok(())
    }
}

fn package(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}")
}

fn checkout() -> Revision {
    Revision::new(&[
        ("Cargo.toml", &package("root", "")),
        ("src/main.rs", "fn main() {}\n"),
        ("ws/Cargo.toml", &package("ws", "[workspace]\n")),
        ("ws/src/lib.rs", "pub fn ws() {}\n"),
        (
            "over/Cargo.toml",
            &package("over", "[workspace]\nmembers = [\"inner\"]\n"),
        ),
        ("over/src/lib.rs", "pub fn over() {}\n"),
        ("over/inner/Cargo.toml", &package("inner", "[workspace]\n")),
        ("over/inner/src/lib.rs", "pub fn inner() {}\n"),
    ])
}

fn plan(revision: &Revision) -> Plan {
    nested::plan(
        revision,
        "rust-analyzer",
        &["rust"],
        &json!("salt"),
        nested::PLAN_WORK,
    )
    .unwrap()
}

fn skipped(plan: &Plan) -> Vec<(String, String)> {
    plan.skipped
        .iter()
        .map(|s| (s.path.clone(), s.reason.clone()))
        .collect()
}

#[test]
fn a_proved_root_is_planned_and_overlapping_roots_are_refused() {
    let plan = plan(&checkout());
    let dirs: Vec<&str> = plan.roots.iter().map(|root| root.dir.as_str()).collect();
    assert_eq!(dirs, ["ws"]);
    assert_eq!(
        plan.roots[0].documents,
        ["ws/src/lib.rs".to_owned()].into_iter().collect()
    );
    assert_eq!(
        skipped(&plan),
        [
            ("over".to_owned(), "refused".to_owned()),
            ("over/inner".to_owned(), "refused".to_owned())
        ]
    );
    assert_eq!(plan.roots[0].session.len(), "rust-analyzer--".len() + 16);
    assert_eq!(plan.owner("ws/src/lib.rs").unwrap().dir, "ws");
    assert!(plan.owner("over/src/lib.rs").is_none());
    assert!(plan.owner("wsx/src/lib.rs").is_none());
}

#[test]
fn a_root_an_outside_path_dependency_reaches_is_left_to_the_outer_run() {
    let revision = checkout().with(
        "Cargo.toml",
        &package("root", "[dependencies]\nws = { path = \"ws\" }\n"),
    );
    let plan = plan(&revision);
    assert!(plan.roots.is_empty());
    assert!(skipped(&plan).contains(&("ws".to_owned(), "dependedOn".to_owned())));
    // Through the root's `[workspace.dependencies]`, inherited by a member.
    let inherited = checkout().with(
        "Cargo.toml",
        &package(
            "root",
            "[dependencies]\nws = { workspace = true }\n[workspace]\n[workspace.dependencies]\nws = { path = \"ws\" }\n",
        ),
    );
    assert!(skipped(&plan_of(&inherited)).contains(&("ws".to_owned(), "dependedOn".to_owned())));
}

fn plan_of(revision: &Revision) -> Plan {
    plan(revision)
}

/// A path that the checkout root's analysis never loads is no proof of coverage: a package the
/// root workspace excludes, and a `[workspace.dependencies]` entry no member uses.
#[test]
fn a_path_the_checkout_root_does_not_load_leaves_the_root_planned() {
    let excluded = checkout()
        .with(
            "Cargo.toml",
            &package("root", "[workspace]\nexclude = [\"tool\"]\n"),
        )
        .with(
            "tool/Cargo.toml",
            &package("tool", "[dependencies]\nws = { path = \"../ws\" }\n"),
        )
        .with("tool/src/main.rs", "fn main() {}\n");
    let plan = plan(&excluded);
    let dirs: Vec<&str> = plan.roots.iter().map(|root| root.dir.as_str()).collect();
    assert_eq!(dirs, ["ws"], "{:?}", plan.skipped);

    let unused = checkout().with(
        "Cargo.toml",
        &package(
            "root",
            "[workspace]\n[workspace.dependencies]\nws = { path = \"ws\" }\n",
        ),
    );
    let dirs: Vec<String> = plan_of(&unused)
        .roots
        .into_iter()
        .map(|root| root.dir)
        .collect();
    assert_eq!(dirs, ["ws"]);
}

/// Planning is bounded before the cap: several roots and path declarations under a small budget
/// end in the typed planning failure, and every document stays the root workspace's.
#[test]
fn planning_past_its_budget_plans_nothing_and_says_so() {
    let mut revision = checkout();
    for n in 0..6 {
        revision = revision
            .with(
                &format!("r{n}/Cargo.toml"),
                &package(&format!("r{n}"), "[workspace]\n"),
            )
            .with(&format!("r{n}/src/lib.rs"), "pub fn r() {}\n");
    }
    let dependencies: String = (0..6)
        .map(|n| format!("r{n} = {{ path = \"r{n}/src/deep/er\" }}\n"))
        .collect();
    revision = revision.with(
        "Cargo.toml",
        &package("root", &format!("[dependencies]\n{dependencies}")),
    );
    let generous = plan(&revision);
    assert!(
        generous.roots.len() + generous.skipped.len() >= 6,
        "{generous:?}"
    );
    let tight = nested::plan(&revision, "rust-analyzer", &["rust"], &json!("salt"), 40).unwrap();
    assert!(tight.roots.is_empty());
    assert_eq!(
        skipped(&tight),
        [(String::new(), "planFailed (bounded_work)".to_owned())]
    );
    assert_eq!(tight.owner("r0/src/lib.rs"), None);
}

#[test]
fn keys_follow_only_their_own_files() {
    let base = plan(&checkout());
    let root_edit = plan(&checkout().with("src/main.rs", "fn main() { x(); }\n"));
    assert_ne!(root_edit.root_key, base.root_key);
    assert_eq!(root_edit.roots[0].key, base.roots[0].key);

    let nested_edit = plan(&checkout().with("ws/src/lib.rs", "pub fn ws() { y(); }\n"));
    assert_eq!(nested_edit.root_key, base.root_key);
    assert_ne!(nested_edit.roots[0].key, base.roots[0].key);

    let manifest = plan(&checkout().with(
        "ws/Cargo.toml",
        &package("ws", "description = \"x\"\n[workspace]\n"),
    ));
    assert_eq!(manifest.root_key, base.root_key);
    assert_ne!(manifest.roots[0].key, base.roots[0].key);

    let salted = nested::plan(
        &checkout(),
        "rust-analyzer",
        &["rust"],
        &json!("other"),
        nested::PLAN_WORK,
    )
    .unwrap();
    assert_ne!(salted.roots[0].key, base.roots[0].key);
}

fn index(paths: &[&str]) -> Vec<u8> {
    let mut index = scip::types::Index::new();
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = "file:///elsewhere/".into();
    index.metadata = Some(metadata).into();
    for path in paths {
        let mut document = scip::types::Document::new();
        document.relative_path = (*path).into();
        document.language = "rust".into();
        index.documents.push(document);
    }
    index.write_to_bytes().unwrap()
}

#[test]
fn a_roots_output_is_rewritten_to_its_own_checkout_paths() {
    let root = Root {
        dir: "ws".into(),
        key: String::new(),
        documents: ["ws/src/lib.rs".to_owned()].into_iter().collect(),
        session: String::new(),
    };
    let (bytes, kept) = nested::rewrite(
        &index(&["src/lib.rs", "src/lib.rs", "../src/main.rs", "src/other.rs"]),
        &root,
        None,
    )
    .unwrap();
    assert_eq!(kept, 1);
    let rewritten = scip::types::Index::parse_from_bytes(&bytes).unwrap();
    assert!(rewritten.metadata.is_none());
    let paths: Vec<&str> = rewritten
        .documents
        .iter()
        .map(|document| document.relative_path.as_str())
        .collect();
    assert_eq!(paths, ["ws/src/lib.rs"]);
    nested::check_owned(&bytes, &root).unwrap();
    assert!(nested::rewrite(b"\xff\xff", &root, None).is_err());
}

#[test]
fn the_cache_returns_only_the_entry_of_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let cache = nested::Cache::new(dir.path());
    assert!(cache.get("s", "k", 1024).is_none());
    cache.put("s", "k", b"bytes", 3).unwrap();
    assert_eq!(cache.get("s", "k", 1024), Some((b"bytes".to_vec(), 3)));
    assert!(cache.get("s", "other", 1024).is_none());
    assert!(cache.get("s", "k", 2).is_none());
    // A torn entry is a miss.
    std::fs::write(dir.path().join("nested/s.scip"), b"bytez").unwrap();
    assert!(cache.get("s", "k", 1024).is_none());
}
