//! Package planning, frozen inputs and admitted answers through the ordinary producer path.
//! Hosted cases skip only an absent producer; strict cases require the installed pins.

use crate::{producer_auto::Mcp, real, semantic_batch_support::BatchFixture, support};
use protobuf::Message;
use real::Availability;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};
use tempfile::TempDir;
use trellis::{
    producer::{
        ProducerName, TrustProfile, detect,
        plan::{self, LimitsRequest, PlanRequest},
        profiles::{self, Target},
        worktree,
    },
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

const PRODUCER: &str = "scip-typescript";
type Tree = BTreeMap<String, String>;

fn put(tree: &mut Tree, path: &str, value: impl ToString) {
    tree.insert(path.into(), value.to_string());
}

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn function(name: &str) -> String {
    format!("export function {name}() {{ return 1; }}\n")
}

fn base() -> Tree {
    let mut tree = Tree::new();
    put(
        &mut tree,
        "package.json",
        json!({"name":"root", "version":"1", "workspaces":["a", "b", "a/inner"]}),
    );
    put(&mut tree, "tsconfig.json", json!({"include":["root.ts"]}));
    put(&mut tree, "root.ts", function("root"));
    for name in ["a", "b"] {
        put(
            &mut tree,
            &format!("{name}/package.json"),
            json!({"name":name,"version":"1"}),
        );
        put(
            &mut tree,
            &format!("{name}/tsconfig.json"),
            json!({"include":["."]}),
        );
    }
    put(&mut tree, "a/one.ts", function("who"));
    put(&mut tree, "b/two.ts", function("who"));
    put(
        &mut tree,
        "b/use.ts",
        "import { who } from 'selector';\nexport function call() { return who(); }\n",
    );
    put(
        &mut tree,
        "a/tsconfig.json",
        json!({
            "include":[".", "../b"], "compilerOptions":{"baseUrl":"..","paths":{"selector":["a/one.ts"]}}
        }),
    );
    put(
        &mut tree,
        "b/tsconfig.json",
        json!({
            "include":["."], "compilerOptions":{"baseUrl":"..","paths":{"selector":["b/two.ts"]}}
        }),
    );
    tree
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn native_node() -> PathBuf {
    let environment = real::real_producer_env();
    let path = &environment.iter().find(|(key, _)| key == "PATH").unwrap().1;
    std::env::split_paths(path)
        .map(|dir| dir.join("node"))
        .find(|file| file.is_file())
        .and_then(|file| fs::canonicalize(file).ok())
        .expect("native Node prerequisite for the deterministic process fixture")
}

struct World {
    checkout: support::Checkout,
    scratch: TempDir,
    environment: Vec<(String, String)>,
    exited: PathBuf,
    preslot: PathBuf,
    fake: bool,
}

struct Run {
    reply: Value,
    raw: Option<scip::types::Index>,
    report: Option<Value>,
}

impl World {
    fn new(tree: &Tree, fake: bool, extra: &[(String, String)]) -> Self {
        Self::new_with_bytes(tree, fake, extra, &[])
    }

    fn new_with_bytes(
        tree: &Tree,
        fake: bool,
        extra: &[(String, String)],
        bytes: &[(&str, &[u8])],
    ) -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("pp-")
            .tempdir_in("/tmp")
            .unwrap();
        let exited = scratch.path().join("exit.sock");
        let preslot = scratch.path().join("plan.sock");
        fs::write(&preslot, []).unwrap();
        let mut environment = real::real_producer_env();
        let mut daemon = vec![
            (
                "TRELLIS_TEST_PRODUCER_EXITED_SOCKET".into(),
                exited.display().to_string(),
            ),
            (
                "TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET".into(),
                preslot.display().to_string(),
            ),
        ];
        if fake {
            let bin = support::fake_npm_install(scratch.path(), PRODUCER, "0.4.0");
            // Keep verification real: a native Node executable, a manifest-verified launcher,
            // and Target::Real(ScipTypescript). Only exec's process seam is substituted.
            fs::remove_file(bin.join("node")).unwrap();
            std::os::unix::fs::symlink(native_node(), bin.join("node")).unwrap();
            environment.retain(|(key, _)| key != "PATH");
            environment.push(("PATH".into(), format!("{}:/usr/bin:/bin", bin.display())));
            daemon.extend([
                (
                    "TRELLIS_TEST_PACKAGE_PROCESS".into(),
                    repo()
                        .join("tests/fixtures/scip-typescript-packages/process-stub.cjs")
                        .display()
                        .to_string(),
                ),
                (
                    "TRELLIS_TEST_PACKAGE_PROCESS_MODE".into(),
                    scratch.path().join("mode.json").display().to_string(),
                ),
            ]);
        }
        daemon.extend_from_slice(extra);
        let checkout = support::start_checkout(
            |root| {
                fs::create_dir(root.join(".git")).unwrap();
                for (path, text) in tree {
                    write(root, path, text);
                }
                for (path, bytes) in bytes {
                    write(root, path, bytes);
                }
            },
            &daemon,
        );
        Self {
            checkout,
            scratch,
            environment,
            exited,
            preslot,
            fake,
        }
    }

    fn command(&self, verb: &str, extra: &[&str]) -> Command {
        let mut command = self.checkout.cli();
        command
            .envs(self.environment.clone())
            .args(["producer", verb, "--workspace"])
            .arg(&self.checkout.root);
        if verb != "status" {
            command.args(["--producer", PRODUCER]);
        }
        command.args(extra);
        command
    }

    fn plan(&self, trust: &str, extra: &[&str]) -> Value {
        let args = [&["--trust", trust][..], extra].concat();
        let output = self.command("plan", &args).output().unwrap();
        crate::child::cli_json(&output, "package plan")
    }

    fn status(&self, run: Option<&str>) -> Value {
        let args = run.map(|id| vec!["--run", id]).unwrap_or_default();
        crate::child::cli_json(
            &self.command("status", &args).output().unwrap(),
            "package status",
        )
    }

    fn store(&self) -> Store {
        trellis::testing::retry_admission(|| {
            let roots = TopologyRoots::isolated_for_tests(
                support::cache_dir(&self.checkout.home),
                support::data_dir(&self.checkout.home),
            );
            let identity =
                WorkspaceIdentity::discover(Some(&self.checkout.root), &self.checkout.root)?;
            Store::open(roots, identity)
        })
    }

    fn db(&self) -> Connection {
        Connection::open_with_flags(
            crate::producer_pickup::index_db(&self.checkout),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    fn revision(&self) -> String {
        let pin = self.store().index_baseline().unwrap();
        format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision)
    }

    fn declared_environment(&self) -> detect::Environment {
        let mut environment =
            serde_json::to_value(detect::Environment::from_process().unwrap()).unwrap();
        for (key, value) in &self.environment {
            environment[key.as_str()] = json!(value);
        }
        environment["HOME"] = json!(self.checkout.home);
        serde_json::from_value(environment).unwrap()
    }

    fn prepared(&self, trust: TrustProfile) -> plan::Prepared {
        plan::prepare(
            &self.store(),
            &PlanRequest {
                version: 1,
                producer: PRODUCER.into(),
                trust_profile: trust,
                limits: LimitsRequest {
                    timeout_secs: 1800,
                    memory_mib: 8192,
                },
                executable: None,
                environment: self.declared_environment(),
                settings: Default::default(),
            },
            None,
        )
        .unwrap()
    }

    fn mode(&self, extra: Value) {
        assert!(self.fake);
        let fixture = BatchFixture::from_published(
            &crate::producer_pickup::index_db(&self.checkout),
            &self.checkout.root,
        )
        .reference(PRODUCER);
        let mut docs = fixture.paths("typescript");
        let source = fs::read_to_string(self.checkout.root.join("root.ts")).unwrap_or_default();
        if source.contains("export function caller") {
            use crate::semantic_batch_support::DocSpec;
            let root = "scip-typescript npm root 1 root().";
            let caller = "scip-typescript npm root 1 caller().";
            docs.retain(|doc| doc.path != "root.ts");
            docs.push(
                DocSpec::new("root.ts")
                    .occurrence(&[0, 16, 20], &[], root, 1)
                    .symbol(root, 17, &[])
                    .occurrence(&[1, 16, 22], &[], caller, 1)
                    .symbol(caller, 17, &[])
                    .occurrence(&[1, 34, 38], &[], root, 0),
            );
        }
        let mut index =
            scip::types::Index::parse_from_bytes(&fixture.scip_bytes("typescript", &docs)).unwrap();
        index.metadata.as_mut().unwrap().project_root.clear();
        let mut value = json!({
            "artifact": hex::encode(index.write_to_bytes().unwrap()),
            "dump": self.scratch.path().join("dump.json"),
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        fs::write(self.scratch.path().join("mode.json"), value.to_string()).unwrap();
    }

    fn wait_hook(path: &Path) {
        trellis::testing::wait_until("package run reached its hook", || {
            path.with_extension("ready").is_file()
        });
    }

    fn release(path: &Path) {
        UnixStream::connect(path).unwrap();
    }

    fn run_hash(&self, trust: &str, hash: &str, accepted: impl FnOnce()) -> Run {
        self.run_hash_options(trust, &[], hash, accepted)
    }

    fn run_hash_options(
        &self,
        trust: &str,
        extra: &[&str],
        hash: &str,
        accepted: impl FnOnce(),
    ) -> Run {
        let args = [&["--trust", trust, "--plan-sha256", hash][..], extra].concat();
        let child = self
            .command("run", &args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // PRESLOT is after full-plan comparison and freezes the Prepared bytes. Most cases
        // have no such hook; C19 explicitly arms it.
        accepted();
        Self::wait_hook(&self.exited);
        let runs = support::state_dir(&self.checkout).join("runs");
        let dir = fs::read_dir(runs)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|dir| {
                let value: Value =
                    serde_json::from_slice(&fs::read(dir.join("run.json")).unwrap()).unwrap();
                value["state"] == "running"
            })
            .expect("the held run's ordinary record");
        let raw = fs::read(dir.join("out/index.scip"))
            .ok()
            .and_then(|bytes| scip::types::Index::parse_from_bytes(&bytes).ok());
        let report = fs::read(dir.join("out/package-projects-report.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self::release(&self.exited);
        let output = child.wait_with_output().unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "run did not return JSON: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        assert_eq!(output.status.success(), reply["state"] == "done", "{reply}");
        for path in [&self.exited, &self.exited.with_extension("ready")] {
            fs::remove_file(path).unwrap();
        }
        Run { reply, raw, report }
    }

    fn run(&self, trust: &str) -> Run {
        let plan = self.plan(trust, &[]);
        self.run_hash(trust, plan["planSha256"].as_str().unwrap(), || {})
    }

    fn imported(&self, trust: &str) -> Run {
        let run = self.run(trust);
        assert_eq!(run.reply["outcome"], "imported", "{}", run.reply);
        let id = run.reply["runId"].as_str().unwrap();
        let record = self.status(Some(id));
        assert_eq!(
            record["run"]["packageProjects"],
            run.reply["packageProjects"]
        );
        assert_eq!(record["run"]["coverage"], run.reply["coverage"]);
        assert!(
            run.raw
                .as_ref()
                .is_some_and(|index| !index.documents.is_empty())
        );
        run
    }

    fn covered(&self) -> Vec<String> {
        let db = self.db();
        let mut query = db
            .prepare(
                "SELECT path FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2
             AND selected=1 AND state IN ('complete','partial') ORDER BY path",
            )
            .unwrap();
        query
            .query_map(params![self.revision(), PRODUCER], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    fn binding(&self, path: &str, name: &str) -> (String, Option<String>) {
        let source = fs::read_to_string(self.checkout.root.join(path)).unwrap();
        let start = source.rfind(name).unwrap() as i64;
        let db = self.db();
        let mut query = db
            .prepare(
                "SELECT b.resolution,b.declared_internal_path FROM semantic_call_bindings b
             JOIN semantic_coverage c USING(payload_id)
             WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.selected=1
             AND c.path=?3 AND b.join_start=?4 AND b.join_status='exact'",
            )
            .unwrap();
        let rows = query
            .query_map(params![self.revision(), PRODUCER, path, start], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 1, "live admitted call {path}:{name}: {rows:?}");
        rows[0].clone()
    }

    fn mcp(&self) -> Mcp {
        Mcp::handshake(Mcp::start_in(
            &self.checkout,
            &[],
            self.checkout.temp.path().join("mcp.stderr"),
        ))
    }

    fn selected(&self) -> (String, Value) {
        let (sha, bytes): (String, Vec<u8>) = self.db().query_row(
            "SELECT b.descriptor_sha256,b.descriptor_bytes FROM semantic_revision_raw_selections s
             JOIN semantic_raw_batches b USING(batch_id)
             WHERE s.revision_id=?1 AND s.producer_id=?2",
            params![self.revision(), PRODUCER], |row| Ok((row.get(0)?,row.get(1)?))).unwrap();
        (sha, serde_json::from_slice(&bytes).unwrap())
    }
}

fn real_world(tree: &Tree, availability: Availability) -> Option<World> {
    real_world_extra(tree, availability, &[])
}

fn real_world_extra(
    tree: &Tree,
    availability: Availability,
    extra: &[(String, String)],
) -> Option<World> {
    real_world_bytes(tree, availability, extra, &[])
}

fn real_world_bytes(
    tree: &Tree,
    availability: Availability,
    extra: &[(String, String)],
    bytes: &[(&str, &[u8])],
) -> Option<World> {
    // Resolve before assigning the fixture HOME. Wrong versions, unverifiable installs and
    // absent runtime prerequisites fail even the hosted case.
    let mut environment = detect::Environment::from_process().unwrap();
    environment.path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .unwrap()
        .1;
    let declared = detect::Declared::new(&environment).unwrap();
    let target = Target::Real(ProducerName::ScipTypescript);
    let resolution =
        match detect::resolve_base(target, &target.pin().unwrap(), &declared, None, None) {
            Ok(resolution) => resolution,
            Err(error)
                if error.1 == detect::UnavailableKind::Missing
                    && availability == Availability::SkipIfUnavailable =>
            {
                println!("SKIP producer_unavailable: {error}");
                return None;
            }
            Err(error) => panic!("required installed producer: {error}"),
        };
    assert_eq!(resolution.verification.observed, "0.4.0");
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(&resolution.node.as_ref().unwrap().path)
        .args(["-e", "const r=require('node:module').createRequire(process.argv[1]);process.stdout.write(r('typescript').version)"])
        .arg(&resolution.launcher)
        .env_clear().envs(real::real_producer_env()).env("HOME",home.path())
        .current_dir(home.path()).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "5.9.3");
    Some(World::new_with_bytes(tree, false, extra, bytes))
}

fn paths(run: &Run) -> Vec<String> {
    run.raw
        .as_ref()
        .unwrap()
        .documents
        .iter()
        .map(|doc| doc.relative_path.clone())
        .collect()
}

fn unique_packages(run: &Run, members: &[&str]) {
    let paths = paths(run);
    let package: Vec<_> = paths
        .iter()
        .filter(|path| {
            members
                .iter()
                .any(|member| path.starts_with(&format!("{member}/")))
        })
        .collect();
    assert_eq!(
        package.len(),
        package.iter().collect::<BTreeSet<_>>().len(),
        "{paths:?}"
    );
}

fn section(mcp: &mut Mcp, target: &str, aspect: &str) -> Value {
    let answer = crate::producer_auto::explored(mcp, &json!(target), aspect);
    let section = answer["data"]["sections"][0].clone();
    assert!(
        section["rows"].is_array(),
        "live {target} {aspect}: {answer}"
    );
    section
}

fn unproven_incoming(section: &Value, path: &str) {
    let calls: Vec<_> = section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == "incoming_call" && row.to_string().contains(path))
        .collect();
    assert_eq!(calls.len(), 1, "{section}");
    assert_eq!(calls[0]["row"]["bindingMatch"], "noTarget", "{section}");
    let complete = &section["meta"]["native"]["incoming"]["completeness"];
    assert!(
        ["listed", "gaps"].contains(&complete["status"].as_str().unwrap()),
        "{section}"
    );
    assert!(complete["unprovenSites"].as_u64().unwrap() > 0, "{section}");
}

macro_rules! real_case {
    ($hosted:ident, $strict:ident, $body:ident) => {
        #[test]
        fn $hosted() { $body(Availability::SkipIfUnavailable); }
        #[test]
        #[ignore = "strict real-producer evidence: requires scip-typescript 0.4.0 / TypeScript 5.9.3"]
        fn $strict() { assert!($body(Availability::Required).is_some()); }
    };
}

fn owner_targets(availability: Availability) -> Option<()> {
    for reverse in [false, true] {
        let mut tree = base();
        put(
            &mut tree,
            "a/inner/package.json",
            json!({"name":"inner","version":"1"}),
        );
        put(&mut tree, "a/inner/tsconfig.json", json!({"include":["."]}));
        put(&mut tree, "a/inner/nested.ts", function("nested"));
        put(
            &mut tree,
            "b/tsconfig.lib.json",
            json!({"include":["two.ts","use.ts"], "compilerOptions":{
                "baseUrl":"..","paths":{"selector":["b/two.ts"]}}}),
        );
        put(
            &mut tree,
            "b/tsconfig.json",
            json!({
                "include":["."], "references":[{"path":"./tsconfig.lib.json"}],
                "compilerOptions":{"baseUrl":"..","paths":{"selector":["b/two.ts"]}}
            }),
        );
        if reverse {
            tree = tree
                .into_iter()
                .map(|(path, text)| {
                    (
                        path.replacen("a/", "c/", 1),
                        text.replace("\"a\"", "\"c\"").replace("a/", "c/"),
                    )
                })
                .collect();
        }
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        unique_packages(&run, &["a", "b", "c"]);
        let covered = world.covered();
        let outer = if reverse { "c" } else { "a" };
        for path in [
            "root.ts".to_owned(),
            format!("{outer}/one.ts"),
            format!("{outer}/inner/nested.ts"),
            "b/two.ts".into(),
            "b/use.ts".into(),
        ] {
            assert_eq!(
                covered.iter().filter(|selected| *selected == &path).count(),
                1,
                "{path}: {covered:?}; {}",
                run.reply
            );
        }
        assert_eq!(
            world.binding("b/use.ts", "who"),
            ("resolved".into(), Some("b/two.ts".into()))
        );
    }
    Some(())
}
real_case!(
    c01_owner_targets_and_unique_documents,
    c01_owner_targets_and_unique_documents_strict,
    owner_targets
);

fn unusable_member(availability: Availability) -> Option<()> {
    for config in [None, Some("{"), Some(r#"{"extends":"not-installed"}"#)] {
        let mut tree = base();
        if let Some(config) = config {
            put(&mut tree, "b/tsconfig.json", config);
        } else {
            tree.remove("b/tsconfig.json");
        }
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        assert!(
            !paths(&run).iter().any(|path| path.starts_with("b/")),
            "{}",
            run.reply
        );
        assert!(!world.covered().iter().any(|path| path.starts_with("b/")));
        assert!(world.covered().contains(&"a/one.ts".into()));
    }
    let mut tree = base();
    put(&mut tree, "b/package.json", "{");
    put(&mut tree, "b/tsconfig.json", "{");
    let world = real_world(&tree, availability)?;
    let run = world.imported("restricted");
    assert!(!paths(&run).iter().any(|path| path.starts_with("b/")));
    Some(())
}
real_case!(
    c02_unusable_member_retains_ownership,
    c02_unusable_member_retains_ownership_strict,
    unusable_member
);

fn over_cap_inputs_refusal(availability: Availability) -> Option<()> {
    use trellis::skipped_config::{CONFIG_INPUT_MAX_BYTES, DIAGNOSTIC_CODE};
    let padding = " ".repeat(usize::try_from(CONFIG_INPUT_MAX_BYTES).unwrap());
    for input in ["b/tsconfig.json", "b/package.json"] {
        let mut tree = base();
        put(
            &mut tree,
            "root.ts",
            "export function root() { return 1; }\nexport function caller() { return root(); }\n",
        );
        let contents = tree[input].clone();
        put(&mut tree, input, format!("{contents}{padding}"));
        let world = real_world(&tree, availability)?;
        assert!(
            fs::metadata(world.checkout.root.join(input)).unwrap().len() > CONFIG_INPUT_MAX_BYTES
        );
        let mut prepared = world.prepared(TrustProfile::Restricted);
        assert!(
            prepared
                .basis
                .inputs
                .config
                .iter()
                .chain(&prepared.basis.inputs.dependencies)
                .any(|file| file.path == input),
            "the real over-cap input is captured, not absent"
        );
        let captured = world.store().status().unwrap();
        let unread: Vec<_> = captured
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == DIAGNOSTIC_CODE)
            .collect();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].path.as_deref(), Some(input));
        assert!(unread[0].message.contains("was not read"));

        // Publish real stock root evidence through ordinary pickup on this same captured tree.
        // The controlled worktree cannot run with the unread input; stock can read the live
        // checkout, whose authored root needs no generated files and emits only root.ts.
        assert!(prepared.package_projects.take().is_some());
        assert!(
            worktree::layout(&prepared.basis.inputs, &prepared.rules)
                .generated
                .is_empty()
        );
        let dir = world.scratch.path().join("stock-control");
        for name in ["out", "home", "tmp"] {
            fs::create_dir_all(dir.join(name)).unwrap();
        }
        let stock = prepared.build(&world.store(), None, dir.to_str().unwrap());
        assert!(!stock["command"]["argv"].to_string().contains("driver.cjs"));
        let argv: Vec<_> = stock["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        let environment: BTreeMap<String, String> =
            serde_json::from_value(stock["command"]["env"].clone()).unwrap();
        let output = Command::new(argv[0])
            .args(&argv[1..])
            .current_dir(&world.checkout.root)
            .env_clear()
            .envs(environment)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stock control failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let artifact = dir.join("out/index.scip");
        let index = scip::types::Index::parse_from_bytes(&fs::read(&artifact).unwrap()).unwrap();
        assert_eq!(
            index
                .documents
                .iter()
                .map(|document| document.relative_path.as_str())
                .collect::<Vec<_>>(),
            ["root.ts"]
        );
        let output = world
            .command("pickup", &["--artifact", artifact.to_str().unwrap()])
            .output()
            .unwrap();
        let pickup = crate::child::cli_json(&output, "stock root pickup");
        assert_eq!(pickup["state"], "done", "{pickup}");
        assert!(pickup["requestId"].is_string());
        assert!(pickup["publishedRevision"].is_object());
        assert_eq!(world.covered(), ["root.ts"]);
        let selected = world.selected();
        let head = world.status(None)["head"].clone();
        let coverage = producer_coverage(&world);
        let binding = world.binding("root.ts", "root");
        assert_eq!(binding, ("resolved".into(), Some("root.ts".into())));
        let mut mcp = world.mcp();
        let answer = section(&mut mcp, "root.ts::root", "callers");
        assert_eq!(
            answer["meta"]["native"]["incoming"]["completeness"]["boundSites"], 1,
            "{answer}"
        );
        assert!(records(&world).is_empty(), "pickup is not a producer run");

        let planned = world.plan("restricted", &[]);
        assert_eq!(
            planned["inputs"]["packageProjects"]["table"]["candidates"],
            json!(["a"])
        );
        let output = world
            .command(
                "run",
                &[
                    "--trust",
                    "restricted",
                    "--plan-sha256",
                    planned["planSha256"].as_str().unwrap(),
                ],
            )
            .output()
            .unwrap();
        assert!(!output.status.success());
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        let expected = format!(
            "capture_unavailable: config input {input} is over the config input cap and was not read"
        );
        assert_eq!(reply["state"], "failed", "{reply}");
        assert_eq!(reply["errorCode"], expected);
        assert!(reply["diagnostics"].is_null());
        assert!(reply["import"].is_null());
        assert!(
            !world.exited.with_extension("ready").exists(),
            "no producer started"
        );
        let status = world.status(Some(reply["runId"].as_str().unwrap()));
        assert_eq!(status["run"]["state"], "failed");
        assert_eq!(status["run"]["errorCode"], expected);
        assert!(status["run"]["process"].is_null());
        assert!(status["run"]["diagnostics"].is_null());
        assert_eq!(world.selected(), selected);
        assert_eq!(world.status(None)["head"], head);
        assert_eq!(producer_coverage(&world), coverage);
        assert_eq!(world.binding("root.ts", "root"), binding);
        assert_eq!(section(&mut mcp, "root.ts::root", "callers"), answer);
    }
    Some(())
}
real_case!(
    prime01_over_cap_inputs_refusal_preserves_published_evidence,
    prime01_over_cap_inputs_refusal_preserves_published_evidence_strict,
    over_cap_inputs_refusal
);

fn package_emission_and_identity_compatibility(availability: Availability) -> Option<()> {
    let mut tree = base();
    put(
        &mut tree,
        "b/tsconfig.json",
        json!({
            "compilerOptions":{"module":"esnext","moduleResolution":"bundler","allowJs":true,"jsx":"preserve",
                "baseUrl":"..","paths":{"selector":["b/two.ts"]}},
            "include":[".","package.json","tsconfig.json","view.jsx"]
        }),
    );
    put(
        &mut tree,
        "b/view.jsx",
        "import { who } from './two';\nexport const view = <div>{who()}</div>;\n",
    );
    let world = real_world(&tree, availability)?;
    let run = world.imported("restricted");
    assert_eq!(
        world.binding("b/use.ts", "who"),
        ("resolved".into(), Some("b/two.ts".into()))
    );
    assert_eq!(
        world.covered(),
        vec!["a/one.ts", "b/two.ts", "b/use.ts", "b/view.jsx", "root.ts"]
    );
    assert_eq!(
        world.binding("b/view.jsx", "who"),
        ("resolved".into(), Some("b/two.ts".into()))
    );
    assert!(!paths(&run).iter().any(|path| path.ends_with(".json")));
    assert_eq!(
        run.reply["packageProjects"]["ran"],
        json!([["a", 1], ["b", 3]])
    );

    // A Latin-1 byte survives capture exactly; Node accepts a replacement character but Rust
    // cannot read the manifest. Only b is skipped, with healthy authored and a evidence admitted.
    let latin1 = b"{\"name\":\"legacy\",\"version\":\"2.0.0\",\"author\":\"Jos\xe9\"}";
    let world = real_world_bytes(&base(), availability, &[], &[("b/package.json", latin1)])?;
    let run = world.imported("restricted");
    assert_eq!(world.covered(), vec!["a/one.ts", "root.ts"]);
    assert_eq!(
        run.reply["packageProjects"]["skipTotals"],
        json!({"config":1})
    );
    assert_eq!(run.reply["packageProjects"]["skipped"][0]["path"], "b");
    assert!(!paths(&run).iter().any(|path| path.starts_with("b/")));
    Some(())
}
real_case!(
    b01_b02_emission_and_manifest_compatibility,
    b01_b02_emission_and_manifest_compatibility_strict,
    package_emission_and_identity_compatibility
);

/// #2060: the callers of a function used in a `.jsx` file, for each way a run gets its config.
fn jsx_callers(availability: Availability) -> Option<()> {
    let options = |more: Value| {
        let mut options = json!({"module":"esnext","moduleResolution":"bundler"});
        let more = more.as_object().unwrap().clone();
        options.as_object_mut().unwrap().extend(more);
        json!({"compilerOptions":options,"include":["."]})
    };
    let allowed = || options(json!({"allowJs":true}));
    for (name, folder, configs, evidence) in [
        ("generated", "", vec![], true),
        ("authored", "", vec![("tsconfig.json", allowed())], true),
        (
            "authored without allowJs",
            "",
            vec![("tsconfig.json", options(json!({})))],
            false,
        ),
        (
            "package",
            "a/",
            vec![
                ("tsconfig.json", json!({"files":["root.ts"]})),
                ("a/tsconfig.json", allowed()),
            ],
            true,
        ),
    ] {
        let mut tree = Tree::new();
        let manifest = json!({"name":"root","version":"1","workspaces":["a"]});
        put(&mut tree, "package.json", manifest);
        put(&mut tree, "root.ts", function("root"));
        put(
            &mut tree,
            "a/package.json",
            json!({"name":"a","version":"1"}),
        );
        let (track, view) = (format!("{folder}track.ts"), format!("{folder}view.jsx"));
        put(&mut tree, &track, function("track"));
        put(
            &mut tree,
            &view,
            "import { track } from './track';\nexport function View() { return <b>{track()}</b>; }\n",
        );
        for (path, config) in configs {
            put(&mut tree, path, config);
        }
        let world = real_world(&tree, availability)?;
        world.imported("restricted");
        assert_eq!(world.covered().contains(&view), evidence, "{name}");
        let section = section(&mut world.mcp(), &format!("{track}::track"), "callers");
        if !evidence {
            unproven_incoming(&section, &view);
            continue;
        }
        assert_eq!(
            world.binding(&view, "track"),
            ("resolved".into(), Some(track)),
            "{name}"
        );
        let complete = &section["meta"]["native"]["incoming"]["completeness"];
        assert_eq!(complete["status"], "complete", "{name}: {section}");
        assert_eq!(complete["boundSites"], 1, "{name}: {section}");
    }
    Some(())
}
real_case!(
    jsx_callers_with_every_config,
    jsx_callers_with_every_config_strict,
    jsx_callers
);

fn reference_targets(availability: Availability) -> Option<()> {
    let mut tree = base();
    tree.remove("b/tsconfig.json");
    put(
        &mut tree,
        "a/tsconfig.json",
        json!({"include":[],
        "references":[{"path":"./src"},{"path":"./test"},{"path":"../b"}]}),
    );
    for dir in ["src", "test"] {
        put(&mut tree, &format!("a/{dir}/index.ts"), function("who"));
        put(
            &mut tree,
            &format!("a/{dir}/use.ts"),
            "import { who } from './index';\nexport function use() { return who(); }\n",
        );
        put(
            &mut tree,
            &format!("a/{dir}/tsconfig.json"),
            json!({"include":["."],
            "references":[{"path":"../tsconfig.shared.json"},{"path":"../tsconfig.json"}]}),
        );
    }
    put(
        &mut tree,
        "a/tsconfig.shared.json",
        json!({"include":["one.ts"]}),
    );
    let world = real_world(&tree, availability)?;
    let run = world.imported("restricted");
    unique_packages(&run, &["a"]);
    assert_eq!(run.reply["packageProjects"]["configs"], 4);
    for dir in ["src", "test"] {
        let path = format!("a/{dir}/use.ts");
        assert_eq!(
            world.binding(&path, "who"),
            ("resolved".into(), Some(format!("a/{dir}/index.ts")))
        );
        let raw = run
            .raw
            .as_ref()
            .unwrap()
            .documents
            .iter()
            .find(|doc| doc.relative_path == path)
            .unwrap();
        assert!(
            raw.occurrences
                .iter()
                .any(|occ| occ.symbol.contains(" npm a 1 "))
        );
    }
    for reference in ["../foreign", "../../outside", "./tsconfig.missing.json"] {
        let mut tree = base();
        put(
            &mut tree,
            "a/tsconfig.json",
            json!({"references":[{"path":reference}]}),
        );
        put(&mut tree, "foreign/tsconfig.json", "{}");
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        assert_eq!(run.reply["packageProjects"]["skipTotals"]["reference"], 1);
        assert!(!paths(&run).iter().any(|path| path.starts_with("a/")));
    }
    Some(())
}
real_case!(
    c03_references_keep_checkout_root_and_targets,
    c03_references_keep_checkout_root_and_targets_strict,
    reference_targets
);

fn jsx_caches(availability: Availability) -> Option<()> {
    for (reverse, root_reads) in [(false, false), (true, false), (false, true)] {
        let mut tree = base();
        put(
            &mut tree,
            "jsx.d.ts",
            "declare module 'one/jsx-runtime' { export function jsx(): any; export namespace JSX { interface IntrinsicElements { a: any } } }\n\
             declare module 'two/jsx-runtime' { export function jsx(): any; export namespace JSX { interface IntrinsicElements { a: any } } }\n",
        );
        tree.remove("b/use.ts");
        put(
            &mut tree,
            "b/v.tsx",
            "import { who } from './two';\nexport function call() { return who(); }\nexport const v = <a>{call()}</a>;\n",
        );
        put(
            &mut tree,
            "a/read.ts",
            "import { v } from '../b/v';\nexport const read = v;\n",
        );
        for (name, jsx) in [("a", "one"), ("b", "two")] {
            put(
                &mut tree,
                &format!("{name}/tsconfig.json"),
                json!({
                    "include":[".", "../jsx.d.ts"], "compilerOptions":{
                        "jsx":"react-jsx", "jsxImportSource":jsx, "module":"esnext", "moduleResolution":"bundler"}
                }),
            );
        }
        if root_reads {
            put(
                &mut tree,
                "root.ts",
                "import { v } from './b/v';\nexport const root = v;\n",
            );
            put(
                &mut tree,
                "tsconfig.json",
                json!({"include":["root.ts","jsx.d.ts"],
                "compilerOptions":{"jsx":"react-jsx","jsxImportSource":"one","module":"esnext","moduleResolution":"bundler"}}),
            );
        }
        if reverse {
            tree = tree
                .into_iter()
                .map(|(path, text)| {
                    (
                        path.replacen("a/", "c/", 1),
                        text.replace("\"a\"", "\"c\"").replace("a/", "c/"),
                    )
                })
                .collect();
        }
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        let docs: Vec<_> = run
            .raw
            .as_ref()
            .unwrap()
            .documents
            .iter()
            .filter(|doc| doc.relative_path == "b/v.tsx")
            .collect();
        assert!(!docs.is_empty());
        assert!(docs.iter().all(|doc| doc.occurrences.len() >= 6));
        assert!(world.covered().contains(&"b/v.tsx".into()));
        assert_eq!(
            world.binding("b/v.tsx", "who"),
            ("resolved".into(), Some("b/two.ts".into()))
        );
    }
    Some(())
}
real_case!(
    c04_jsx_caches_are_project_isolated,
    c04_jsx_caches_are_project_isolated_strict,
    jsx_caches
);

fn stock(world: &World) -> scip::types::Index {
    let prepared = world.prepared(TrustProfile::Restricted);
    let dir = tempfile::Builder::new()
        .prefix("stock-")
        .tempdir_in(world.scratch.path())
        .unwrap();
    let store = world.store();
    store
        .with_native_reader(store.index_baseline().unwrap(), |reader| {
            worktree::materialize(reader, &prepared.rules, dir.path(), &AtomicBool::new(false))
        })
        .unwrap();
    for name in ["out", "home", "tmp", "logs"] {
        fs::create_dir(dir.path().join(name)).unwrap();
    }
    let spec = profiles::command(
        &prepared.row,
        &prepared.resolution,
        &prepared.declared,
        None,
        &prepared.pin,
        &prepared.rules,
        dir.path().to_str().unwrap(),
        prepared.limits.memory_mib,
    );
    let output = Command::new(&spec.argv[0])
        .args(&spec.argv[1..])
        .env_clear()
        .envs(&spec.env)
        .current_dir(dir.path().join("worktree"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stock failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    scip::types::Index::parse_from_bytes(&fs::read(dir.path().join("out/index.scip")).unwrap())
        .unwrap()
}

fn authored_bytes(availability: Availability) -> Option<()> {
    let mut tree = base();
    put(&mut tree, "common.ts", function("common"));
    put(
        &mut tree,
        "tsconfig.json",
        json!({"files":[],
        "references":[{"path":"./tsconfig.first.json"},{"path":"./tsconfig.second.json"}]}),
    );
    for dir in ["first", "second"] {
        put(
            &mut tree,
            &format!("tsconfig.{dir}.json"),
            json!({"include":["common.ts"]}),
        );
    }
    let world = real_world(&tree, availability)?;
    let stock = stock(&world);
    let duplicate_count = stock
        .documents
        .iter()
        .filter(|doc| doc.relative_path == "common.ts")
        .count();
    assert_eq!(
        duplicate_count, 2,
        "the stock duplicate witness must execute"
    );
    let run = world.imported("restricted");
    let actual = &run.raw.as_ref().unwrap().documents;
    assert!(actual.len() > stock.documents.len());
    for (got, expected) in actual.iter().zip(&stock.documents) {
        assert_eq!(
            got.write_to_bytes().unwrap(),
            expected.write_to_bytes().unwrap()
        );
    }
    assert_eq!(
        world
            .covered()
            .iter()
            .filter(|path| *path == "common.ts")
            .count(),
        1
    );
    Some(())
}
real_case!(
    c05_authored_documents_match_stock_bytes_and_order,
    c05_authored_documents_match_stock_bytes_and_order_strict,
    authored_bytes
);

fn late_overlay(availability: Availability) -> Option<()> {
    let mut tree = base();
    put(
        &mut tree,
        "root.ts",
        "import { who } from 'selector';\nexport function root() { return who(); }\n",
    );
    put(&mut tree, "fallback.ts", function("who"));
    put(
        &mut tree,
        "tsconfig.json",
        json!({"include":["root.ts","fallback.ts"],"compilerOptions":{
        "module":"commonjs","moduleResolution":"node10","resolveJsonModule":true,
        "paths":{"selector":["./node_modules/preset/tsconfig.json", "./fallback.ts"]}}}),
    );
    put(
        &mut tree,
        "a/tsconfig.json",
        json!({"extends":"preset","include":["."]}),
    );
    put(
        &mut tree,
        "node_modules/preset/tsconfig.json",
        json!({"compilerOptions":{"target":"es2022"}}),
    );
    let world = real_world(&tree, availability)?;
    let stock = stock(&world);
    assert!(stock.documents.iter().any(|document| {
        document.relative_path == "fallback.ts"
            && document.occurrences.iter().any(|occurrence| {
                occurrence.symbol_roles & 1 != 0 && occurrence.symbol.ends_with("who().")
            })
    }));
    let run = world.imported("restricted");
    assert!(run.raw.as_ref().unwrap().documents.len() >= stock.documents.len());
    for (got, expected) in run
        .raw
        .as_ref()
        .unwrap()
        .documents
        .iter()
        .zip(stock.documents)
    {
        assert_eq!(
            got.write_to_bytes().unwrap(),
            expected.write_to_bytes().unwrap()
        );
    }
    assert_eq!(
        world.binding("root.ts", "who"),
        ("resolved".into(), Some("fallback.ts".into()))
    );
    Some(())
}
real_case!(
    c06_package_overlay_cannot_retarget_authored_calls,
    c06_package_overlay_cannot_retarget_authored_calls_strict,
    late_overlay
);

fn authored_outcomes(availability: Availability) -> Option<()> {
    for (empty, invalid_child) in [(false, false), (false, true), (true, true), (true, false)] {
        let mut tree = base();
        let mut root = json!({"include":if empty {json!([])} else {json!(["root.ts"])}});
        if invalid_child {
            root["references"] = json!([{"path":"./child"}]);
            put(&mut tree, "child/captured.ts", "export {};\n");
            put(
                &mut tree,
                "child/tsconfig.json",
                json!({"include":["captured.ts"],"compilerOptions":{"module":"not-a-module"}}),
            );
        }
        put(&mut tree, "tsconfig.json", root);
        let world = real_world(&tree, availability)?;
        let run = world.run("restricted");
        if empty && invalid_child {
            assert_eq!(run.reply["state"], "failed", "{}", run.reply);
            assert!(world.covered().is_empty());
            let report = run
                .report
                .as_ref()
                .expect("completed invalid authored phase");
            assert_eq!(report["authored"], "invalid");
            assert_eq!(report["tried"], 0);
        } else {
            assert_eq!(run.reply["outcome"], "imported", "{}", run.reply);
            assert!(world.covered().contains(&"b/use.ts".into()));
            assert_eq!(
                run.reply["packageProjects"]["authored"],
                if empty { "empty" } else { "documents" }
            );
        }
    }
    let mut tree = base();
    put(
        &mut tree,
        "tsconfig.json",
        json!({"compilerOptions":{"module":"invalid"},"include":["root.ts"]}),
    );
    let world = real_world(&tree, availability)?;
    assert_eq!(world.run("restricted").reply["state"], "failed");
    assert!(world.covered().is_empty());
    let mut tree = base();
    tree.remove("tsconfig.json");
    tree.remove("root.ts");
    put(
        &mut tree,
        "jsconfig.json",
        json!({"include":["root.js"],"compilerOptions":{"allowJs":true}}),
    );
    put(&mut tree, "root.js", function("root"));
    let world = real_world(&tree, availability)?;
    let run = world.imported("restricted");
    assert!(paths(&run).contains(&"root.js".into()));
    assert!(world.covered().contains(&"b/use.ts".into()));
    // A valid empty root with all packages skipped is still stock failure, not empty success.
    let mut tree = base();
    put(&mut tree, "tsconfig.json", json!({"files":[]}));
    put(&mut tree, "a/tsconfig.json", "{");
    put(&mut tree, "b/tsconfig.json", "{");
    let world = real_world(&tree, availability)?;
    assert_eq!(world.run("restricted").reply["state"], "failed");
    // Unlike a planning skip, this candidate is attempted by the compiler and writes a
    // complete exit-1 report. The terminal reply and retained record must keep that result.
    let mut tree = base();
    put(&mut tree, "tsconfig.json", json!({"files":[]}));
    tree.remove("a/tsconfig.json");
    put(
        &mut tree,
        "b/tsconfig.json",
        json!({"compilerOptions":{"module":"not-a-module"},"include":["."]}),
    );
    let world = real_world(&tree, availability)?;
    let seed_plan = world.plan("restricted", &["--ts-project", "generated"]);
    let seed = world.run_hash_options(
        "restricted",
        &["--ts-project", "generated"],
        seed_plan["planSha256"].as_str().unwrap(),
        || {},
    );
    assert_eq!(seed.reply["outcome"], "imported", "{}", seed.reply);
    let selected = world.selected();
    let head = world.status(None)["head"].clone();
    let coverage = producer_coverage(&world);
    let run = world.run("restricted");
    assert_eq!(run.reply["state"], "failed");
    assert_eq!(run.reply["errorCode"], "producer_failed");
    assert!(run.reply["import"].is_null());
    let summary = &run.reply["packageProjects"];
    assert_eq!(summary["authored"], "empty");
    assert_eq!(summary["tried"], 1);
    assert_eq!(summary["configs"], 1);
    assert_eq!(summary["ran"], json!([]));
    assert_eq!(summary["skipTotals"], json!({"config":1}));
    assert_eq!(summary["skipped"][0]["path"], "b");
    assert_eq!(
        world.status(Some(run.reply["runId"].as_str().unwrap()))["run"]["packageProjects"],
        *summary
    );
    assert_eq!(world.selected(), selected);
    assert_eq!(world.status(None)["head"], head);
    assert_eq!(producer_coverage(&world), coverage);
    Some(())
}
real_case!(
    c07_authored_outcome_matrix_and_jsconfig,
    c07_authored_outcome_matrix_and_jsconfig_strict,
    authored_outcomes
);

fn actual_files(availability: Availability) -> Option<()> {
    for out_dir in [false, true] {
        let mut tree = base();
        put(
            &mut tree,
            "tsconfig.json",
            if out_dir {
                json!({"include":["**/*"],"compilerOptions":{"outDir":"b"}})
            } else {
                json!({"include":["**/*"],"compilerOptions":{"baseUrl":".","paths":{"selector":["b/two.ts"]}}})
            },
        );
        put(&mut tree, "a/extra.js", function("extra"));
        put(
            &mut tree,
            "a/tsconfig.json",
            json!({"include":["."],"compilerOptions":{"allowJs":true}}),
        );
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        assert!(world.covered().contains(&"a/extra.js".into()));
        assert!(world.covered().contains(&"b/use.ts".into()));
        assert!(
            !run.reply["packageProjects"]["ran"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    Some(())
}
real_case!(
    c09_actual_file_set_adds_allowjs_and_outdir_gaps,
    c09_actual_file_set_adds_allowjs_and_outdir_gaps_strict,
    actual_files
);

fn declared_only(availability: Availability) -> Option<()> {
    for root in ["captured", "default", "fallback", "explicit"] {
        let mut tree = base();
        put(&mut tree, "hidden/package.json", json!({"name":"hidden"}));
        put(&mut tree, "hidden/tsconfig.json", "{}");
        put(&mut tree, "hidden/hidden.ts", function("hidden"));
        if root == "default" {
            tree.remove("tsconfig.json");
        }
        if root == "fallback" {
            put(
                &mut tree,
                "tsconfig.json",
                json!({"extends":"absent-preset"}),
            );
        }
        if root == "captured" {
            put(
                &mut tree,
                "tsconfig.json",
                json!({"include":["root.ts"],
                "references":[{"path":"./a/tsconfig.build.json"}]}),
            );
            put(
                &mut tree,
                "a/tsconfig.build.json",
                json!({"include":["one.ts"]}),
            );
        }
        let world = real_world(&tree, availability)?;
        let extra = if root == "explicit" {
            vec!["--ts-project", "generated"]
        } else {
            Vec::new()
        };
        let plan = world.plan("restricted", &extra);
        let candidates = &plan["inputs"]["packageProjects"]["table"]["candidates"];
        if root == "captured" {
            assert_eq!(candidates, &json!(["a", "b"]));
            let run = world.imported("restricted");
            assert!(!world.covered().contains(&"hidden/hidden.ts".into()));
            assert_eq!(run.reply["packageProjects"]["tried"], 2);
        } else {
            assert_eq!(candidates, &json!([]));
            // The driver runs for its ambient modules alone (#2058).
            assert_eq!(
                plan["inputs"]["packageProjects"]["table"]["generated"],
                true
            );
            // A generated root can cover undeclared code itself; it must not run packages.
            if root != "explicit" {
                let run = world.imported("restricted");
                assert_eq!(run.reply["packageProjects"]["tried"], 0);
            }
        }
    }
    Some(())
}
real_case!(
    c10_declared_members_only_and_no_generated_root_packages,
    c10_declared_members_only_and_no_generated_root_packages_strict,
    declared_only
);

fn atomic_failure(availability: Availability) -> Option<()> {
    for project_error in [false, true] {
        let mut tree = base();
        put(
            &mut tree,
            "a/tsconfig.json",
            json!({"include":["one.ts"],
            "references":[{"path":"./tsconfig.first.json"},{"path":"./tsconfig.last.json"}]}),
        );
        put(
            &mut tree,
            "a/tsconfig.first.json",
            json!({"include":["first.ts"]}),
        );
        put(&mut tree, "a/first.ts", function("first"));
        put(
            &mut tree,
            "a/tsconfig.last.json",
            json!({"include":["last.ts"]}),
        );
        put(&mut tree, "a/last.ts", function("last"));
        let fault = tempfile::tempdir().unwrap();
        let mode = fault.path().join("mode.json");
        let log = fault.path().join("log");
        fs::write(
            &mode,
            json!({"compilerFault":if project_error {"project"} else {"file"},
            "path":"a/last.ts","log":log})
            .to_string(),
        )
        .unwrap();
        let world = real_world_extra(
            &tree,
            availability,
            &[
                (
                    "TRELLIS_TEST_PACKAGE_PRELOAD".into(),
                    repo()
                        .join("tests/fixtures/scip-typescript-packages/process-stub.cjs")
                        .display()
                        .to_string(),
                ),
                (
                    "TRELLIS_TEST_PACKAGE_PROCESS_MODE".into(),
                    mode.display().to_string(),
                ),
            ],
        )?;
        let run = world.imported("restricted");
        let events = fs::read_to_string(log).unwrap();
        let first = events
            .find("file:a/first.ts\n")
            .expect("the first project indexed its file");
        let last = events
            .find("fault:a/last.ts\n")
            .expect("the later failure was injected");
        assert!(first < last, "{events}");
        assert_eq!(
            run.reply["packageProjects"]["skipTotals"]["failed"], 1,
            "{}",
            run.reply
        );
        assert_eq!(
            run.reply["packageProjects"]["ran"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(run.reply["packageProjects"]["configs"], 4);
        assert_eq!(run.reply["packageProjects"]["tried"], 2);
        assert_eq!(run.reply["packageProjects"]["nothingToAdd"], 0);
        assert_eq!(run.reply["packageProjects"]["ran"], json!([["b", 2]]));
        assert!(!paths(&run).iter().any(|path| path.starts_with("a/")));
        assert!(!world.covered().iter().any(|path| path.starts_with("a/")));
        assert!(world.covered().contains(&"root.ts".into()));
        assert_eq!(
            world.binding("b/use.ts", "who"),
            ("resolved".into(), Some("b/two.ts".into()))
        );
    }
    Some(())
}
real_case!(
    c11_package_failure_discards_all_projects_and_counts,
    c11_package_failure_discards_all_projects_and_counts_strict,
    atomic_failure
);

fn made_up_names(availability: Availability) -> Option<()> {
    for packages in [false, true] {
        let mut tree = Tree::new();
        put(
            &mut tree,
            "package.json",
            json!({"name":"root","workspaces":["packages/*"]}),
        );
        put(
            &mut tree,
            "packages/text/package.json",
            json!({"name":"@acme/text","version":"1.0.0"}),
        );
        put(
            &mut tree,
            "packages/shapes/package.json",
            json!({"name":"@acme/shapes","version":"1.0.0"}),
        );
        for name in ["text", "shapes"] {
            put(
                &mut tree,
                &format!("packages/{name}/tsconfig.json"),
                json!({"include":["src"]}),
            );
        }
        put(
            &mut tree,
            "packages/text/src/index.ts",
            "export const k1 = { Box: class Box { open() { return 1; } } };\n\
             export const k2 = { Box: class Box { open() { return 2; } } };\n\
             export function shout() { return new k1.Box().open(); }\n",
        );
        put(
            &mut tree,
            "packages/shapes/src/index.ts",
            "import { k2, shout } from '../../text/src/index';\n\
             export function area() { return new k2.Box().open() + shout(); }\n",
        );
        put(
            &mut tree,
            "tsconfig.json",
            json!({"files":[], "references":if packages {
            json!([{"path":"packages/text"}])
        } else { json!([{"path":"packages/text"},{"path":"packages/shapes"}]) }}),
        );
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        assert_eq!(run.reply["packageProjects"]["tried"], u64::from(packages));
        assert_eq!(run.reply["packageProjects"]["skipTotals"], json!({}));
        assert!(
            world
                .covered()
                .contains(&"packages/shapes/src/index.ts".into())
        );
        let index = run.raw.as_ref().unwrap();
        let text = index
            .documents
            .iter()
            .find(|doc| doc.relative_path == "packages/text/src/index.ts")
            .unwrap();
        let shapes = index
            .documents
            .iter()
            .find(|doc| doc.relative_path == "packages/shapes/src/index.ts")
            .unwrap();
        let definition = |line| {
            text.occurrences
                .iter()
                .find(|occ| {
                    occ.symbol_roles & 1 != 0
                        && occ.range.first() == Some(&line)
                        && occ.symbol.ends_with("open().")
                })
                .unwrap()
                .symbol
                .clone()
        };
        let first = definition(0);
        let second = definition(1);
        assert_ne!(first, second);
        for symbol in [&first, &second] {
            let parsed = scip::symbol::parse_symbol(symbol).unwrap();
            assert!(
                parsed
                    .descriptors
                    .iter()
                    .any(|part| part.suffix.enum_value()
                        == Ok(scip::types::descriptor::Suffix::Meta)),
                "{symbol}"
            );
        }
        // A genuine Meta-part collision across the two compiler projects, not a digit in an
        // ordinary declaration name. The fixture calls k2; its raw symbol is k1's symbol.
        assert!(
            shapes
                .occurrences
                .iter()
                .any(|occ| occ.symbol_roles & 1 == 0 && occ.symbol == first)
        );
        assert_eq!(
            world.binding("packages/shapes/src/index.ts", "open"),
            ("unresolved".into(), None)
        );
        assert_eq!(
            world.binding("packages/shapes/src/index.ts", "shout"),
            ("resolved".into(), Some("packages/text/src/index.ts".into()))
        );
        let mut mcp = world.mcp();
        for target in ["k1::Box::open", "k2::Box::open"] {
            let incoming = section(
                &mut mcp,
                &format!("packages/text/src/index.ts::{target}"),
                "callers",
            );
            unproven_incoming(&incoming, "packages/shapes/src/index.ts");
        }
        let outgoing = section(&mut mcp, "packages/shapes/src/index.ts::area", "callees");
        let completeness = &outgoing["meta"]["native"]["outgoing"]["completeness"];
        assert_ne!(completeness["status"], "complete", "{outgoing}");
        assert!(
            completeness["unprovenSites"].as_u64().unwrap() >= 2,
            "{outgoing}"
        );
        assert!(
            completeness["boundSites"].as_u64().unwrap() >= 1,
            "{outgoing}"
        );
        println!(
            "E2E-EVIDENCE C13 packages={packages} liveMetaCollision=true neitherTargetNorExclusion=true"
        );
    }
    Some(())
}
real_case!(
    c13_made_up_symbols_neither_prove_nor_rule_out_targets,
    c13_made_up_symbols_neither_prove_nor_rule_out_targets_strict,
    made_up_names
);

fn inheritance(availability: Availability) -> Option<()> {
    let mut tree = base();
    put(
        &mut tree,
        "tsconfig.json",
        json!({
            "files":["root.ts"],"include":["a/types/**/*.d.ts"],
            "compilerOptions":{"baseUrl":"./config","paths":{"@shared/*":["../shared/*"]}}
        }),
    );
    put(
        &mut tree,
        "a/tsconfig.json",
        json!({"extends":"../tsconfig.json","files":[]}),
    );
    put(
        &mut tree,
        "a/types/public.d.ts",
        "export declare function publicType(): number;\n",
    );
    put(
        &mut tree,
        "a/src/extra.ts",
        "import { shared } from '@shared/target';\nexport function extra() { return shared(); }\n",
    );
    put(&mut tree, "shared/target.ts", function("shared"));
    let world = real_world(&tree, availability)?;
    let prepared = world.prepared(TrustProfile::Restricted);
    let binding = prepared.build(&world.store(), None, "/run");
    let table = &binding["inputs"]["packageProjects"]["table"];
    assert!(
        table["replaces"]
            .as_array()
            .unwrap()
            .contains(&json!("a/tsconfig.json"))
    );
    let original = stock(&world);
    let run = world.imported("restricted");
    let documents = &run.raw.as_ref().unwrap().documents;
    for (got, expected) in documents.iter().zip(&original.documents) {
        assert_eq!(
            got.write_to_bytes().unwrap(),
            expected.write_to_bytes().unwrap()
        );
    }
    assert_eq!(run.reply["packageProjects"]["nothingToAdd"], 2);
    assert_eq!(
        world.binding("a/src/extra.ts", "shared"),
        ("resolved".into(), Some("shared/target.ts".into()))
    );

    // The package's own entry-only widening is independent of inherited includes, and its
    // relative baseUrl/paths still start at the package's authored origin.
    let mut tree = base();
    put(
        &mut tree,
        "a/tsconfig.json",
        json!({"files":["one.ts"],
        "compilerOptions":{"baseUrl":"./config","paths":{"@local/*":["../src/*"]}}}),
    );
    put(&mut tree, "a/src/target.ts", function("local"));
    put(
        &mut tree,
        "a/src/use.ts",
        "import { local } from '@local/target';\nexport function use() { return local(); }\n",
    );
    let world = real_world(&tree, availability)?;
    let run = world.imported("restricted");
    unique_packages(&run, &["a", "b"]);
    assert!(world.covered().contains(&"a/src/use.ts".into()));
    assert_eq!(
        world.binding("a/src/use.ts", "local"),
        ("resolved".into(), Some("a/src/target.ts".into()))
    );
    Some(())
}
real_case!(
    c16_package_inherits_widened_root_without_semantic_drift,
    c16_package_inherits_widened_root_without_semantic_drift_strict,
    inheritance
);

fn skipped_relative_target(availability: Availability) -> Option<()> {
    let mut tree = base();
    put(&mut tree, "a/tsconfig.json", json!({"include":["."]}));
    put(
        &mut tree,
        "a/use.ts",
        "import { target } from '../b/index';\nexport function call() { return target(); }\n",
    );
    put(&mut tree, "b/index.ts", function("target"));
    put(
        &mut tree,
        "b/tsconfig.json",
        json!({"extends":"missing-preset","include":["."]}),
    );
    put(
        &mut tree,
        ".trellis/rules.toml",
        "version=1\n[roles.source]\nselect={paths=['a/use.ts'],name='call'}\n\
         [roles.target]\nselect={paths=['b/index.ts'],name='target'}\n\
         [[rules]]\nid='forbidden'\nfor_each='source'\nforbid=[{calls='target'}]\n",
    );
    let world = real_world(&tree, availability)?;
    let run = world.imported("restricted");
    assert_eq!(run.reply["packageProjects"]["skipTotals"]["preset"], 1);
    assert!(world.covered().contains(&"a/use.ts".into()));
    assert!(!world.covered().contains(&"b/index.ts".into()));
    assert!(
        run.raw
            .as_ref()
            .unwrap()
            .documents
            .iter()
            .find(|doc| doc.relative_path == "a/use.ts")
            .unwrap()
            .occurrences
            .iter()
            .any(|occ| occ.symbol.ends_with("target().") && occ.symbol_roles & 1 == 0)
    );
    let binding = world.binding("a/use.ts", "target");
    assert_ne!(binding.0, "resolved");
    assert_eq!(binding.1, None);
    let mut mcp = world.mcp();
    let incoming = section(&mut mcp, "b/index.ts::target", "callers");
    unproven_incoming(&incoming, "a/use.ts");
    let output = world
        .checkout
        .cli()
        .args(["rules", "check", "--workspace"])
        .arg(&world.checkout.root)
        .output()
        .unwrap();
    let check: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{check}");
    assert!(check.get("error").is_none(), "{check}");
    assert_eq!(check["catchingUp"], false, "{check}");
    let store = world.store();
    let pin = store.index_baseline().unwrap();
    let callers = store
        .native_declarations_at(pin, "typescript", "call")
        .unwrap();
    let caller = callers
        .iter()
        .find(|declaration| {
            declaration.document.path == "a/use.ts" && declaration.name.as_deref() == Some("call")
        })
        .expect("the current a/use.ts::call declaration");
    assert_eq!(
        check["payload"]["indexGeneration"],
        pin.index_generation.to_string()
    );
    assert_eq!(check["payload"]["indexRevision"], pin.index_revision);
    let instances: Vec<_> = check["payload"]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "forbidden")
        .collect();
    assert_eq!(instances.len(), 1, "{check}");
    for instance in instances {
        assert_eq!(instance["target"]["path"], "a/use.ts", "{check}");
        assert_eq!(instance["target"]["sid"], caller.syntax_id, "{check}");
        assert_eq!(instance["status"], "unknown", "{check}");
        assert!(
            instance["constraints"]
                .as_array()
                .unwrap()
                .iter()
                .any(|constraint| {
                    constraint["mode"] == "forbid"
                        && constraint["kind"] == "calls"
                        && constraint["targetRole"] == "target"
                        && constraint["status"] == "unknown"
                        && constraint["unresolved"].as_array().is_some_and(|reasons| {
                            reasons.contains(&json!("call_binding_incomplete"))
                        })
                }),
            "{check}"
        );
    }
    println!("E2E-EVIDENCE C17 relativeSkippedTarget=true callers=unproven forbid=unknown");
    Some(())
}
real_case!(
    c17_calls_into_skipped_packages_are_not_complete_or_conforming,
    c17_calls_into_skipped_packages_are_not_complete_or_conforming_strict,
    skipped_relative_target
);

fn producer_coverage(world: &World) -> Value {
    let status = world.status(None);
    status["producers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|producer| producer["name"] == PRODUCER)
        .unwrap()["coverage"]
        .clone()
}

fn nameless_reference_refusal(world: &World) {
    // Once #2003 is fixed, this case becomes an admitted one.
    // Keep the named parent, manifest-free authored reference root and nameless member.
    // First publish real evidence with the normal generated-root run, without editing any
    // of those inputs, so both subsequent refusals must preserve an actual selected import.
    let inputs = file_bytes(&world.checkout.root);
    let seed_plan = world.plan("restricted", &["--ts-project", "generated"]);
    let seed = world.run_hash_options(
        "restricted",
        &["--ts-project", "generated"],
        seed_plan["planSha256"].as_str().unwrap(),
        || {},
    );
    assert_eq!(seed.reply["outcome"], "imported", "{}", seed.reply);
    assert!(world.covered().contains(&"b/use.ts".into()));
    let selected = world.selected();
    let head = world.status(None)["head"].clone();
    let coverage = producer_coverage(world);
    assert!(coverage["documents"].as_u64().unwrap() > 0);
    let binding = world.binding("b/use.ts", "who");
    let mut mcp = world.mcp();
    let answer = section(&mut mcp, "b/use.ts::call", "callees");
    assert!(!answer["rows"].as_array().unwrap().is_empty(), "{answer}");

    let refused = world.run("restricted");
    assert_eq!(refused.reply["diagnostics"]["exit"]["code"], 0);
    let report = refused
        .report
        .as_ref()
        .expect("the real driver's completed report");
    assert_eq!(report["authored"], "documents");
    assert_eq!(report["tried"], 2);
    assert_eq!(report["ran"], json!([["a", 1]]));
    assert!(
        report["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|skip| skip[0] == "b" && skip[1] == "identity")
    );
    let raw = refused.raw.as_ref().unwrap();
    assert!(
        raw.documents
            .iter()
            .any(|document| document.relative_path == "a/src/index.ts")
    );
    assert!(
        !raw.documents
            .iter()
            .any(|document| document.relative_path.starts_with("b/"))
    );
    assert_eq!(refused.reply["state"], "failed");
    assert_eq!(refused.reply["outcome"], "import_failed");
    assert_eq!(
        refused.reply["errorCode"],
        "invalid_artifact: empty or reversed SCIP range"
    );
    assert!(refused.reply["import"]["requestId"].is_string());
    assert!(refused.reply["import"]["publishedRevision"].is_null());
    assert_eq!(world.selected(), selected);
    assert_eq!(world.status(None)["head"], head);
    assert_eq!(producer_coverage(world), coverage);
    assert_eq!(world.binding("b/use.ts", "who"), binding);
    assert_eq!(section(&mut mcp, "b/use.ts::call", "callees"), answer);

    // Switch off only the prepared package phase. This fixture needs no generated files,
    // so stock can read the byte-identical checkout itself. Its physical project root is
    // then one the ordinary pickup importer accepts, with no rewriting of SCIP documents
    // or metadata. Compare the stock authored prefix before submitting the unchanged file.
    let mut prepared = world.prepared(TrustProfile::Restricted);
    assert!(prepared.package_projects.take().is_some());
    assert!(
        worktree::layout(&prepared.basis.inputs, &prepared.rules)
            .generated
            .is_empty()
    );
    let dir = world.scratch.path().join("stock-control");
    for name in ["out", "home", "tmp"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    let stock = prepared.build(&world.store(), None, dir.to_str().unwrap());
    assert!(!stock["command"]["argv"].to_string().contains("driver.cjs"));
    let argv: Vec<_> = stock["command"]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    let env: BTreeMap<String, String> =
        serde_json::from_value(stock["command"]["env"].clone()).unwrap();
    let output = Command::new(argv[0])
        .args(&argv[1..])
        .current_dir(&world.checkout.root)
        .env_clear()
        .envs(env)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stock failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let artifact = dir.join("out/index.scip");
    let stock_index = scip::types::Index::parse_from_bytes(&fs::read(&artifact).unwrap()).unwrap();
    assert!(!stock_index.documents.is_empty());
    assert!(raw.documents.len() >= stock_index.documents.len());
    for (actual, stock) in raw.documents.iter().zip(&stock_index.documents) {
        assert_eq!(
            actual.write_to_bytes().unwrap(),
            stock.write_to_bytes().unwrap()
        );
    }
    let output = world
        .command("pickup", &["--artifact", artifact.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let pickup: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(pickup["state"], "failed");
    assert_eq!(
        pickup["errorCode"],
        "invalid_artifact: empty or reversed SCIP range"
    );
    assert!(pickup["requestId"].is_string());
    assert!(pickup["publishedRevision"].is_null());
    assert_eq!(world.selected(), selected);
    assert_eq!(world.status(None)["head"], head);
    assert_eq!(producer_coverage(world), coverage);
    assert_eq!(world.binding("b/use.ts", "who"), binding);
    assert_eq!(section(&mut mcp, "b/use.ts::call", "callees"), answer);
    assert_eq!(file_bytes(&world.checkout.root), inputs);
}

fn bound_incoming(incoming: &Value, path: &str) {
    let calls: Vec<_> = incoming["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == "incoming_call" && row.to_string().contains(path))
        .collect();
    assert_eq!(calls.len(), 1, "{incoming}");
    assert_eq!(calls[0]["row"]["bindingMatch"], "boundHere", "{incoming}");
    assert_eq!(
        incoming["meta"]["native"]["incoming"]["completeness"]["boundSites"], 1,
        "{incoming}"
    );
}

fn exact_resolved_incoming(
    world: &World,
    incoming: &Value,
    caller_path: &str,
    target_path: &str,
    name: &str,
) -> Value {
    // Locate the current native declarations and call independently of the explored binding.
    let store = world.store();
    let pin = store.index_baseline().unwrap();
    let declaration = |path: &str, name: &str| {
        let mut declarations: Vec<_> = store
            .native_declarations_at(pin, "typescript", name)
            .unwrap()
            .into_iter()
            .filter(|row| row.document.path == path && row.name.as_deref() == Some(name))
            .collect();
        assert_eq!(declarations.len(), 1, "current declaration {path}::{name}");
        declarations.pop().unwrap()
    };
    let caller = declaration(caller_path, "use");
    let target = declaration(target_path, name);
    let head = world.status(None)["head"].clone();
    assert_eq!(head["indexGeneration"], pin.index_generation.to_string());
    assert_eq!(head["indexRevision"], pin.index_revision);
    assert_eq!(head["sourceRevision"], json!(caller.revision_id));
    assert_eq!(caller.revision_id, target.revision_id);
    assert_eq!(caller.document.source_set_id, target.document.source_set_id);

    let source = fs::read_to_string(world.checkout.root.join(caller_path)).unwrap();
    let callee = format!("{name}(");
    let start = source.rfind(callee.as_str()).unwrap();
    let callee_range = json!({"start":start,"end":start + name.len()});
    let calls: Vec<_> = store
        .native_calls_at(pin, &caller.syntax_id)
        .unwrap()
        .into_iter()
        .filter(|call| {
            call.document == caller.document
                && call.owner_syntax_id == caller.syntax_id
                && call
                    .callee_range
                    .as_ref()
                    .is_some_and(|range| range.start == start && range.end == start + name.len())
        })
        .collect();
    assert_eq!(calls.len(), 1, "current call {caller_path}:{start}");
    let call = &calls[0];
    assert_eq!(call.revision_id, caller.revision_id);

    let native = &incoming["meta"]["native"];
    assert_eq!(native["root"]["document"], json!(target.document));
    assert_eq!(native["root"]["symbolId"], target.syntax_id);
    let documents: Vec<_> = native["documents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|document| {
            document["document"] == json!(caller.document)
                && document["revisionId"] == json!(caller.revision_id)
        })
        .collect();
    assert_eq!(documents.len(), 1, "{incoming}");
    let document_ref = documents[0]["ref"].as_u64().unwrap();
    let incoming_rows = incoming["rows"].as_array().unwrap();
    assert_eq!(
        incoming_rows
            .iter()
            .filter(|row| row["type"] == "incoming_call")
            .count(),
        1,
        "{incoming}"
    );
    let rows: Vec<_> = incoming_rows
        .iter()
        .filter(|row| {
            row["type"] == "incoming_call"
                && row["row"]["doc"].as_u64() == Some(document_ref)
                && row["row"]["ownerSyntaxId"] == caller.syntax_id
                && row["row"]["calleeRange"] == callee_range
        })
        .collect();
    assert_eq!(rows.len(), 1, "{incoming}");
    let row = &rows[0]["row"];
    assert_eq!(row["callId"], call.id, "{incoming}");
    assert_eq!(row["range"], json!(call.range), "{incoming}");
    assert_eq!(row["calleeText"], name, "{incoming}");
    assert_eq!(row["freshness"], "fresh", "{incoming}");
    assert_eq!(row["historicalFreshness"], "fresh", "{incoming}");
    assert_eq!(row["staleBecause"], json!([]), "{incoming}");
    assert_eq!(row["evidenceTier"], "semantic", "{incoming}");
    assert_eq!(row["disposition"], "resolved", "{incoming}");
    assert_eq!(row["targetId"], target.syntax_id, "{incoming}");
    let binding = &row["binding"];
    assert_eq!(binding["callId"], call.id, "{incoming}");
    assert_eq!(binding["resolution"], "resolved", "{incoming}");
    assert_eq!(binding["staleTarget"], false, "{incoming}");
    assert_eq!(binding["join"]["status"], "exact", "{incoming}");
    assert_eq!(
        binding["join"]["candidateIds"],
        json!([call.id]),
        "{incoming}"
    );
    let anchor = &binding["join"]["anchor"];
    assert_eq!(anchor["kind"], "callee", "{incoming}");
    assert_eq!(anchor["document"], json!(caller.document), "{incoming}");
    assert_eq!(
        anchor["revisionId"],
        json!(caller.revision_id),
        "{incoming}"
    );
    assert_eq!(anchor["range"], callee_range, "{incoming}");
    assert_eq!(
        binding["declaredTarget"],
        json!({"kind":"internal","document":target.document,
            "revisionId":target.revision_id,"syntaxId":target.syntax_id}),
        "{incoming}"
    );
    let basis = native["semanticBases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|basis| basis["ref"] == row["semanticBasisRef"])
        .expect("the selected call's semantic basis");
    assert_eq!(basis["producerId"], PRODUCER, "{incoming}");
    assert_eq!(
        basis["sourceSetId"], caller.document.source_set_id,
        "{incoming}"
    );
    assert_eq!(basis["revisionId"], json!(caller.revision_id), "{incoming}");
    let coverage = native["coverage"].as_array().unwrap();
    assert!(
        coverage.iter().any(|coverage| {
            coverage["producerId"] == PRODUCER
                && coverage["documentPath"] == caller_path
                && coverage["sourceSetId"] == caller.document.source_set_id
                && coverage["revisionId"] == json!(caller.revision_id)
                && coverage["selected"] == true
                && coverage["state"] == "complete"
        }),
        "{incoming}"
    );
    row.clone()
}

fn declaration_only_incoming(world: &World, incoming: &Value, caller: &str, target: &str) {
    let row = exact_resolved_incoming(world, incoming, caller, target, "fetch");
    assert_eq!(row["bindingMatch"], "pointsHere", "{incoming}");
    assert_eq!(row["binding"]["dispatch"], "unknown", "{incoming}");
    assert_eq!(row["boundaryReason"], "dispatch", "{incoming}");
    let counts = &incoming["meta"]["native"]["incoming"];
    assert_eq!(
        counts["bindingMatches"],
        json!({"boundHere":0,"pointsHere":1,"pointsElsewhere":0,"noTarget":0}),
        "{incoming}"
    );
    assert_eq!(counts["completeness"]["status"], "listed", "{incoming}");
    assert_eq!(counts["completeness"]["boundSites"], 0, "{incoming}");
    assert_eq!(counts["completeness"]["unprovenSites"], 1, "{incoming}");
    assert_eq!(
        counts["completeness"]["unprovenBindings"],
        json!({"pointsHere":1}),
        "{incoming}"
    );
}

fn body_backed_incoming(world: &World, incoming: &Value, caller: &str, target: &str) {
    let row = exact_resolved_incoming(world, incoming, caller, target, "body");
    bound_incoming(incoming, caller);
    assert_eq!(row["binding"]["dispatch"], "direct", "{incoming}");
    assert_eq!(row["boundaryReason"], "none", "{incoming}");
    let counts = &incoming["meta"]["native"]["incoming"];
    assert_eq!(
        counts["bindingMatches"],
        json!({"boundHere":1,"pointsHere":0,"pointsElsewhere":0,"noTarget":0}),
        "{incoming}"
    );
    assert_eq!(counts["completeness"]["unprovenSites"], 0, "{incoming}");
}

fn b_keeps_its_target(world: &World) {
    assert_eq!(
        world.binding("b/use.ts", "who"),
        ("resolved".into(), Some("b/two.ts".into()))
    );
    let mut mcp = world.mcp();
    bound_incoming(&section(&mut mcp, "b/two.ts::who", "callers"), "b/use.ts");
    let wrong = section(&mut mcp, "a/one.ts::who", "callers");
    assert_eq!(
        wrong["meta"]["native"]["incoming"]["completeness"]["boundSites"], 0,
        "{wrong}"
    );
}

fn skipped_call_has_no_target(world: &World, caller: &str, function: &str, target: &str) {
    assert!(!world.covered().contains(&caller.to_owned()));
    let mut mcp = world.mcp();
    unproven_incoming(&section(&mut mcp, target, "callers"), caller);
    let outgoing = section(&mut mcp, &format!("{caller}::{function}"), "callees");
    assert!(
        !outgoing["rows"].as_array().unwrap().is_empty(),
        "{outgoing}"
    );
    let completeness = &outgoing["meta"]["native"]["outgoing"]["completeness"];
    assert_eq!(completeness["boundSites"], 0, "{outgoing}");
    assert!(
        completeness["unprovenSites"].as_u64().unwrap() > 0,
        "{outgoing}"
    );
    assert_ne!(completeness["status"], "complete", "{outgoing}");
}

fn external_call_has_no_local_target(
    world: &World,
    caller: &str,
    function: &str,
    callee: &str,
    local: &str,
) {
    assert!(world.covered().contains(&caller.to_owned()));
    let binding = world.binding(caller, callee);
    assert_ne!(binding.0, "resolved");
    assert_eq!(binding.1, None);
    let mut mcp = world.mcp();
    let outgoing = section(&mut mcp, &format!("{caller}::{function}"), "callees");
    assert!(
        !outgoing["rows"].as_array().unwrap().is_empty(),
        "{outgoing}"
    );
    unproven_incoming(&section(&mut mcp, local, "callers"), caller);
}

fn no_library(config: &mut Value) {
    if config.get("compilerOptions").is_none() {
        config["compilerOptions"] = json!({});
    }
    config["compilerOptions"]["noLib"] = json!(true);
    config["compilerOptions"]["types"] = json!([]);
}

fn authored_outside_identities(availability: Availability) -> Option<()> {
    for kind in ["library", "types", "absolute"] {
        let outside = tempfile::tempdir().unwrap();
        write(
            outside.path(),
            "package.json",
            json!({"name":"outside","version":"1"}).to_string(),
        );
        write(outside.path(), "index.ts", function("external"));
        let mut tree = base();
        let (identity, version, local_file, callee, source) = match kind {
            "library" => (
                "typescript",
                "5.9.3",
                "a/lib/lib.dom.d.ts",
                "fetch",
                "export function root() { return fetch('fixture'); }\n",
            ),
            "types" => (
                "@types/outside",
                "1",
                "a/index.d.ts",
                "outside",
                "export function root() { return outside(); }\n",
            ),
            "absolute" => (
                "outside",
                "1",
                "a/index.ts",
                "external",
                "import { external } from 'outside';\nexport function root() { return external(); }\n",
            ),
            _ => unreachable!(),
        };
        put(
            &mut tree,
            "a/package.json",
            json!({"name":identity,"version":version}),
        );
        put(
            &mut tree,
            local_file,
            if kind == "absolute" {
                function(callee)
            } else {
                format!("export declare function {callee}(input: string): unknown;\n")
            },
        );
        let local_name = local_file.strip_prefix("a/").unwrap();
        let mut config = json!({"include":[local_name]});
        no_library(&mut config);
        put(&mut tree, "a/tsconfig.json", config);
        let mut config: Value = serde_json::from_str(&tree["b/tsconfig.json"]).unwrap();
        no_library(&mut config);
        put(&mut tree, "b/tsconfig.json", config);
        put(&mut tree, "root.ts", source);
        if kind == "absolute" {
            put(
                &mut tree,
                "tsconfig.json",
                json!({"include":["root.ts"],"compilerOptions":{
                "baseUrl":".","paths":{"outside":[outside.path().join("index.ts")]}}}),
            );
        }
        let world = real_world(&tree, availability)?;
        if kind == "types" {
            let types = support::state_dir(&world.checkout).join("node_modules/@types/outside");
            write(
                &types,
                "package.json",
                json!({"name":"@types/outside","version":"1"}).to_string(),
            );
            write(
                &types,
                "index.d.ts",
                "declare function outside(): number;\n",
            );
        }
        let run = world.imported("restricted");
        assert_eq!(
            run.reply["packageProjects"]["skipTotals"]["identity"], 1,
            "{kind}: {}",
            run.reply
        );
        assert!(
            run.report.as_ref().unwrap()["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|skip| skip[0] == "a" && skip[1] == "identity")
        );
        assert!(
            !paths(&run).iter().any(|path| path.starts_with("a/")),
            "{kind}"
        );
        external_call_has_no_local_target(
            &world,
            "root.ts",
            "root",
            callee,
            &format!("{local_file}::{callee}"),
        );
        b_keeps_its_target(&world);
    }
    Some(())
}

fn skipped_observer_identities(availability: Availability) -> Option<()> {
    for observes in [true, false] {
        let mut tree = Tree::new();
        put(
            &mut tree,
            "package.json",
            json!({"name":"root","version":"1","workspaces":["a","b"]}),
        );
        put(&mut tree, "root.ts", function("root"));
        let mut root = json!({"include":["root.ts"]});
        no_library(&mut root);
        put(&mut tree, "tsconfig.json", root);
        put(
            &mut tree,
            "a/package.json",
            json!({"name":"observer","version":"1"}),
        );
        put(&mut tree, "a/fail.ts", function("fail"));
        let mut observer = json!({"include":["fail.ts"],"compilerOptions":{"types":[]}});
        if !observes {
            no_library(&mut observer);
        }
        put(&mut tree, "a/tsconfig.json", observer);
        put(
            &mut tree,
            "b/package.json",
            json!({"name":"typescript","version":"5.9.3"}),
        );
        put(
            &mut tree,
            "b/lib/lib.dom.d.ts",
            "export declare function fetch(input: string): number;\n",
        );
        put(
            &mut tree,
            "b/use.ts",
            "import { fetch } from './lib/lib.dom';\nimport { body } from './body';\n\
             export function use() { body(); return fetch('fixture'); }\n",
        );
        put(&mut tree, "b/body.ts", function("body"));
        let mut config = json!({"include":["lib/lib.dom.d.ts","body.ts","use.ts"]});
        no_library(&mut config);
        put(&mut tree, "b/tsconfig.json", config);
        let fault = tempfile::tempdir().unwrap();
        let mode = fault.path().join("mode.json");
        let log = fault.path().join("log");
        fs::write(
            &mode,
            json!({"compilerFault":"file","path":"a/fail.ts","log":log}).to_string(),
        )
        .unwrap();
        let world = real_world_extra(
            &tree,
            availability,
            &[
                (
                    "TRELLIS_TEST_PACKAGE_PRELOAD".into(),
                    repo()
                        .join("tests/fixtures/scip-typescript-packages/process-stub.cjs")
                        .display()
                        .to_string(),
                ),
                (
                    "TRELLIS_TEST_PACKAGE_PROCESS_MODE".into(),
                    mode.display().to_string(),
                ),
            ],
        )?;
        let run = world.imported("restricted");
        let events = fs::read_to_string(log).unwrap();
        let failed = events
            .find("fault:a/fail.ts\n")
            .expect("the observer failed");
        let later = events
            .find("file:b/body.ts\n")
            .expect("the later package ran");
        assert!(failed < later, "{events}");
        assert_eq!(run.reply["packageProjects"]["tried"], 2);
        assert_eq!(run.reply["packageProjects"]["skipTotals"]["failed"], 1);
        assert!(!paths(&run).iter().any(|path| path.starts_with("a/")));
        if observes {
            // Only the now-discarded earlier program read the outside library. The later
            // package has noLib/types:[] and imports its own captured declaration instead.
            assert_eq!(run.reply["packageProjects"]["skipTotals"]["identity"], 1);
            assert_eq!(run.reply["packageProjects"]["ran"], json!([]));
            assert!(!paths(&run).iter().any(|path| path.starts_with("b/")));
            skipped_call_has_no_target(&world, "b/use.ts", "use", "b/lib/lib.dom.d.ts::fetch");
            skipped_call_has_no_target(&world, "b/use.ts", "use", "b/body.ts::body");
        } else {
            assert_eq!(
                run.reply["packageProjects"]["skipTotals"],
                json!({"failed":1})
            );
            assert!(world.covered().contains(&"b/use.ts".into()));
            assert_eq!(
                world.binding("b/use.ts", "fetch"),
                ("resolved".into(), Some("b/lib/lib.dom.d.ts".into()))
            );
            let mut mcp = world.mcp();
            declaration_only_incoming(
                &world,
                &section(&mut mcp, "b/lib/lib.dom.d.ts::fetch", "callers"),
                "b/use.ts",
                "b/lib/lib.dom.d.ts",
            );
            assert_eq!(
                world.binding("b/use.ts", "body"),
                ("resolved".into(), Some("b/body.ts".into()))
            );
            body_backed_incoming(
                &world,
                &section(&mut mcp, "b/body.ts::body", "callers"),
                "b/use.ts",
                "b/body.ts",
            );
        }
    }
    Some(())
}

fn identity_skips(availability: Availability) -> Option<()> {
    let mut no_root_manifest = base();
    no_root_manifest.remove("package.json");
    put(
        &mut no_root_manifest,
        "pnpm-workspace.yaml",
        "packages:\n  - a\n  - b\n",
    );
    put(&mut no_root_manifest, "a/package.json", "{}");
    let world = real_world(&no_root_manifest, availability)?;
    let run = world.imported("restricted");
    assert_eq!(run.reply["packageProjects"]["skipTotals"]["identity"], 1);
    assert!(!world.covered().contains(&"a/one.ts".into()));
    b_keeps_its_target(&world);

    for (left, right, shared) in [
        (
            json!({"name":"twin","version":"1"}),
            json!({"name":"twin","version":"1"}),
            true,
        ),
        (json!({}), json!({}), true),
        (
            json!({"name":"twin"}),
            json!({"name":"twin","version":"HEAD"}),
            true,
        ),
        (
            json!({"name":"twin","version":7}),
            json!({"name":"twin"}),
            true,
        ),
        (json!({"name":"","version":""}), json!({}), true),
        (
            json!({"name":"twin","version":""}),
            json!({"name":"twin"}),
            false,
        ),
        (json!({"name":"","version":"1"}), json!({}), false),
        (
            json!({"name":"twin","version":"1"}),
            json!({"name":"twin","version":"2"}),
            false,
        ),
    ] {
        let mut tree = base();
        put(&mut tree, "a/package.json", left);
        put(&mut tree, "b/package.json", right);
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        if shared {
            assert_eq!(
                run.reply["packageProjects"]["skipTotals"]["identity"], 2,
                "{}",
                run.reply
            );
            assert_eq!(world.covered(), vec!["root.ts"]);
            let mut mcp = world.mcp();
            let incoming = section(&mut mcp, "b/two.ts::who", "callers");
            unproven_incoming(&incoming, "b/use.ts");
            let outgoing = section(&mut mcp, "b/use.ts::call", "callees");
            let complete = &outgoing["meta"]["native"]["outgoing"]["completeness"];
            assert_eq!(complete["boundSites"], 0, "{outgoing}");
            assert!(
                complete["unprovenSites"].as_u64().unwrap() > 0,
                "{outgoing}"
            );
        } else {
            assert_eq!(run.reply["packageProjects"]["skipTotals"], json!({}));
            assert_eq!(
                world.binding("b/use.ts", "who"),
                ("resolved".into(), Some("b/two.ts".into()))
            );
        }
    }
    // A unique package is skipped for a use or relationship involving an authored twin,
    // not just for defining a symbol with its own identity.
    for relationship in [false, true] {
        let mut tree = base();
        put(
            &mut tree,
            "tsconfig.json",
            json!({"include":["root.ts","a/index.ts"]}),
        );
        put(
            &mut tree,
            "a/package.json",
            json!({"name":"twin","version":"1"}),
        );
        put(
            &mut tree,
            "b/package.json",
            json!({"name":"twin","version":"1"}),
        );
        for name in ["a", "b"] {
            put(
                &mut tree,
                &format!("{name}/index.ts"),
                "export function target() { return 1; }\nexport class Base { }\n",
            );
        }
        put(
            &mut tree,
            "package.json",
            json!({"name":"root","workspaces":["a","b","c"]}),
        );
        put(
            &mut tree,
            "c/package.json",
            json!({"name":"unique","version":"1"}),
        );
        put(&mut tree, "c/tsconfig.json", json!({"include":["."]}));
        put(
            &mut tree,
            "c/use.ts",
            if relationship {
                "import { Base } from '../b/index';\nexport class Sub extends Base { }\n"
            } else {
                "import { target } from '../b/index';\nexport function call() { return target(); }\n"
            },
        );
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        assert!(
            run.reply["packageProjects"]["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|skip| skip["path"] == "c" && skip["reason"] == "identity")
        );
        assert!(!world.covered().contains(&"c/use.ts".into()));
        if !relationship {
            let mut mcp = world.mcp();
            for target in ["a/index.ts::target", "b/index.ts::target"] {
                unproven_incoming(&section(&mut mcp, target, "callers"), "c/use.ts");
            }
            let outgoing = section(&mut mcp, "c/use.ts::call", "callees");
            assert_eq!(
                outgoing["meta"]["native"]["outgoing"]["completeness"]["boundSites"],
                0
            );
            assert!(
                outgoing["meta"]["native"]["outgoing"]["completeness"]["unprovenSites"]
                    .as_u64()
                    .unwrap()
                    > 0
            );
        } else {
            let count: i64 = world
                .db()
                .query_row(
                    "SELECT count(*) FROM semantic_type_relationships r
                 JOIN semantic_coverage c USING(payload_id)
                 WHERE c.revision_id=?1 AND c.selected=1 AND c.path='c/use.ts'",
                    [world.revision()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                count, 0,
                "the skipped subclass has no selected wrong relationship"
            );
        }
    }
    // Several nameless inner manifests, and a nameless authored reference root, retain
    // distinct folders even when no manifest names the program's project root.
    for inner in [false, true] {
        let mut tree = base();
        if inner {
            for name in ["one", "two"] {
                put(&mut tree, &format!("a/{name}/package.json"), "{}");
                put(&mut tree, &format!("a/{name}/index.ts"), function("inner"));
            }
        } else {
            put(&mut tree, "b/package.json", "{}");
            put(&mut tree, "a/src/index.ts", function("authored"));
            put(&mut tree, "a/src/tsconfig.json", json!({"include":["."]}));
            put(
                &mut tree,
                "tsconfig.json",
                json!({"include":["root.ts"],"references":[{"path":"./a/src"}]}),
            );
        }
        let world = real_world(&tree, availability)?;
        if inner {
            let run = world.imported("restricted");
            assert!(
                run.reply["packageProjects"]["skipped"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|skip| skip["path"] == "a" && skip["reason"] == "identity")
            );
            b_keeps_its_target(&world);
        } else {
            nameless_reference_refusal(&world);
        }
    }
    let mut unused_shared = base();
    for member in ["x", "y"] {
        put(
            &mut unused_shared,
            &format!("{member}/package.json"),
            json!({"name":"shared-but-unused","version":"1"}),
        );
        put(
            &mut unused_shared,
            &format!("{member}/index.ts"),
            function("unused"),
        );
    }
    let world = real_world(&unused_shared, availability)?;
    let run = world.imported("restricted");
    assert_eq!(run.reply["packageProjects"]["skipTotals"], json!({}));
    assert_eq!(run.reply["packageProjects"]["tried"], 2);
    let captured = world.prepared(TrustProfile::Restricted).basis.inputs;
    for member in ["x", "y"] {
        assert!(
            captured
                .config
                .iter()
                .chain(&captured.dependencies)
                .any(|input| input.path == format!("{member}/package.json"))
        );
        assert!(
            !paths(&run)
                .iter()
                .any(|path| path.starts_with(&format!("{member}/")))
        );
    }
    assert!(run.raw.as_ref().unwrap().documents.iter().all(|document| {
        document
            .occurrences
            .iter()
            .all(|occurrence| !occurrence.symbol.contains(" npm shared-but-unused 1 "))
    }));
    b_keeps_its_target(&world);

    // Captured files with no documents count too; an unobserved outside identity doesn't.
    for observed in [false, true] {
        let outside = tempfile::tempdir().unwrap();
        write(
            outside.path(),
            "package.json",
            json!({"name":"outside","version":"1"}).to_string(),
        );
        write(outside.path(), "index.ts", function("external"));
        let mut tree = base();
        put(
            &mut tree,
            "shadow/package.json",
            json!({"name":"outside","version":"1"}),
        );
        put(&mut tree, "shadow/empty.d.ts", "");
        put(&mut tree, "shadow/index.ts", function("external"));
        if observed {
            put(
                &mut tree,
                "a/tsconfig.json",
                json!({"include":["."],"compilerOptions":{
                "baseUrl":".","paths":{"outside":[outside.path().join("index.ts")]}}}),
            );
            put(
                &mut tree,
                "a/use.ts",
                "import { external } from 'outside';\nexport function use() { return external(); }\n",
            );
        }
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        if observed {
            assert_eq!(run.reply["packageProjects"]["skipTotals"]["identity"], 1);
            assert!(!world.covered().contains(&"a/use.ts".into()));
            skipped_call_has_no_target(&world, "a/use.ts", "use", "shadow/index.ts::external");
        } else {
            assert_eq!(run.reply["packageProjects"]["skipTotals"], json!({}));
        }
        assert!(!paths(&run).iter().any(|path| path.starts_with("shadow/")));
        b_keeps_its_target(&world);
    }
    // The actual installed TypeScript library, observed from its first program read.
    for (matching, uses_library, later) in [
        (true, true, false),
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        let mut tree = base();
        put(
            &mut tree,
            "shadow/package.json",
            json!({"name":"typescript",
            "version":if matching {"5.9.3"} else {"different"}}),
        );
        put(
            &mut tree,
            "shadow/lib/lib.dom.d.ts",
            "declare function fetch(input: string): unknown;\n",
        );
        put(&mut tree, "a/tsconfig.json", json!({"include":["."]}));
        if uses_library {
            put(
                &mut tree,
                "a/fetch.ts",
                "export function use() { return fetch('fixture'); }\n",
            );
        } else {
            for path in ["tsconfig.json", "a/tsconfig.json", "b/tsconfig.json"] {
                let mut config: Value = serde_json::from_str(&tree[path]).unwrap();
                no_library(&mut config);
                put(&mut tree, path, config);
            }
            put(
                &mut tree,
                "package.json",
                json!({"name":"root","version":"1",
                "workspaces":["a","b","shadow"]}),
            );
            put(
                &mut tree,
                "shadow/lib/lib.dom.d.ts",
                "export declare function fetch(input: string): number;\n",
            );
            put(
                &mut tree,
                "shadow/use.ts",
                "import { fetch } from './lib/lib.dom';\nimport { body } from './body';\n\
                 export function use() { body(); return fetch('fixture'); }\n",
            );
            put(&mut tree, "shadow/body.ts", function("body"));
            let mut config = json!({"include":["lib/lib.dom.d.ts","body.ts","use.ts"]});
            no_library(&mut config);
            put(&mut tree, "shadow/tsconfig.json", config);
        }
        if later {
            put(
                &mut tree,
                "tsconfig.json",
                json!({"include":["root.ts"],"compilerOptions":{"noLib":true}}),
            );
            put(
                &mut tree,
                "a/tsconfig.json",
                json!({"include":[],"references":[
                {"path":"./tsconfig.first.json"},{"path":"./tsconfig.last.json"}]}),
            );
            put(
                &mut tree,
                "a/tsconfig.first.json",
                json!({"include":["one.ts"],"compilerOptions":{"noLib":true}}),
            );
            put(
                &mut tree,
                "a/tsconfig.last.json",
                json!({"include":["fetch.ts"]}),
            );
        }
        let world = real_world(&tree, availability)?;
        let run = world.imported("restricted");
        if matching && uses_library {
            assert_eq!(
                run.reply["packageProjects"]["skipTotals"]["identity"], 1,
                "{}",
                run.reply
            );
            assert!(!world.covered().contains(&"a/fetch.ts".into()));
            skipped_call_has_no_target(
                &world,
                "a/fetch.ts",
                "use",
                "shadow/lib/lib.dom.d.ts::fetch",
            );
        } else {
            assert_eq!(
                run.reply["packageProjects"]["skipTotals"],
                json!({}),
                "{}",
                run.reply
            );
            if uses_library {
                external_call_has_no_local_target(
                    &world,
                    "a/fetch.ts",
                    "use",
                    "fetch",
                    "shadow/lib/lib.dom.d.ts::fetch",
                );
            } else {
                assert_eq!(run.reply["packageProjects"]["tried"], 3);
                assert_eq!(
                    world.binding("shadow/use.ts", "fetch"),
                    ("resolved".into(), Some("shadow/lib/lib.dom.d.ts".into()))
                );
                let mut mcp = world.mcp();
                declaration_only_incoming(
                    &world,
                    &section(&mut mcp, "shadow/lib/lib.dom.d.ts::fetch", "callers"),
                    "shadow/use.ts",
                    "shadow/lib/lib.dom.d.ts",
                );
                assert_eq!(
                    world.binding("shadow/use.ts", "body"),
                    ("resolved".into(), Some("shadow/body.ts".into()))
                );
                body_backed_incoming(
                    &world,
                    &section(&mut mcp, "shadow/body.ts::body", "callers"),
                    "shadow/use.ts",
                    "shadow/body.ts",
                );
            }
        }
        b_keeps_its_target(&world);
    }
    // An ancestor @types directory is outside the materialized checkout; neither its
    // existence nor a match alone skips a package that doesn't name the shared identity.
    for matching in [false, true] {
        let mut tree = base();
        put(
            &mut tree,
            "shadow/package.json",
            json!({"name":"@types/outside",
            "version":if matching {"1"} else {"2"}}),
        );
        put(
            &mut tree,
            "shadow/index.d.ts",
            "export declare function outside(): number;\n",
        );
        put(&mut tree, "a/tsconfig.json", json!({"include":["."]}));
        put(
            &mut tree,
            "a/use.ts",
            "export function use() { return outside(); }\n",
        );
        let world = real_world(&tree, availability)?;
        let types = support::state_dir(&world.checkout).join("node_modules/@types/outside");
        write(
            &types,
            "package.json",
            json!({"name":"@types/outside","version":"1"}).to_string(),
        );
        write(
            &types,
            "index.d.ts",
            "declare function outside(): number;\n",
        );
        let run = world.imported("restricted");
        if matching {
            assert_eq!(
                run.reply["packageProjects"]["skipTotals"]["identity"], 1,
                "{}",
                run.reply
            );
            assert!(!world.covered().contains(&"a/use.ts".into()));
            skipped_call_has_no_target(&world, "a/use.ts", "use", "shadow/index.d.ts::outside");
        } else {
            assert_eq!(run.reply["packageProjects"]["skipTotals"], json!({}));
            external_call_has_no_local_target(
                &world,
                "a/use.ts",
                "use",
                "outside",
                "shadow/index.d.ts::outside",
            );
        }
        b_keeps_its_target(&world);
    }
    authored_outside_identities(availability)?;
    skipped_observer_identities(availability)?;
    Some(())
}
real_case!(
    c14_shared_identities_skip_without_wrong_targets,
    c14_shared_identities_skip_without_wrong_targets_strict,
    identity_skips
);

fn file_bytes(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().to_str().unwrap().into(),
                    hex::encode(fs::read(path).unwrap()),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn c08_no_candidates_preserve_stock_command_files_and_output() {
    for variant in [
        "ts",
        "js",
        "widened",
        "preset",
        "default",
        "fallback",
        "explicit",
        "all-skipped",
    ] {
        for trust in ["restricted", "trusted"] {
            let mut tree = base();
            put(
                &mut tree,
                "package.json",
                json!({"name":"root","workspaces":[]}),
            );
            match variant {
                "js" => {
                    tree.remove("tsconfig.json");
                    put(&mut tree, "jsconfig.json", json!({"include":["root.ts"]}));
                }
                "widened" => {
                    put(&mut tree, "tsconfig.json", json!({"files":["root.ts"]}));
                }
                "preset" => {
                    put(
                        &mut tree,
                        "tsconfig.json",
                        json!({"extends":"preset","include":["root.ts"]}),
                    );
                    put(
                        &mut tree,
                        "node_modules/preset/tsconfig.json",
                        json!({"compilerOptions":{"target":"es2022"}}),
                    );
                }
                "fallback" => {
                    put(&mut tree, "tsconfig.json", json!({"extends":"missing"}));
                }
                "default" => {
                    tree.remove("tsconfig.json");
                }
                "all-skipped" => {
                    put(
                        &mut tree,
                        "package.json",
                        json!({"name":"root","workspaces":["a","b"]}),
                    );
                    put(&mut tree, "a/tsconfig.json", "{");
                    put(&mut tree, "b/tsconfig.json", "{");
                }
                "ts" | "explicit" => {}
                _ => unreachable!(),
            }
            let world = World::new(&tree, true, &[]);
            world.mode(json!({}));
            let extra = if variant == "explicit" {
                vec!["--ts-project", "generated"]
            } else {
                Vec::new()
            };
            let planned = world.plan(trust, &extra);
            assert_eq!(
                planned["inputs"]["packageProjects"]["table"]["candidates"],
                json!([])
            );
            let mut prepared = world.prepared(if trust == "trusted" {
                TrustProfile::Trusted
            } else {
                TrustProfile::Restricted
            });
            if variant == "explicit" {
                // The same public stock settings path, with the explicit override, as main.
                let mut request = PlanRequest {
                    version: 1,
                    producer: PRODUCER.into(),
                    trust_profile: prepared.row.trust,
                    limits: prepared.limits,
                    executable: None,
                    environment: detect::Environment {
                        path: world
                            .environment
                            .iter()
                            .find(|(name, _)| name == "PATH")
                            .unwrap()
                            .1
                            .clone(),
                        home: world.checkout.home.display().to_string(),
                        ..Default::default()
                    },
                    settings: Default::default(),
                };
                request.settings.typescript_project =
                    Some(trellis::producer::settings::TsProject::Generated);
                prepared = plan::prepare(&world.store(), &request, None).unwrap();
            }
            let stock_settings: Vec<_> = prepared
                .settings
                .iter()
                .filter(|setting| setting.name != "typescript.packageProjects")
                .cloned()
                .collect();
            let stock = plan::build(&plan::Parts {
                workspace: world.checkout.root.to_str().unwrap(),
                row: prepared.row,
                pin: &prepared.pin,
                resolution: &prepared.resolution,
                declared: &prepared.declared,
                stub: None,
                basis: &prepared.basis,
                rules: &prepared.rules,
                settings: &stock_settings,
                limits: prepared.limits,
                run_dir: planned["output"]["runDirectory"].as_str().unwrap(),
            });
            for field in [
                "command",
                "generation",
                "policy",
                "runtimeExecutables",
                "limits",
            ] {
                assert_eq!(planned[field], stock[field], "{variant}/{trust}: {field}");
            }
            for field in [
                "generatedConfig",
                "config",
                "dependencyManifests",
                "omitted",
            ] {
                assert_eq!(
                    planned["inputs"][field], stock["inputs"][field],
                    "{variant}/{trust}: {field}"
                );
            }
            let expected = tempfile::tempdir().unwrap();
            let store = world.store();
            store
                .with_native_reader(store.index_baseline().unwrap(), |reader| {
                    worktree::materialize(
                        reader,
                        &prepared.rules,
                        expected.path(),
                        &AtomicBool::new(false),
                    )
                })
                .unwrap();
            let run = world.run_hash_options(
                trust,
                &extra,
                planned["planSha256"].as_str().unwrap(),
                || {},
            );
            assert_eq!(run.reply["outcome"], "imported", "{}", run.reply);
            let dumped: Value =
                serde_json::from_slice(&fs::read(world.scratch.path().join("dump.json")).unwrap())
                    .unwrap();
            assert_eq!(
                dumped["files"],
                json!(file_bytes(&expected.path().join("worktree"))),
                "{variant}/{trust}"
            );
            assert_eq!(dumped["packageInputs"], false);
            let id = run.reply["runId"].as_str().unwrap();
            let argv: Vec<_> = planned["command"]["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap().replace("{runId}", id))
                .collect();
            assert_eq!(dumped["argv"], json!(&argv[2..]));
            assert_eq!(dumped["execArgv"], json!([argv[1]]));
            assert!(run.report.is_none());
            let mode: Value =
                serde_json::from_slice(&fs::read(world.scratch.path().join("mode.json")).unwrap())
                    .unwrap();
            assert_eq!(
                hex::encode(run.raw.unwrap().write_to_bytes().unwrap()),
                mode["artifact"]
            );
            assert_eq!(run.reply["packageProjects"]["tried"], 0);
            if variant == "all-skipped" {
                assert_eq!(run.reply["packageProjects"]["skipTotals"]["config"], 2);
            }
        }
    }
    // Detection still refuses an installed wrong version; it must not be admitted through
    // the package wrapper merely because the fake process could emit pinned metadata.
    let world = World::new(&base(), true, &[]);
    write(
        world.scratch.path(),
        "lib/node_modules/@sourcegraph/scip-typescript/package.json",
        json!({"name":"@sourcegraph/scip-typescript","version":"0.4.1"}).to_string(),
    );
    let output = world
        .command("plan", &["--trust", "restricted"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("producer_unavailable"));
    assert!(records(&world).is_empty());
}

#[test]
fn c18_all_skipped_results_survive_run_cleanup_and_explicit_status() {
    let mut tree = Tree::new();
    put(
        &mut tree,
        "package.json",
        json!({"name":"root","workspaces":["packages/*"]}),
    );
    put(&mut tree, "tsconfig.json", json!({"include":["root.ts"]}));
    put(&mut tree, "root.ts", function("root"));
    for n in 0..21 {
        put(
            &mut tree,
            &format!("packages/p{n:02}/package.json"),
            json!({"name":format!("p{n}")}),
        );
        if n == 20 {
            put(
                &mut tree,
                &format!("packages/p{n:02}/tsconfig.json"),
                json!({"extends":"missing-preset","include":["."]}),
            );
        } else {
            put(&mut tree, &format!("packages/p{n:02}/tsconfig.json"), "{");
        }
        put(
            &mut tree,
            &format!("packages/p{n:02}/source.ts"),
            function("source"),
        );
    }
    let world = World::new(&tree, true, &[]);
    world.mode(json!({}));
    let plan = world.plan("restricted", &[]);
    assert_eq!(
        plan["inputs"]["packageProjects"]["table"]["candidates"],
        json!([])
    );
    let expected_skip_totals = json!({"config":20,"preset":1});
    let planned = &plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["name"] == "typescript.packageProjects")
        .unwrap()["value"];
    assert_eq!(planned["skipTotals"], expected_skip_totals);
    let run = world.imported("restricted");
    let summary = &run.reply["packageProjects"];
    assert_eq!(summary["tried"], 0);
    assert_eq!(summary["configs"], 21);
    assert_eq!(summary["skipTotals"], expected_skip_totals);
    assert_eq!(planned["skipped"], summary["skipped"]);
    let skipped = summary["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 20);
    for (n, skip) in skipped.iter().enumerate() {
        assert_eq!(skip["path"], format!("packages/p{n:02}"));
        assert_eq!(skip["reason"], "config");
        assert!(skip["detail"].as_str().unwrap().chars().count() <= 200);
    }
    let dir = support::state_dir(&world.checkout)
        .join("runs")
        .join(run.reply["runId"].as_str().unwrap());
    assert!(!dir.join("producer-config").exists());
    assert!(
        dir.join("out").exists(),
        "the selected run keeps its import inputs"
    );
    let dump: Value =
        serde_json::from_slice(&fs::read(world.scratch.path().join("dump.json")).unwrap()).unwrap();
    assert_eq!(dump["packageInputs"], false);
    assert_eq!(dump["table"], Value::Null);
    assert!(run.report.is_none());
    let mut replacement = run.raw.as_ref().unwrap().clone();
    replacement
        .metadata
        .as_mut()
        .unwrap()
        .tool_info
        .as_mut()
        .unwrap()
        .arguments
        .push("superseding-run".into());
    world.mode(json!({"artifact":hex::encode(replacement.write_to_bytes().unwrap())}));
    let newer = world.imported("restricted");
    assert_ne!(newer.reply["runId"], run.reply["runId"]);
    assert_eq!(
        world.selected().1["generation"]["generationId"],
        newer.reply["runId"]
    );
    trellis::testing::wait_until("superseded run's terminal cleanup", || {
        !dir.join("out").exists() && !dir.join("batch").exists() && !dir.join("snapshot").exists()
    });
    assert!(
        fs::read_dir(&dir)
            .unwrap()
            .all(|entry| entry.unwrap().file_name() == "run.json")
    );
    let original = world.status(Some(run.reply["runId"].as_str().unwrap()));
    assert_eq!(original["run"]["state"], "done");
    assert_eq!(
        original["run"]["packageProjects"]["skipTotals"],
        expected_skip_totals
    );
    assert_eq!(original["run"]["packageProjects"], *summary);
    assert_eq!(original["run"]["coverage"], run.reply["coverage"]);
}

#[test]
fn c12_fatal_bounds_and_writes_preserve_selected_evidence() {
    let mut tree = base();
    put(
        &mut tree,
        "root.ts",
        "export function root() { return 1; }\nexport function caller() { return root(); }\n",
    );
    let world = World::new(
        &tree,
        true,
        &[(
            "TRELLIS_TEST_PRODUCER_LIMITS".into(),
            json!({"artifactBytes":65536,"graceMs":20,"sampleMs":10}).to_string(),
        )],
    );
    world.mode(json!({}));
    let seed = world.imported("restricted");
    assert_eq!(
        world.binding("root.ts", "root"),
        ("resolved".into(), Some("root.ts".into()))
    );
    let selected = world.selected();
    let head = world.status(None)["head"].clone();
    let coverage = seed.reply["coverage"].clone();
    let mut mcp = world.mcp();
    let answer = section(&mut mcp, "root.ts::root", "callers");
    assert_eq!(
        answer["meta"]["native"]["incoming"]["completeness"]["boundSites"], 1,
        "{answer}"
    );
    for (name, mode, expected) in [
        ("EIO", json!({"fault":"EIO"}), "producer_failed"),
        ("ENOSPC", json!({"fault":"ENOSPC"}), "producer_failed"),
        ("output", json!({"fault":"output"}), "producer_failed"),
        ("report", json!({"fault":"report"}), "producer_failed"),
        (
            "missing",
            json!({"fault":"missingReport"}),
            "producer_output_invalid",
        ),
        (
            "malformed",
            json!({"fault":"malformedReport"}),
            "producer_output_invalid",
        ),
        (
            "arithmetic",
            json!({"report":{"version":1,"authored":"documents","tried":3,
            "configs":2,"nothingToAdd":2,"ran":[],"skipped":[]}}),
            "producer_output_invalid",
        ),
        ("nonzero", json!({"exit":1}), "producer_failed"),
        (
            "exit1-missing",
            json!({"exit":1,"fault":"missingReport"}),
            "producer_failed",
        ),
        (
            "exit1-malformed",
            json!({"exit":1,"fault":"malformedReport"}),
            "producer_failed",
        ),
        (
            "exit1-invalid",
            json!({"exit":1,"report":{"version":1,"authored":"empty","tried":1,
            "configs":2,"nothingToAdd":0,"ran":[],"skipped":[]}}),
            "producer_failed",
        ),
        (
            "exit2-complete",
            json!({"exit":2,"report":{"version":1,"authored":"empty","tried":2,
            "configs":2,"nothingToAdd":0,"ran":[],"skipped":[["a","config","invalid module"],["b","config","invalid module"]]}}),
            "producer_failed",
        ),
        (
            "completed-empty",
            json!({"exit":1,"report":{"version":1,"authored":"empty","tried":2,
            "configs":2,"nothingToAdd":0,"ran":[],"skipped":[["a","config","invalid module"],["b","config","invalid module"]]}}),
            "producer_failed",
        ),
        ("artifact", json!({"grow":65537}), "limit_exceeded"),
        (
            "memory",
            json!({"observedRssBytes":9_u64*1024*1024*1024,"hang":true}),
            "limit_exceeded",
        ),
        ("timeout", json!({"hang":true}), "timed_out"),
    ] {
        world.mode(mode);
        let extra = if name == "timeout" {
            vec!["--timeout-secs", "1"]
        } else {
            Vec::new()
        };
        let plan = world.plan("restricted", &extra);
        let run = world.run_hash_options(
            "restricted",
            &extra,
            plan["planSha256"].as_str().unwrap(),
            || {},
        );
        assert_eq!(run.reply["state"], "failed", "{name}: {}", run.reply);
        assert!(
            run.reply["errorCode"]
                .as_str()
                .unwrap()
                .starts_with(expected),
            "{name}: {}",
            run.reply
        );
        assert!(run.reply["import"].is_null(), "{name}: {}", run.reply);
        if name == "completed-empty" {
            let summary = &run.reply["packageProjects"];
            assert_eq!(summary["tried"], 2);
            assert_eq!(summary["configs"], 2);
            assert_eq!(summary["authored"], "empty");
            assert_eq!(summary["skipTotals"], json!({"config":2}));
            assert_eq!(
                world.status(Some(run.reply["runId"].as_str().unwrap()))["run"]["packageProjects"],
                *summary
            );
        } else if name.starts_with("exit1-") || name == "exit2-complete" || name == "nonzero" {
            assert_eq!(run.reply["packageProjects"]["tried"], 0, "{name}");
            assert!(run.reply["packageProjects"]["authored"].is_null(), "{name}");
        }
        assert_eq!(
            world.selected(),
            selected,
            "{name}: changed the selected descriptor"
        );
        assert_eq!(world.status(None)["head"], head, "{name}: moved the head");
        let status = world.status(None);
        let producer = status["producers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|producer| producer["name"] == PRODUCER)
            .unwrap();
        assert_eq!(
            producer["coverage"], coverage,
            "{name}: changed prior coverage"
        );
        assert_eq!(
            world.binding("root.ts", "root"),
            ("resolved".into(), Some("root.ts".into()))
        );
        assert_eq!(
            section(&mut mcp, "root.ts::root", "callers"),
            answer,
            "{name}: changed the live answer"
        );
    }
}

fn auto_environment() -> Vec<(String, String)> {
    vec![
        support::native_watcher(),
        support::auto_intervals(50, 0, 200),
    ]
}

fn records(world: &World) -> Vec<Value> {
    let entries = match fs::read_dir(support::state_dir(&world.checkout).join("runs")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!("read ordinary run records: {error}"),
    };
    let mut records: Vec<Value> = entries
        .filter_map(|entry| {
            // A new run is built in a folder next to the others and then renamed, so a listed
            // folder may have no record yet, or may be gone.
            match fs::read(entry.unwrap().path().join("run.json")) {
                Ok(record) => Some(serde_json::from_slice(&record).unwrap()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("read a run record: {error}"),
            }
        })
        .collect();
    records.sort_by_key(|record| record["createdAt"].as_u64());
    records
}

fn auto_status(status: &Value) -> &Value {
    &status["producers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == PRODUCER)
        .unwrap()["autoRun"]
}

fn settle_auto(world: &World, minimum: usize) -> Vec<Value> {
    let mut ended = Vec::new();
    trellis::testing::wait_until("the ordinary automatic owner imported and settled", || {
        // The first automatic run may use the same one-shot exit hook as the manual run.
        // Releasing that producer is a test ordering signal, never a completion timeout.
        if world.exited.with_extension("ready").exists() {
            let _ = UnixStream::connect(&world.exited);
        }
        ended = records(world)
            .into_iter()
            .filter(|record| record["origin"] == "auto" && record["finishedAt"].is_u64())
            .collect();
        for record in &ended {
            assert_eq!(
                record["outcome"], "imported",
                "automatic run failed: {record}"
            );
        }
        let status = world.status(None);
        ended.len() >= minimum
            && auto_status(&status)["enabled"] == true
            && auto_status(&status)["state"] == "idle"
            && auto_status(&status)["reason"].is_null()
            && auto_status(&status)["dueSince"].is_null()
            && status["activeRun"].is_null()
    });
    let output = world
        .checkout
        .cli()
        .args(["test-settled", "--workspace"])
        .arg(&world.checkout.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ended
}

#[test]
fn c19_plan_acceptance_freezes_presets_without_expanding_approval() {
    let mut tree = base();
    put(
        &mut tree,
        "a/tsconfig.json",
        json!({"extends":"preset","include":["."]}),
    );
    put(
        &mut tree,
        "node_modules/preset/tsconfig.json",
        json!({"compilerOptions":{"target":"es2017"}}),
    );
    let world = World::new(&tree, true, &auto_environment());
    world.mode(json!({}));
    let first = world.plan("restricted", &[]);
    let before = world.prepared(TrustProfile::Restricted);
    let environment = world.declared_environment();
    let template = plan::template_sha256(&before, &environment);
    let preset = world
        .checkout
        .root
        .join("node_modules/preset/tsconfig.json");
    fs::write(&preset, r#"{"compilerOptions":{"target":"es2018"}}"#).unwrap();
    let output = world
        .command(
            "run",
            &[
                "--trust",
                "restricted",
                "--plan-sha256",
                first["planSha256"].as_str().unwrap(),
            ],
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("plan_changed"));
    assert!(
        records(&world).is_empty(),
        "a rejected plan must not launch"
    );
    let next = world.plan("restricted", &[]);
    assert_ne!(first["planSha256"], next["planSha256"]);
    let after = world.prepared(TrustProfile::Restricted);
    assert_eq!(plan::template_sha256(&after, &environment), template);
    let compiler_settings = |prepared: &plan::Prepared| -> Vec<Value> {
        prepared
            .settings
            .iter()
            .filter(|setting| setting.name != "typescript.packageProjects")
            .map(|setting| json!({"name":setting.name,"value":setting.value}))
            .collect()
    };
    assert_eq!(compiler_settings(&before), compiler_settings(&after));

    fs::remove_file(&world.preslot).unwrap();
    let run = world.run_hash("restricted", next["planSha256"].as_str().unwrap(), || {
        World::wait_hook(&world.preslot);
        fs::write(&preset, r#"{"compilerOptions":{"target":"es2022"}}"#).unwrap();
        World::release(&world.preslot);
    });
    assert_eq!(run.reply["outcome"], "imported", "{}", run.reply);
    let dumped: Value =
        serde_json::from_slice(&fs::read(world.scratch.path().join("dump.json")).unwrap()).unwrap();
    let frozen = dumped["overlay"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["to"] == "node_modules/preset/tsconfig.json")
        .unwrap();
    let bytes = hex::decode(frozen["bytes"].as_str().unwrap()).unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["compilerOptions"]["target"], "es2018");
    assert_eq!(dumped["table"], next["inputs"]["packageProjects"]["table"]);
    for overlay in dumped["overlay"].as_array().unwrap() {
        let expected = next["inputs"]["packageProjects"]["table"]["overlay"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["to"] == overlay["to"])
            .unwrap();
        assert_eq!(overlay["sha256"], expected["sha256"]);
    }
    let approval: Value = serde_json::from_slice(
        &fs::read(support::state_dir(&world.checkout).join("approvals/scip-typescript.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(approval["templateSha256"], template);
    assert_eq!(
        approval["request"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        ["environment", "executable", "limits"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    let status = world.status(Some(run.reply["runId"].as_str().unwrap()));
    assert_eq!(
        status["run"]["packageProjects"],
        run.reply["packageProjects"]
    );
    assert_eq!(status["run"]["coverage"], run.reply["coverage"]);
    assert_eq!(run.reply["packageProjects"]["tried"], 2);
    assert!(run.reply["coverage"]["documents"].as_u64().unwrap() > 0);

    support::enable_auto(&world.checkout.root, PRODUCER, "resident = true");
    settle_auto(&world, 0);
    let before_records = records(&world);
    let before_head = world.status(None)["head"].clone();
    let selected = world.selected();
    fs::write(&preset, r#"{"compilerOptions":{"target":"es2023"}}"#).unwrap();
    settle_auto(&world, 0);
    let status = world.status(None);
    assert_eq!(status["head"], before_head);
    assert_eq!(auto_status(&status)["state"], "idle", "{status}");
    assert!(auto_status(&status)["dueSince"].is_null());
    assert!(status["activeRun"].is_null());
    assert_eq!(
        records(&world),
        before_records,
        "preset-only edit launched a run"
    );
    assert_eq!(world.selected(), selected);
}

fn automatic_batch(availability: Availability) -> Option<()> {
    for adds_nothing in [false, true] {
        let mut tree = base();
        if adds_nothing {
            put(
                &mut tree,
                "tsconfig.json",
                json!({"include":["**/*"],"compilerOptions":{
                "baseUrl":".","paths":{"selector":["b/two.ts"]}}}),
            );
        }
        let world = real_world_extra(&tree, availability, &auto_environment())?;
        let first_plan = world.plan("restricted", &[]);
        let candidates = first_plan["inputs"]["packageProjects"]["table"]["candidates"].clone();
        assert_eq!(candidates, json!(["a", "b"]));
        let manual = world.imported("restricted");
        if adds_nothing {
            assert_eq!(manual.reply["packageProjects"]["nothingToAdd"], 2);
        }
        support::enable_auto(&world.checkout.root, PRODUCER, "resident = true");
        let settled = settle_auto(&world, 0);
        let count = settled.len();
        let before = world.status(None)["head"]["sourceRevision"].clone();
        write(
            &world.checkout.root,
            "b/two.ts",
            "export function who() { return 2; }\n",
        );
        trellis::testing::wait_until("captured edit moved the head", || {
            world.status(None)["head"]["sourceRevision"] != before
        });
        let ended = settle_auto(&world, count + 1);
        let record = ended.last().unwrap();
        assert_eq!(record["origin"], "auto");
        assert_eq!(
            record["resident"], "package_projects_require_batch",
            "{record}"
        );
        assert_eq!(
            record["packageProjects"]["batchReason"],
            "package_projects_require_batch"
        );
        assert_eq!(
            record["packageProjects"]["tried"],
            candidates.as_array().unwrap().len()
        );
        if adds_nothing {
            assert_eq!(record["packageProjects"]["nothingToAdd"], 2);
        }
        assert_eq!(
            world.plan("restricted", &[])["inputs"]["packageProjects"]["table"]["candidates"],
            candidates
        );
        let (_, descriptor) = world.selected();
        assert!(descriptor["delta"].is_null(), "{descriptor}");
        assert_eq!(descriptor["generation"]["generationId"], record["runId"]);
        assert_eq!(descriptor["sourceRevision"], record["sourceRevision"]);
        assert_eq!(descriptor["generation"]["origin"], "trellisRun");
        assert!(
            !descriptor["generation"]["runtime"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["name"] == "trellis-scip-typescript-driver")
        );
        assert_eq!(
            world.binding("b/use.ts", "who"),
            ("resolved".into(), Some("b/two.ts".into()))
        );
        assert!(world.covered().contains(&"b/two.ts".into()));
        println!(
            "E2E-EVIDENCE C20 automaticFullBatch=true addsNothing={adds_nothing} reason=package_projects_require_batch"
        );
    }
    Some(())
}
real_case!(
    c20_automatic_runs_use_same_packages_in_full_batch,
    c20_automatic_runs_use_same_packages_in_full_batch_strict,
    automatic_batch
);
