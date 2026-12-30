//! Planning, keys and rewriting of nested Cargo workspace roots (#1636).
use super::nested::{self, Plan, Root};
use super::worktree::{RetainedSource, SyncEntry, SyncSource};
use anyhow::Result;
use protobuf::Message;
use serde_json::{Value, json};
use std::collections::BTreeSet;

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

/// A root that a `path` entry outside it names still runs: one named member is no proof that
/// the checkout root's analysis loads the rest of its workspace. The name only keeps its edits
/// visible to the checkout root's server.
#[test]
fn a_root_a_path_entry_names_still_runs_and_is_named_for_the_root() {
    let revision = checkout()
        .with(
            "Cargo.toml",
            &package("root", "[dependencies]\nalpha = { path = \"two/a\" }\n"),
        )
        .with("two/Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n")
        .with("two/a/Cargo.toml", &package("alpha", ""))
        .with("two/a/src/lib.rs", "pub fn a() {}\n")
        .with("two/b/Cargo.toml", &package("beta", ""))
        .with("two/b/src/lib.rs", "pub fn b() {}\n");
    let plan = plan(&revision);
    let dirs: Vec<&str> = plan.roots.iter().map(|root| root.dir.as_str()).collect();
    assert_eq!(dirs, ["two", "ws"], "{:?}", plan.skipped);
    assert_eq!(
        plan.roots[0].documents,
        ["two/a/src/lib.rs".to_owned(), "two/b/src/lib.rs".to_owned()]
            .into_iter()
            .collect()
    );
    assert_eq!(plan.named_outside, ["two".to_owned()].into_iter().collect());
    assert!(!plan.hidden_from_root("two/b/src/lib.rs"));
    assert!(plan.hidden_from_root("ws/src/lib.rs"));
    assert!(!plan.hidden_from_root("src/main.rs"));
    // An excluded package or an unused shared entry is named too: only the routing changes.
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
    let dirs: Vec<String> = plan_of(&excluded)
        .roots
        .into_iter()
        .map(|root| root.dir)
        .collect();
    assert_eq!(dirs, ["ws"]);
}

fn plan_of(revision: &Revision) -> Plan {
    plan(revision)
}

/// Planning is bounded as a whole: the manifests' proof, the `path` entries and the documents'
/// ancestors all spend one budget, and running out in any of them plans nothing and says why.
#[test]
fn every_planning_stage_is_charged_to_one_budget() {
    let mut revision = checkout();
    for n in 0..4 {
        revision = revision
            .with(
                &format!("r{n}/Cargo.toml"),
                &package(&format!("r{n}"), "[workspace]\n"),
            )
            .with(&format!("r{n}/src/lib.rs"), "pub fn r() {}\n");
        for m in 0..20 {
            revision = revision.with(&format!("r{n}/src/a/b/c/d/e/m{m}.rs"), "fn m() {}\n");
        }
    }
    let dependencies: String = (0..40)
        .map(|n| format!("d{n} = {{ path = \"r{}/x/y/z/w/v/u/t\" }}\n", n % 4))
        .collect();
    revision = revision.with(
        "Cargo.toml",
        &package("root", &format!("[dependencies]\n{dependencies}")),
    );
    let generous = plan(&revision);
    assert_eq!(generous.roots.len(), 5, "{:?}", generous.skipped);
    let mut reasons = BTreeSet::new();
    for limit in (0..20_000).step_by(25) {
        let tight =
            nested::plan(&revision, "rust-analyzer", &["rust"], &json!("salt"), limit).unwrap();
        if let [only] = tight.skipped.as_slice() {
            assert!(tight.roots.is_empty());
            assert_eq!(tight.owner("r0/src/lib.rs"), None);
            reasons.insert(only.reason.clone());
        }
    }
    for stage in [
        "planFailed (bounded_work: reference manifest parsing)",
        "planFailed (bounded_work: nested workspace path dependencies)",
        "planFailed (bounded_work: nested root planning)",
    ] {
        assert!(reasons.contains(stage), "{stage} not reached: {reasons:?}");
    }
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
    // Invalid documentation text is replaced (#2063); invalid text elsewhere is still refused.
    for (documentation, accepted) in [(true, true), (false, false)] {
        let mut index = scip::types::Index::parse_from_bytes(&index(&["src/lib.rs"])).unwrap();
        let mut symbol = scip::types::SymbolInformation::new();
        if documentation {
            symbol.documentation.push("text: \u{fffd}".into());
        } else {
            symbol.symbol = "text: \u{fffd}".into();
        }
        index.documents[0].symbols.push(symbol);
        let valid = index.write_to_bytes().unwrap();
        let mut half = valid.clone();
        let at = half
            .windows(3)
            .position(|window| window == [0xef, 0xbf, 0xbd])
            .unwrap();
        half[at..at + 3].copy_from_slice(&[0xed, 0xb9, 0xb5]);
        let rewritten = nested::rewrite(&half, &root, None);
        assert_eq!(rewritten.is_ok(), accepted);
        if accepted {
            assert_eq!(
                rewritten.unwrap(),
                nested::rewrite(&valid, &root, None).unwrap()
            );
        }
    }
    // The paired sidecar keeps exactly the entries of the documents kept, rewritten the same
    // way, as a resident part's (#1690 B1a).
    let entry = |path: &str| {
        let mut entry = crate::expansions::Entry::bare(path, &"a".repeat(64));
        entry.status = "complete".into();
        entry.source = None;
        entry
    };
    let sidecar = crate::expansions::encode(vec![
        entry("src/lib.rs"),
        entry("src/lib.rs"),
        entry("../src/main.rs"),
        entry("src/other.rs"),
    ]);
    let entries = nested::keep_part(
        &mut crate::expansions::Budget::of(&crate::semantic_batch::BatchLimits::PRODUCTION),
        &nested::PartSidecar::Session(crate::expansions::ValidatedSidecar::assume_validated(
            sidecar,
        )),
        &root,
    )
    .unwrap()
    .entries
    .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "ws/src/lib.rs");
    assert_eq!(entries[0].source, Some(crate::expansions::Part::Resident));
}

#[test]
fn the_cache_returns_only_the_entry_of_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let cache = nested::Cache::new(dir.path());
    assert!(cache.get("s", "k", 1024, 1024).is_none());
    cache.put("s", "k", b"bytes", 3, None).unwrap();
    assert_eq!(
        cache.get("s", "k", 1024, 1024),
        Some(nested::CacheHit {
            bytes: b"bytes".to_vec(),
            documents: 3,
            expansions: nested::PartSidecar::None,
        })
    );
    assert!(cache.get("s", "other", 1024, 1024).is_none());
    assert!(cache.get("s", "k", 2, 1024).is_none());
    // A torn entry is a miss.
    std::fs::write(dir.path().join("nested/s.scip"), b"bytez").unwrap();
    assert!(cache.get("s", "k", 1024, 1024).is_none());
}

fn validated(paths: &[&str]) -> crate::expansions::ValidatedSidecar {
    let entries: Vec<crate::expansions::Entry> = paths
        .iter()
        .map(|path| {
            let mut entry = crate::expansions::Entry::bare(path, &"a".repeat(64));
            entry.status = "complete".into();
            entry.source = None;
            entry
        })
        .collect();
    crate::expansions::ValidatedSidecar::assume_validated(crate::expansions::encode(entries))
}

fn ws_root() -> Root {
    Root {
        dir: "ws".into(),
        key: String::new(),
        documents: ["ws/src/lib.rs".to_owned(), "ws/src/b.rs".to_owned()]
            .into_iter()
            .collect(),
        session: String::new(),
    }
}

/// A session's validated sidecar is cached with its output under one write, and a hit brings
/// it back undecoded; an output stored without one is a `bare` hit, never reported with one
/// (#1690 B1a).
#[test]
fn the_cache_keeps_a_roots_sidecar_apart_from_bare_ones() {
    use sha2::Digest;
    let dir = tempfile::tempdir().unwrap();
    let cache = nested::Cache::new(dir.path());
    let sidecar = validated(&["src/lib.rs"]);
    cache.put("s", "k", b"bytes", 1, Some(&sidecar)).unwrap();
    let hit = cache.get("s", "k", 1024, 1 << 20).unwrap();
    assert_eq!(
        hit.expansions,
        nested::PartSidecar::Cached(sidecar.bytes().to_vec())
    );
    // A torn sidecar is a miss, not a bare hit.
    std::fs::write(dir.path().join("nested/s.rax.json"), b"{}").unwrap();
    assert!(cache.get("s", "k", 1024, 1 << 20).is_none());
    // Stored again without one, the hit is bare.
    cache.put("s", "k", b"bytes", 1, None).unwrap();
    assert_eq!(
        cache.get("s", "k", 1024, 1 << 20).unwrap().expansions,
        nested::PartSidecar::None
    );
    assert!(!dir.path().join("nested/s.rax.json").exists());
    // An entry written before the format was recorded is a miss.
    std::fs::write(
        dir.path().join("nested/s.json"),
        format!(
            r#"{{"key":"k","sha256":"{}","length":5,"documents":1}}"#,
            hex::encode(sha2::Sha256::digest(b"bytes"))
        ),
    )
    .unwrap();
    assert!(cache.get("s", "k", 1024, 1 << 20).is_none());
}

/// A cached sidecar larger than what the run's expansion budget has left is refused before it
/// is read; one that fits is read and brought back undecoded, and refused before it is decoded
/// when its decoded form would not fit (#1690 B2).
#[test]
fn a_cached_sidecar_is_refused_before_it_is_read_or_decoded() {
    let dir = tempfile::tempdir().unwrap();
    let cache = nested::Cache::new(dir.path());
    // Bytes the decoder would refuse: only a refusal before decoding gives a limit for them.
    let stored = crate::expansions::ValidatedSidecar::assume_validated(b"[{{{{}}}}]".to_vec());
    cache.put("s", "k", b"bytes", 1, Some(&stored)).unwrap();
    let length = stored.bytes().len() as u64;
    // Before the read: below the stored length, the file is not opened, so a torn one is not
    // even noticed; at the length, it is read and its tear makes a miss.
    std::fs::write(dir.path().join("nested/s.rax.json"), b"torn").unwrap();
    assert_eq!(
        cache.get("s", "k", 1024, length - 1).unwrap().expansions,
        nested::PartSidecar::OverBudget
    );
    assert!(cache.get("s", "k", 1024, length).is_none());
    let error = nested::keep_part(
        &mut crate::expansions::Budget::of(&crate::semantic_batch::BatchLimits::PRODUCTION),
        &nested::PartSidecar::OverBudget,
        &ws_root(),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "limit_exceeded: extension bytes");
    // Before the decode: read whole, then charged before it is decoded.
    cache.put("s", "k", b"bytes", 1, Some(&stored)).unwrap();
    let hit = cache.get("s", "k", 1024, length).unwrap();
    let mut budget = crate::expansions::Budget {
        bytes: 1 << 20,
        rows: 1000,
        memory: 64,
    };
    let before = budget;
    let error = nested::keep_part(&mut budget, &hit.expansions, &ws_root()).unwrap_err();
    assert_eq!(error.to_string(), "limit_exceeded: extension memory");
    assert_eq!(budget, before);
}

/// The nested accumulator's step (#1690 B2): each part's kept entries hold their live memory
/// from one shared budget, so two parts that each fit alone do not both fit, whether the
/// second is a fresh session or a cache hit, and a refused part keeps and charges nothing.
#[test]
fn parts_that_fit_alone_share_the_runs_memory() {
    let root = ws_root();
    let first = validated(&["src/lib.rs"]);
    let second = validated(&["src/b.rs"]);
    let one = crate::expansions::charge_of(first.bytes()).memory;
    let limits = crate::semantic_batch::BatchLimits::PRODUCTION;
    let fresh = |memory: u64| crate::expansions::Budget {
        memory,
        ..crate::expansions::Budget::of(&limits)
    };
    // Each fits alone.
    for part in [&first, &second] {
        let sidecar = nested::PartSidecar::Session(part.clone());
        assert!(
            nested::keep_part(&mut fresh(one), &sidecar, &root)
                .unwrap()
                .entries
                .is_some()
        );
    }
    let mut shared = fresh(one + one / 2);
    let kept = nested::keep_part(&mut shared, &nested::PartSidecar::Session(first), &root)
        .unwrap()
        .entries
        .unwrap();
    assert_eq!(kept[0].path, "ws/src/lib.rs");
    assert_eq!(kept[0].source, Some(crate::expansions::Part::Resident));
    let left = shared;
    for part in [
        nested::PartSidecar::Session(second.clone()),
        nested::PartSidecar::Cached(second.bytes().to_vec()),
    ] {
        let error = nested::keep_part(&mut shared, &part, &root).unwrap_err();
        assert_eq!(error.to_string(), "limit_exceeded: extension memory");
        assert_eq!(shared, left);
    }
    // A cache hit that fits is charged in full, its entries named `cache`.
    let mut roomy = crate::expansions::Budget::of(&limits);
    let kept = nested::keep_part(
        &mut roomy,
        &nested::PartSidecar::Cached(second.bytes().to_vec()),
        &root,
    )
    .unwrap()
    .entries
    .unwrap();
    assert_eq!(kept[0].source, Some(crate::expansions::Part::Cache));
    assert_eq!(
        roomy.bytes,
        limits.extension_bytes - second.bytes().len() as u64
    );
}

/// The accumulator's acceptance of a part (#1690 B2) commits the part's charge only when it
/// keeps it: a valid session part refused for a document outside its root, or for the
/// artifact bound, leaves the run's budget unchanged, and a kept one is charged its whole
/// sidecar.
#[test]
fn a_refused_part_leaves_the_runs_budget_unchanged() {
    let root = ws_root();
    let part = validated(&["src/lib.rs"]);
    let charge = crate::expansions::charge_of(part.bytes());
    let sidecar = nested::PartSidecar::Session(part);
    let mut budget = crate::expansions::Budget::of(&crate::semantic_batch::BatchLimits::PRODUCTION);
    let before = budget;
    let foreign = index(&["elsewhere/src/lib.rs"]);
    let error =
        nested::accept_part(&mut budget, 0, 1 << 20, &foreign, &sidecar, &root).unwrap_err();
    assert!(error.to_string().contains("outside its root"), "{error:#}");
    assert_eq!(budget, before);
    let own = index(&["ws/src/lib.rs"]);
    let error = nested::accept_part(&mut budget, 10, 10, &own, &sidecar, &root).unwrap_err();
    assert_eq!(error.to_string(), "limit_exceeded: producer artifact bytes");
    assert_eq!(budget, before);
    let kept = nested::accept_part(&mut budget, 0, 1 << 20, &own, &sidecar, &root).unwrap();
    assert_eq!(kept.charge, charge);
    let mut expected = budget;
    expected.refund(charge);
    assert_eq!(expected, before);
}
