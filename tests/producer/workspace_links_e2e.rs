//! Workspace links tests using the pinned producer and imported evidence (#1978).

use crate::{producer_auto::Mcp, real, support};
use protobuf::Message;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;
use trellis::{
    producer::{
        ProducerName, TrustProfile, detect,
        plan::{self, LimitsRequest, PlanRequest},
        profiles::Target,
    },
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

pub(super) type Tree = BTreeMap<String, String>;

pub(super) fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub(super) fn fixture(name: &str) -> Tree {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/producer/workspace-links/integration")
        .join(format!("{name}.json"));
    let fixture: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(fixture["name"], name);
    serde_json::from_value(fixture["files"].clone()).unwrap()
}

/// The checkout of #2058, with `declare module` blocks in several packages and no root config, as
/// a Yarn workspace or an npm one.
pub(super) fn ambient_modules(yarn: bool) -> Tree {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resident-ts/ambient-modules");
    let mut tree = Tree::new();
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
                tree.insert(name.into(), fs::read_to_string(&path).unwrap());
            }
        }
    }
    if !yarn {
        tree.remove("yarn.lock");
        tree.remove(".yarnrc.yml");
    }
    tree
}

pub(super) fn base(schema: u32) -> Tree {
    // Include-only projects keep #1873's entry-file widening from turning package sources into
    // authored roots. The imported tests need to exercise the actual later package phase.
    BTreeMap::from([
        (
            "package.json".into(),
            json!({"name":"root","version":"1.0.0",
            "workspaces":["app","packages/*"]})
            .to_string(),
        ),
        (".yarnrc.yml".into(), "nodeLinker: node-modules\n".into()),
        (
            "tsconfig.json".into(),
            json!({"compilerOptions":{"module":"commonjs",
            "moduleResolution":"node10","target":"es2022"},"include":["app/use.ts"]})
            .to_string(),
        ),
        (
            "app/package.json".into(),
            json!({"name":"app","version":"1.0.0",
            "dependencies":{"@test/foo":"workspace:*"}})
            .to_string(),
        ),
        (
            "app/use.ts".into(),
            "import {who} from '@test/foo';\nexport function use() { return who(); }\n".into(),
        ),
        (
            "packages/foo/package.json".into(),
            json!({"name":"@test/foo","version":"1.0.0",
            "main":"src/index.ts"})
            .to_string(),
        ),
        (
            "packages/foo/tsconfig.json".into(),
            json!({"include":["src"]}).to_string(),
        ),
        (
            "packages/foo/src/index.ts".into(),
            "export function who() { return 1; }\n".into(),
        ),
        (
            "yarn.lock".into(),
            format!(
                "__metadata:\n  version: {schema}\n\n\
            \"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n\n\
            \"app@workspace:app\":\n  resolution: \"app@workspace:app\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n\n\
            \"@test/foo@workspace:*, @test/foo@workspace:packages/foo\":\n  resolution: \"@test/foo@workspace:packages/foo\"\n"
            ),
        ),
    ])
}

pub(super) struct World {
    pub checkout: support::Checkout,
    scratch: TempDir,
    pub environment: Vec<(String, String)>,
    exited: PathBuf,
}

pub(super) struct Run {
    pub reply: Value,
    pub artifact: Vec<u8>,
    pub report: Option<Value>,
    pub report_bytes: Option<Vec<u8>>,
}

impl World {
    pub(super) fn new(
        tree: &Tree,
        environment: Vec<(String, String)>,
        extra: &[(String, String)],
    ) -> Self {
        Self::new_with_setup(tree, environment, extra, |_| {})
    }

    pub(super) fn new_with_setup(
        tree: &Tree,
        environment: Vec<(String, String)>,
        extra: &[(String, String)],
        setup: impl FnOnce(&Path),
    ) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let exited = scratch.path().join("exited.sock");
        let mut daemon = vec![(
            "TRELLIS_TEST_PRODUCER_EXITED_SOCKET".into(),
            exited.display().to_string(),
        )];
        daemon.extend_from_slice(extra);
        let checkout = support::start_checkout(
            |root| {
                fs::create_dir(root.join(".git")).unwrap();
                for (path, text) in tree {
                    write(root, path, text);
                }
                setup(root);
            },
            &daemon,
        );
        Self {
            checkout,
            scratch,
            environment,
            exited,
        }
    }

    pub(super) fn real(tree: &Tree) -> Self {
        Self::real_extra(tree, &[])
    }

    fn real_extra(tree: &Tree, extra: &[(String, String)]) -> Self {
        let environment = real::real_producer_env();
        let mut env = detect::Environment::from_process().unwrap();
        env.path = environment
            .iter()
            .find(|(key, _)| key == "PATH")
            .unwrap()
            .1
            .clone();
        let declared = detect::Declared::new(&env).unwrap();
        let target = Target::Real(ProducerName::ScipTypescript);
        let resolution =
            detect::resolve_base(target, &target.pin().unwrap(), &declared, None, None)
                .expect("strict workspace links tests require installed scip-typescript 0.4.0");
        assert_eq!(resolution.verification.observed, "0.4.0");
        let home = tempfile::tempdir().unwrap();
        let compiler = Command::new(&resolution.node.as_ref().unwrap().path)
            .args(["-e", "const r=require('node:module').createRequire(process.argv[1]);process.stdout.write(r('typescript').version)"])
            .arg(&resolution.launcher).env_clear().envs(environment.clone())
            .env("HOME", home.path()).current_dir(home.path()).output().unwrap();
        assert!(compiler.status.success());
        let compiler_version = String::from_utf8(compiler.stdout).unwrap();
        assert_eq!(compiler_version, "5.9.3");
        println!(
            "E2E-EVIDENCE workspaceLinks producer={} typescript={compiler_version}",
            resolution.verification.observed
        );
        Self::new(tree, environment, extra)
    }

    pub(super) fn command(&self, verb: &str) -> Command {
        let mut command = self.checkout.cli();
        command
            .envs(self.environment.clone())
            .args(["producer", verb, "--workspace"])
            .arg(&self.checkout.root)
            .args(["--producer", "scip-typescript"]);
        command
    }

    pub(super) fn plan(&self) -> Value {
        crate::child::cli_json(
            &self
                .command("plan")
                .args(["--trust", "restricted"])
                .output()
                .unwrap(),
            "workspace links plan",
        )
    }

    pub(super) fn store(&self) -> Store {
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

    pub(super) fn prepared(&self) -> plan::Prepared {
        let mut environment =
            serde_json::to_value(detect::Environment::from_process().unwrap()).unwrap();
        for (key, value) in &self.environment {
            environment[key] = json!(value);
        }
        environment["HOME"] = json!(self.checkout.home);
        plan::prepare(
            &self.store(),
            &PlanRequest {
                version: 1,
                producer: "scip-typescript".into(),
                trust_profile: TrustProfile::Restricted,
                limits: LimitsRequest {
                    timeout_secs: 1800,
                    memory_mib: 8192,
                },
                executable: None,
                environment: serde_json::from_value(environment).unwrap(),
                settings: Default::default(),
            },
            None,
        )
        .unwrap()
    }

    pub(super) fn run(&self) -> Run {
        let run = self.run_result();
        assert_eq!(run.reply["outcome"], "imported", "{}", run.reply);
        run
    }

    fn run_result(&self) -> Run {
        let plan = self.plan();
        let runs = support::state_dir(&self.checkout).join("runs");
        let before: std::collections::BTreeSet<_> = fs::read_dir(&runs)
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path())
            .collect();
        let mut child = self
            .command("run")
            .args([
                "--trust",
                "restricted",
                "--plan-sha256",
                plan["planSha256"].as_str().unwrap(),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        trellis::testing::wait_until("workspace links retained effort finished", || {
            self.exited.with_extension("ready").is_file() || child.try_wait().unwrap().is_some()
        });
        let held = self.exited.with_extension("ready").is_file();
        let dir = fs::read_dir(runs)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|dir| {
                if before.contains(dir) {
                    return false;
                }
                let record: Value =
                    serde_json::from_slice(&fs::read(dir.join("run.json")).unwrap()).unwrap();
                !held || record["state"] == "running"
            })
            .unwrap();
        let artifact = fs::read(dir.join("out/index.scip")).unwrap_or_default();
        let report_bytes = fs::read(dir.join("out/package-projects-report.json")).ok();
        let report = report_bytes
            .as_ref()
            .and_then(|bytes| serde_json::from_slice(bytes).ok());
        if held {
            UnixStream::connect(&self.exited).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!("workspace run: {}", String::from_utf8_lossy(&output.stderr))
        });
        assert_eq!(output.status.success(), reply["state"] == "done", "{reply}");
        let id = reply["runId"].as_str().unwrap();
        let status = crate::child::cli_json(
            &self
                .checkout
                .cli()
                .envs(self.environment.clone())
                .args(["producer", "status", "--workspace"])
                .arg(&self.checkout.root)
                .args(["--run", id])
                .output()
                .unwrap(),
            "workspace links status",
        );
        assert_eq!(status["run"]["packageProjects"], reply["packageProjects"]);
        if held {
            fs::remove_file(&self.exited).unwrap();
            fs::remove_file(self.exited.with_extension("ready")).unwrap();
        }
        Run {
            reply,
            artifact,
            report,
            report_bytes,
        }
    }

    pub(super) fn target(&self, path: &str, caller: &str, call: &str) -> Option<String> {
        let store = self.store();
        let pin = store.index_baseline().unwrap();
        let declarations = store
            .native_declarations_at(pin, "typescript", caller)
            .unwrap();
        let owner = declarations
            .iter()
            .find(|declaration| {
                declaration.document.path == path && declaration.name.as_deref() == Some(caller)
            })
            .unwrap();
        let callees =
            crate::callees::callees(&store, pin, Some("scip-typescript"), &owner.syntax_id)
                .unwrap();
        let rows = callees.named(call);
        assert_eq!(rows.len(), 1, "{path}::{caller}: {call}");
        let target = rows[0]
            .1
            .and_then(crate::callees::declared)
            .map(|(_, path)| path.to_owned());
        let mut mcp = Mcp::handshake(Mcp::start_in(
            &self.checkout,
            &[],
            self.scratch.path().join("mcp.stderr"),
        ));
        let answer = crate::producer_auto::explored(
            &mut mcp,
            &json!(format!("{path}::{caller}")),
            "callees",
        );
        let section = &answer["data"]["sections"][0];
        assert!(section["rows"].is_array(), "{answer}");
        let calls: Vec<_> = section["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["type"] == "outgoing_call" && row["row"]["calleeText"] == call)
            .collect();
        assert_eq!(calls.len(), 1, "{answer}");
        let binding = &calls[0]["row"]["binding"];
        if let Some(target) = &target {
            assert_eq!(binding["resolution"], "resolved", "{answer}");
            assert_eq!(binding["declaredTarget"]["kind"], "internal", "{answer}");
            assert_eq!(
                binding["declaredTarget"]["document"]["path"],
                target.as_str(),
                "{answer}"
            );
        } else {
            assert_ne!(binding["resolution"], "resolved", "{answer}");
            assert_ne!(binding["declaredTarget"]["kind"], "internal", "{answer}");
            if !section["meta"]["native"]["outgoing"]["completeness"]["unprovenSites"]
                .as_u64()
                .is_some_and(|count| count > 0)
            {
                // #1982 guards exclusion in callers. Callees may still display the producer's
                // external name; it must not exclude a captured, unemitted local declaration.
                assert_eq!(binding["resolution"], "external", "{answer}");
                let candidates = calls[0]["row"]["nativeCandidates"]["items"]
                    .as_array()
                    .unwrap();
                assert!(!candidates.is_empty(), "{answer}");
                for candidate in candidates {
                    let document = section["meta"]["native"]["documents"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|document| document["ref"] == candidate["doc"])
                        .unwrap();
                    let incoming = crate::producer_auto::explored(
                        &mut mcp,
                        &json!(format!(
                            "{}::{}",
                            document["document"]["path"].as_str().unwrap(),
                            candidate["name"].as_str().unwrap()
                        )),
                        "callers",
                    );
                    let incoming = &incoming["data"]["sections"][0];
                    let meta = &incoming["meta"]["native"]["incoming"];
                    assert!(
                        meta["completeness"]["unprovenSites"]
                            .as_u64()
                            .is_some_and(|count| count > 0),
                        "{incoming}"
                    );
                    assert_eq!(
                        meta["pointsElsewhereOmitted"].as_u64().unwrap_or(0),
                        0,
                        "{incoming}"
                    );
                    assert!(
                        meta["bindingMatches"]["noTarget"].as_u64().unwrap() > 0,
                        "{incoming}"
                    );
                    assert!(
                        incoming["rows"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|row| row["row"]["callId"] == calls[0]["row"]["callId"]
                                && row["row"]["binding"]["declaredTarget"]["kind"] != "internal"
                                && row["row"]["binding"]["resolution"] != "external"),
                        "{incoming}"
                    );
                }
            }
        }
        target
    }
}

fn c2(name: &str) {
    let tree = fixture(name);
    let (world, _scratch, trace) = preload(&tree, "");
    let planned = world.plan();
    assert_eq!(planned["inputs"]["packageProjects"]["table"]["version"], 2);
    let run = world.run();
    assert_eq!(
        fs::read_to_string(trace).unwrap().lines().count(),
        if name == "ignore" { 2 } else { 1 },
        "whole-run efforts for {name}"
    );
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    assert_eq!(
        run.reply["packageProjects"]["workspaceLinks"]["repeatReason"],
        if name == "ignore" {
            json!("reliedOn")
        } else {
            Value::Null
        }
    );
    let mut ordinary = tree;
    ordinary.remove(".yarnrc.yml");
    let control = World::real(&ordinary);
    control.run();
    assert_eq!(control.target("app/use.ts", "use", "who"), None);
    if name == "ignore" {
        assert!(
            run.report.is_none(),
            "a zero-candidate no-link repeat must stay stock"
        );
    }
}

macro_rules! c2_case {
    ($test:ident, $name:literal) => {
        #[test]
        #[ignore = "strict installed scip-typescript 0.4.0 / TypeScript 5.9.3 and imported MCP evidence"]
        fn $test() { c2($name); }
    };
}
c2_case!(pathslot_has_no_proven_target, "pathslot");
c2_case!(closure_has_no_proven_target, "closure");
c2_case!(closure_workspace_has_no_proven_target, "closure-workspace");
c2_case!(hoisting_has_no_proven_target, "hoisting");
c2_case!(round3_paths_has_no_proven_target, "round3-paths");
c2_case!(ignore_rechecked_by_capture_has_no_proven_target, "ignore");

macro_rules! schema_case {
    ($test:ident, $schema:literal) => {
        #[test]
        #[ignore = "strict installed scip-typescript 0.4.0 / TypeScript 5.9.3 and imported MCP evidence"]
        fn $test() {
            let world = World::real(&base($schema));
            let run = world.run();
            assert_eq!(world.target("app/use.ts","use","who"), Some("packages/foo/src/index.ts".into()));
            assert!(run.reply["packageProjects"]["workspaceLinks"]["bound"].as_u64().unwrap() > 0);
            assert!(run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
            let index = scip::types::Index::parse_from_bytes(&run.artifact).unwrap();
            assert!(index.documents.iter().any(|doc| doc.relative_path == "packages/foo/src/index.ts"));
        }
    };
}
schema_case!(workspace_call_target_yarn_schema_6, 6);
schema_case!(workspace_call_target_yarn_schema_8, 8);
schema_case!(workspace_call_target_yarn_schema_9, 9);
schema_case!(workspace_call_target_yarn_schema_10, 10);

fn identity_tree(kind: &str) -> Tree {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/src/index.ts".into(),
        "export {who} from '../inner';\n".into(),
    );
    tree.insert(
        "packages/foo/inner/package.json".into(),
        json!({"name":"shared","version":"1.0.0"}).to_string(),
    );
    tree.insert(
        "packages/foo/inner/index.ts".into(),
        "export function who() { return 5; }\n".into(),
    );
    tree.insert(
        "twin/package.json".into(),
        json!({"name":"shared","version":"1.0.0"}).to_string(),
    );
    tree.insert(
        "twin/index.ts".into(),
        "export function who() { return 6; }\n".into(),
    );
    tree.insert(
        "packages/foo/tsconfig.json".into(),
        json!({"include":["src","inner"]}).to_string(),
    );
    let mut files = vec!["app/use.ts", "twin/index.ts"];
    match kind {
        "both" | "limit" | "join" => files.push("packages/foo/inner/index.ts"),
        "unrelated" => {
            tree.insert(
                "twin/index.ts".into(),
                "export function unrelated() { return 6; }\n".into(),
            );
        }
        "without" => {
            files.retain(|file| *file != "twin/index.ts");
            tree.remove("twin/index.ts");
            tree.remove("twin/package.json");
        }
        "stopped" => {
            files.push("packages/foo/inner/index.ts");
            tree.insert(
                "packages/foo/inner/index.ts".into(),
                format!(
                    "export const sum = {};\nexport function who() {{ return 5; }}\n",
                    vec!["1"; 6000].join(" + ")
                ),
            );
        }
        "generic" => {
            tree.insert(
                "packages/foo/src/index.ts".into(),
                "export function same<T>(x:T):T { return x; }\n".into(),
            );
            tree.insert("app/use.ts".into(), "import {same} from '@test/foo'; import {box} from '../packages/foo/inner';\nexport function use() { return same(box).who(); }\n".into());
            for path in ["packages/foo/inner/index.ts", "twin/index.ts"] {
                tree.insert(
                    path.into(),
                    "export const box = {who() { return 5; }};\n".into(),
                );
            }
        }
        "constructor" => {
            tree.insert(
                "packages/foo/src/index.ts".into(),
                "export {Box} from '../inner';\n".into(),
            );
            tree.insert(
                "app/use.ts".into(),
                "import {Box} from '@test/foo';\nexport function use() { return new Box(); }\n"
                    .into(),
            );
            for path in ["packages/foo/inner/index.ts", "twin/index.ts"] {
                tree.insert(
                    path.into(),
                    "export class Box { constructor(public n = 1) {} }\n".into(),
                );
            }
        }
        "twinCall" => {
            let mut root: Value = serde_json::from_str(&tree["package.json"]).unwrap();
            root["dependencies"] = json!({"@test/foo":"workspace:*"});
            tree.insert("package.json".into(), root.to_string());
            let lock = tree.get_mut("yarn.lock").unwrap();
            *lock = lock.replace(
                "\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n",
                "\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n");
            tree.insert("twin/index.ts".into(), "import {who as other} from '@test/foo';\nexport function who() { return 6; }\nexport function use() { return other(); }\n".into());
        }
        "metaKeep" => {
            files.push("packages/foo/inner/index.ts");
            tree.insert(
                "packages/foo/src/index.ts".into(),
                "export {made} from '../inner';\n".into(),
            );
            tree.insert(
                "app/use.ts".into(),
                "import {made} from '@test/foo';\nexport function use() { return made.start(); }\n"
                    .into(),
            );
            tree.insert("packages/foo/inner/index.ts".into(), "function keep<T>(x:T):T { return x; }\nfunction f() { return 1; }\nexport const made = keep({start:f});\n".into());
            tree.insert(
                "twin/index.ts".into(),
                "function f() { return 2; }\nexport const other = {start:f};\n".into(),
            );
        }
        "metaMethod" => {
            tree.insert(
                "packages/foo/src/index.ts".into(),
                "export {X} from '../inner';\n".into(),
            );
            tree.insert("app/use.ts".into(), "import {X} from '@test/foo';\nexport function use() { return new X.Box().open(); }\n".into());
            tree.insert(
                "packages/foo/inner/index.ts".into(),
                "export const X = {Box:class Box {open() { return 1; }}};\n".into(),
            );
            tree.insert(
                "twin/index.ts".into(),
                "export const Y = {Box:class Box {open() { return 2; }}};\n".into(),
            );
        }
        _ => {}
    }
    if kind == "limit" {
        let mut source = String::new();
        for n in 0..10_001 {
            source.push_str(&format!("export function f{n:05}() {{ return {n}; }}\n"));
        }
        source.push_str("export function who() { return 5; }\n");
        tree.insert("packages/foo/inner/index.ts".into(), source);
    }
    if kind == "join" {
        tree.insert(
            "packages/foo/inner/index.ts".into(),
            "using who = Object.assign(() => 5, {[Symbol.dispose]() {}});\nexport {who};\n".into(),
        );
        tree.insert(
            "twin/index.ts".into(),
            "export const who = () => 6;\n".into(),
        );
    }
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{
        "module":"commonjs","moduleResolution":"node10","target":"es2022"},"include":files})
        .to_string(),
    );
    tree
}

fn authored_identity(kind: &str, repeat: bool, target: Option<&str>) {
    let (world, _scratch, trace) = preload(&identity_tree(kind), "");
    let run = world.run();
    assert_eq!(
        fs::read_to_string(trace).unwrap().lines().count(),
        if repeat { 2 } else { 1 },
        "whole-run efforts for {kind}: reply={} report={:?} definitions={:?}",
        run.reply,
        run.report,
        definition_inventory(&run)
    );
    let reason = &run.reply["packageProjects"]["workspaceLinks"]["repeatReason"];
    assert_eq!(
        reason,
        &if repeat {
            json!("identity")
        } else {
            Value::Null
        },
        "{kind}: {}",
        run.reply
    );
    let (path, call) = match kind {
        "constructor" => ("app/use.ts", "Box"),
        "twinCall" => ("twin/index.ts", "other"),
        "metaKeep" => ("app/use.ts", "start"),
        "metaMethod" => ("app/use.ts", "open"),
        _ => ("app/use.ts", "who"),
    };
    assert_eq!(
        world.target(path, "use", call),
        target.map(str::to_owned),
        "{kind}"
    );
    if repeat {
        assert_eq!(run.report.as_ref().unwrap()["version"], 1);
        assert_eq!(
            run.reply["packageProjects"]["workspaceLinks"]["bound"], 0,
            "discarded linked effort counts must not leak"
        );
    }
    if kind == "stopped" {
        let raw = scip::types::Index::parse_from_bytes(&run.artifact).unwrap();
        let twin = raw
            .documents
            .iter()
            .find(|doc| doc.relative_path == "twin/index.ts")
            .unwrap();
        let symbol = &twin
            .occurrences
            .iter()
            .find(|occ| occ.symbol_roles & 1 != 0 && occ.symbol.ends_with("who()."))
            .unwrap()
            .symbol;
        let real = raw
            .documents
            .iter()
            .find(|doc| doc.relative_path == "packages/foo/inner/index.ts")
            .unwrap();
        assert!(
            !real
                .occurrences
                .iter()
                .any(|occ| occ.symbol_roles & 1 != 0 && &occ.symbol == symbol),
            "the real document is present but its exact defining occurrence is absent"
        );
    }
}

macro_rules! identity_case {
    ($test:ident,$kind:literal,$repeat:literal,$target:expr) => {
        #[test]
        #[ignore = "strict pinned producer, pre-import identity and imported MCP target"]
        fn $test() {
            authored_identity($kind, $repeat, $target);
        }
    };
}
identity_case!(
    authored_reexport_twin_repeats_and_has_no_target,
    "twin",
    true,
    None
);
identity_case!(
    authored_missing_real_document_repeats_and_has_no_target,
    "twin",
    true,
    None
);
identity_case!(
    authored_generic_relative_type_twin_repeats_and_has_no_target,
    "generic",
    true,
    None
);
identity_case!(
    authored_constructor_twin_repeats_and_has_no_target,
    "constructor",
    true,
    None
);
identity_case!(
    authored_call_inside_twin_repeats_and_has_no_target,
    "twinCall",
    true,
    None
);
identity_case!(
    authored_definition_after_emission_stop_repeats_and_has_no_target,
    "stopped",
    true,
    None
);
identity_case!(
    authored_without_twin_has_correct_target,
    "without",
    false,
    Some("packages/foo/inner/index.ts")
);
identity_case!(
    both_authored_files_define_symbol_no_repeat_and_unproven,
    "both",
    false,
    None
);
identity_case!(
    same_name_version_only_without_shared_symbol_does_not_repeat,
    "unrelated",
    false,
    None
);
identity_case!(
    linked_keep_object_property_twin_does_not_repeat,
    "metaKeep",
    false,
    None
);
identity_case!(
    linked_object_method_twin_does_not_repeat,
    "metaMethod",
    false,
    None
);

#[test]
#[ignore = "strict pinned producer and imported MCP evidence"]
fn unemitted_member_definition_remains_unproven() {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/tsconfig.json".into(),
        "{ \"include\": [".into(),
    );
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(run.reply["packageProjects"]["skipTotals"]["config"], 1);
    assert!(run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

#[test]
#[ignore = "strict pinned producer and imported MCP evidence"]
fn missing_unignored_first_mapping_folder_still_binds() {
    let mut tree = base(10);
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022","baseUrl":".",
        "paths":{"@test/foo":["build/missing"]}},"include":["app/use.ts"]})
        .to_string(),
    );
    let world = World::real(&tree);
    let run = world.run();
    assert!(run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    assert_eq!(
        world.target("app/use.ts", "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
}

#[test]
#[ignore = "strict pinned producer and imported MCP evidence"]
fn ignored_first_mapping_folder_blocks_link() {
    let mut tree = base(10);
    tree.insert(".gitignore".into(), "build/\n".into());
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022","baseUrl":".",
        "paths":{"@test/foo":["build/missing"]}},"include":["app/use.ts"]})
        .to_string(),
    );
    let world = World::real(&tree);
    world.run();
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

fn preload(tree: &Tree, script: &str) -> (World, TempDir, PathBuf) {
    let scratch = tempfile::tempdir().unwrap();
    let trace = scratch.path().join("efforts");
    let loader = scratch.path().join("preload.cjs");
    fs::write(
        &loader,
        format!(
            "const fs=require('node:fs');\nfs.appendFileSync({},'effort\\n');\n{script}\n",
            serde_json::to_string(&trace).unwrap()
        ),
    )
    .unwrap();
    let world = World::real_extra(
        tree,
        &[(
            "TRELLIS_TEST_PACKAGE_PRELOAD".into(),
            loader.display().to_string(),
        )],
    );
    (world, scratch, trace)
}

// Save inputs before the driver installs any package overlay. A selected v1 repeat replaces
// the linked snapshot, so controls can restore the exact same paths, environment and argv.
const SNAPSHOT_INPUTS: &str = r#"
const path = require('node:path');
const table = process.argv.find(a => a.endsWith('/table.json'));
const run = path.dirname(path.dirname(path.dirname(table)));
const snapshot = path.join(__dirname, 'snapshot');
fs.rmSync(snapshot, {recursive:true, force:true});
fs.mkdirSync(snapshot);
for (const name of ['worktree', 'producer-config']) {
  fs.cpSync(path.join(run, name), path.join(snapshot, name), {recursive:true});
}
const execArgv = process.execArgv.filter((arg, i, args) =>
  arg !== '--require' && args[i - 1] !== '--require');
fs.writeFileSync(path.join(snapshot, 'command.json'), JSON.stringify({
  run, cwd:process.cwd(), argv:[process.execPath, ...execArgv, ...process.argv.slice(1)],
  env:process.env
}));
"#;

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let destination = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}

fn same_path_v1_control(scratch: &Path, baseline: Option<&Path>) -> (Vec<u8>, Vec<u8>) {
    let snapshot = scratch.join("snapshot");
    let spec: Value =
        serde_json::from_slice(&fs::read(snapshot.join("command.json")).unwrap()).unwrap();
    let run = Path::new(spec["run"].as_str().unwrap());
    let saved = tempfile::tempdir().unwrap();
    copy_tree(&run.join("out"), &saved.path().join("out"));
    for name in ["worktree", "producer-config", "home", "tmp", "out"] {
        let dir = run.join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        if snapshot.join(name).exists() {
            copy_tree(&snapshot.join(name), &dir);
        } else {
            fs::create_dir_all(dir).unwrap();
        }
    }
    let inputs = run.join("producer-config/package-projects");
    let mut table: Value =
        serde_json::from_slice(&fs::read(inputs.join("table.json")).unwrap()).unwrap();
    table["version"] = json!(1);
    table.as_object_mut().unwrap().remove("links");
    fs::write(inputs.join("table.json"), table.to_string()).unwrap();
    if let Some(baseline) = baseline {
        fs::copy(baseline, inputs.join("driver.cjs")).unwrap();
    }
    let argv: Vec<String> = serde_json::from_value(spec["argv"].clone()).unwrap();
    let environment: BTreeMap<String, String> =
        serde_json::from_value(spec["env"].clone()).unwrap();
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(spec["cwd"].as_str().unwrap())
        .env_clear()
        .envs(environment)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "same-path v1 control: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let artifact = fs::read(run.join("out/index.scip")).unwrap();
    let report = fs::read(run.join("out/package-projects-report.json")).unwrap();
    for name in ["worktree", "producer-config", "home", "tmp", "out"] {
        fs::remove_dir_all(run.join(name)).unwrap();
    }
    copy_tree(&saved.path().join("out"), &run.join("out"));
    (artifact, report)
}

#[test]
#[ignore = "strict pinned producer: a failed ordinary repeat retains its selection reason"]
fn failed_ordinary_repeat_keeps_reason_without_losing_effort_counts() {
    let (world, _scratch, trace) = preload(
        &identity_tree("twin"),
        "const p=process.argv.find(a=>a.endsWith('/table.json'));if(p&&JSON.parse(fs.readFileSync(p)).version===1)process.exit(17);",
    );
    let run = world.run_result();
    assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 2);
    assert_eq!(run.reply["state"], "failed", "{}", run.reply);
    assert!(run.reply["import"].is_null());
    assert_eq!(
        run.reply["packageProjects"]["workspaceLinks"]["repeatReason"],
        "identity"
    );
    assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 0);
    assert_eq!(run.reply["packageProjects"]["tried"], 0);
    assert!(run.artifact.is_empty());
    assert!(run.report.is_none());
}

#[test]
#[ignore = "strict pinned producer, complete limit rejection and real retained import"]
fn complete_limit_report_repeats_once_without_links() {
    let mut tree = base(10);
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022","baseUrl":".",
        "paths":{"@test/foo":["gen/x","made/x"]}},"include":["app/use.ts"]})
        .to_string(),
    );
    let (world, scratch, trace) = preload(
        &tree,
        "globalThis[Symbol.for('trellis.test.workspaceLinks')]={maxReliedOn:1};\n\
         process.on('exit',code=>{const p=process.argv.find(a=>a.endsWith('/package-projects-report.json'));if(p&&fs.existsSync(p)){const r=JSON.parse(fs.readFileSync(p));if(r.version===2)fs.writeFileSync(require('node:path').join(__dirname,'rejection.json'),JSON.stringify({code,report:r}));}});",
    );
    let run = world.run();
    let rejected: Value =
        serde_json::from_slice(&fs::read(scratch.path().join("rejection.json")).unwrap()).unwrap();
    assert_eq!(rejected["code"], 0);
    assert_eq!(rejected["report"]["links"]["rejected"], "limit");
    assert_eq!(rejected["report"]["links"]["reliedOn"], json!([]));
    assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 2);
    assert_eq!(
        run.reply["packageProjects"]["workspaceLinks"]["repeatReason"],
        "limit"
    );
    assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 0);
    assert_eq!(run.report.as_ref().unwrap()["version"], 1);
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

#[test]
#[ignore = "strict pinned producer; missing, malformed and incomplete reports cannot repeat"]
fn malformed_incomplete_or_fatal_effort_never_repeats() {
    for (index, script) in [
        "process.exit(17);",
        "const p=process.argv.find(a=>a.endsWith('/table.json'));if(p){const t=JSON.parse(fs.readFileSync(p));t.links.typescript='5.8.3';fs.writeFileSync(p,JSON.stringify(t));}",
        "const append=fs.appendFileSync;fs.appendFileSync=function(p,b,...r){if(String(p).endsWith('/out/index.scip')){append.call(this,p,Buffer.from(b).subarray(0,1),...r);const e=new Error('fixture append');e.code='EIO';throw e;}return append.call(this,p,b,...r);};",
        "process.on('exit',()=>{const p=process.argv.find(a=>a.endsWith('/package-projects-report.json'));if(p&&fs.existsSync(p))fs.unlinkSync(p);});",
        "process.on('exit',()=>{const p=process.argv.find(a=>a.endsWith('/package-projects-report.json'));if(p&&fs.existsSync(p))fs.writeFileSync(p,'{');});",
        "process.on('exit',()=>{const p=process.argv.find(a=>a.endsWith('/package-projects-report.json'));if(p&&fs.existsSync(p)){const r=JSON.parse(fs.readFileSync(p));delete r.links.reliedOn;fs.writeFileSync(p,JSON.stringify(r));}});",
    ].into_iter().enumerate() {
        let mut tree = base(10);
        if index == 2 {
            tree.insert("tsconfig.json".into(), json!({"include":["root.ts"]}).to_string());
            tree.insert("root.ts".into(), "export const root=1;\n".into());
            tree.insert("app/tsconfig.json".into(), json!({"compilerOptions":{
                "module":"commonjs","moduleResolution":"node10","target":"es2022"
            },"include":["."]}).to_string());
        }
        let (world, _scratch, trace) = preload(&tree, script);
        let run = world.run_result();
        assert_eq!(run.reply["state"], "failed", "{}", run.reply);
        assert!(run.reply["import"].is_null());
        assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 1);
        assert!(run.reply["packageProjects"]["workspaceLinks"].is_null());
    }
}

#[test]
#[ignore = "strict pinned producer, retained output and report bytes"]
fn unused_link_table_preserves_output_bytes() {
    let mut tree = base(10);
    tree.insert(
        "app/use.ts".into(),
        "export function use() { return 1; }\n".into(),
    );
    let (world, scratch, _trace) = preload(&tree, SNAPSHOT_INPUTS);
    let active = world.run();
    assert_eq!(
        active.reply["packageProjects"]["workspaceLinks"]["bound"],
        0
    );
    let (ordinary_bytes, _) = same_path_v1_control(scratch.path(), None);
    assert_eq!(active.artifact, ordinary_bytes);
    // Separately exercise the public no-links run; its metadata names a different run path.
    fs::remove_file(world.checkout.root.join(".yarnrc.yml")).unwrap();
    world.run();
}

fn entry(kind: &str) {
    let mut tree = base(10);
    let mut package: Value = serde_json::from_str(&tree["packages/foo/package.json"]).unwrap();
    let target = match kind {
        "types" => {
            package["main"] = json!("not-built.js");
            package["types"] = json!("src/index.ts");
            "packages/foo/src/index.ts"
        }
        "typesVersions" => {
            package["main"] = json!("missing.js");
            package["typesVersions"] = json!({"*":{"*":["src/index.ts"]}});
            "packages/foo/src/index.ts"
        }
        "exports" => {
            package["exports"] =
                json!({"./sub":{"types":"./src/index.ts","default":"./src/other.ts"}});
            tree.insert(
                "packages/foo/src/other.ts".into(),
                "export function who(){ return 2; }\n".into(),
            );
            tree.insert(
                "app/use.ts".into(),
                "import {who} from '@test/foo/sub';\nexport function use(){ return who(); }\n"
                    .into(),
            );
            tree.insert(
                "tsconfig.json".into(),
                json!({"compilerOptions":{"module":"esnext",
                "moduleResolution":"bundler","target":"es2022"},"include":["app/use.ts"]})
                .to_string(),
            );
            "packages/foo/src/index.ts"
        }
        "js" | "baseUrlJs" | "presetJs" => {
            package["main"] = json!("src/index.js");
            tree.remove("packages/foo/src/index.ts");
            tree.insert(
                "packages/foo/src/index.js".into(),
                "export function who(){ return 1; }\n".into(),
            );
            tree.insert(
                "packages/foo/tsconfig.json".into(),
                json!({"compilerOptions":{"allowJs":true},"include":["src"]}).to_string(),
            );
            let mut root: Value = serde_json::from_str(&tree["tsconfig.json"]).unwrap();
            root["compilerOptions"]["allowJs"] = json!(true);
            if kind == "baseUrlJs" {
                root["compilerOptions"]["baseUrl"] = json!(".");
            }
            tree.insert("tsconfig.json".into(), root.to_string());
            if kind == "presetJs" {
                tree.insert(
                    "app/use.ts".into(),
                    "import {who} from '@test/foo/src/index.js';\nexport function use(){ return who(); }\n".into(),
                );
                tree.insert(
                    "node_modules/preset/tsconfig.json".into(),
                    json!({"compilerOptions":{
                    "module":"commonjs","moduleResolution":"node10","target":"es2022",
                    "allowJs":true}})
                    .to_string(),
                );
                tree.insert(
                    "tsconfig.json".into(),
                    json!({"extends":"preset/tsconfig.json",
                    "include":["app/use.ts"]})
                    .to_string(),
                );
            }
            "packages/foo/src/index.js"
        }
        "x_types.gen" => {
            package["main"] = json!("src/x_types.gen");
            tree.insert(
                "packages/foo/src/x_types.gen.ts".into(),
                "export function who(){ return 1; }\n".into(),
            );
            "packages/foo/src/x_types.gen.ts"
        }
        "index.web" => {
            package["main"] = json!("src/index.web");
            let mut root: Value = serde_json::from_str(&tree["tsconfig.json"]).unwrap();
            root["compilerOptions"]["jsx"] = json!("preserve");
            tree.insert("tsconfig.json".into(), root.to_string());
            tree.insert(
                "packages/foo/tsconfig.json".into(),
                json!({"compilerOptions":{"jsx":"preserve"},"include":["src"]}).to_string(),
            );
            tree.insert(
                "packages/foo/src/index.web.tsx".into(),
                "export function who(){ return 1; }\n".into(),
            );
            "packages/foo/src/index.web.tsx"
        }
        "trailing" => {
            tree.insert(
                "app/use.ts".into(),
                "import {who} from '@test/foo/';\nexport function use(){ return who(); }\n".into(),
            );
            "packages/foo/src/index.ts"
        }
        _ => "packages/foo/src/index.ts",
    };
    let manifest = if kind == "exports" {
        // TypeScript tries conditions in manifest order, not lexicographic JSON-map order.
        package.as_object_mut().unwrap().remove("exports");
        let mut manifest = package.to_string();
        manifest.pop();
        manifest.push_str(
            r#","exports":{"./sub":{"types":"./src/index.ts","default":"./src/other.ts"}}}"#,
        );
        manifest
    } else {
        package.to_string()
    };
    tree.insert("packages/foo/package.json".into(), manifest);
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(
        world.target("app/use.ts", "use", "who"),
        Some(target.into()),
        "{kind}: {}; {:?}",
        run.reply,
        run.report
    );
    assert!(run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    if kind == "presetJs" {
        tree.get_mut("yarn.lock").unwrap().push_str(
            "\n\"@test/foo@npm:0.9.0\":\n  version: 0.9.0\n  resolution: \"@test/foo@npm:0.9.0\"\n",
        );
        let conflict = World::real(&tree);
        let plan = conflict.plan();
        assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 1);
        let run = conflict.run();
        assert!(run.reply["packageProjects"]["workspaceLinks"].is_null());
        assert_eq!(conflict.target("app/use.ts", "use", "who"), None);
    }
}

macro_rules! entry_case {
    ($test:ident,$kind:literal) => {
        #[test]
        #[ignore = "strict pinned TypeScript resolution and imported MCP target"]
        fn $test() {
            entry($kind);
        }
    };
}
entry_case!(workspace_entry_fields_use_typescript_resolution, "main");
entry_case!(workspace_types_field_uses_typescript_resolution, "types");
entry_case!(
    workspace_types_versions_use_typescript_resolution,
    "typesVersions"
);
entry_case!(
    workspace_exports_conditions_and_subpaths_use_typescript_resolution,
    "exports"
);
entry_case!(declared_js_member_uses_typescript_resolution, "js");
entry_case!(declared_js_member_keeps_link_with_base_url, "baseUrlJs");
entry_case!(root_supplied_preset_allows_declared_js_member, "presetJs");
entry_case!(x_types_gen_resolves_ts, "x_types.gen");
entry_case!(index_web_resolves_tsx, "index.web");
entry_case!(
    scoped_package_trailing_slash_matches_typescript_resolution,
    "trailing"
);

#[test]
#[ignore = "strict pinned producer, existing ordinary resolution control"]
fn ordinary_captured_mapping_is_not_counted_as_a_link() {
    let mut tree = base(10);
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022","baseUrl":".",
        "paths":{"@test/foo":["packages/foo/src/index.ts"]}},"include":["app/use.ts"]})
        .to_string(),
    );
    let world = World::real(&tree);
    let linked = world.run();
    assert_eq!(
        world.target("app/use.ts", "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
    assert_eq!(
        linked.reply["packageProjects"]["workspaceLinks"]["bound"],
        0
    );
    fs::remove_file(world.checkout.root.join(".yarnrc.yml")).unwrap();
    world.run();
    assert_eq!(
        world.target("app/use.ts", "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
}

#[test]
#[ignore = "strict pinned producer, duplicate captured identity and root/member imports"]
fn duplicate_captured_identity_blocks_root_and_member_imports() {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/test/fix/package.json".into(),
        json!({"name":"@test/foo","version":"1.0.0"}).to_string(),
    );
    tree.insert(
        "packages/foo/test/fix/index.ts".into(),
        "export function who(){return 2;}\n".into(),
    );
    let world = World::real(&tree);
    let plan = world.plan();
    assert!(
        plan["inputs"]["packageProjects"]["table"]["links"]["single"]
            .get("@test/foo")
            .is_none()
    );
    let run = world.run();
    assert!(run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

#[test]
#[ignore = "strict pinned producer; an active but unused zero-candidate table still runs the wrapper"]
fn unimported_link_table_still_forces_full_batch() {
    let mut tree = base(10);
    tree.remove("packages/foo/tsconfig.json");
    tree.insert(
        "app/use.ts".into(),
        "export function use(){return 1;}\n".into(),
    );
    let world = World::real(&tree);
    let planned = world.plan();
    assert_eq!(
        planned["inputs"]["packageProjects"]["table"]["candidates"],
        json!([])
    );
    let run = world.run();
    assert_eq!(run.report.as_ref().unwrap()["version"], 2);
    assert_eq!(
        run.reply["packageProjects"]["batchReason"],
        "workspace_links_require_batch"
    );
    assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 0);
    assert_eq!(run.reply["packageProjects"]["tried"], 0);
}

fn independent_definition_loss(kind: &str) {
    let world = World::real(&identity_tree(kind));
    let run = world.run();
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["bound"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "the independent import loss must follow a real linked call: {}",
        run.reply
    );
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null(),
        "both exact definitions precede the driver's identity check: {}",
        run.reply
    );
    let raw = scip::types::Index::parse_from_bytes(&run.artifact).unwrap();
    let definitions = |path: &str| -> std::collections::BTreeSet<String> {
        raw.documents
            .iter()
            .filter(|doc| doc.relative_path == path)
            .flat_map(|doc| &doc.occurrences)
            .filter(|occ| {
                occ.symbol_roles & 1 != 0
                    && (occ.symbol.ends_with("who().") || occ.symbol.ends_with("who."))
            })
            .map(|occ| occ.symbol.clone())
            .collect()
    };
    let real = definitions("packages/foo/inner/index.ts");
    let twin = definitions("twin/index.ts");
    assert_eq!(real.len(), 1, "{kind}: {:?}", definition_inventory(&run));
    assert_eq!(
        real, twin,
        "the real producer must define the same full symbol in both files"
    );
    if kind == "limit" {
        assert!(
            raw.documents
                .iter()
                .any(|doc| doc.relative_path == "packages/foo/inner/index.ts"
                    && doc.symbols.len() > 10_000)
        );
        let store = world.store();
        let native = store
            .native_declarations_at(store.index_baseline().unwrap(), "typescript", "who")
            .unwrap();
        for path in ["packages/foo/inner/index.ts", "twin/index.ts"] {
            assert!(
                native
                    .iter()
                    .any(|declaration| declaration.document.path == path),
                "the import-cap loss must not also be a native declaration loss: {path}"
            );
        }
    } else {
        assert!(
            raw.documents.iter().all(|doc| doc.symbols.len() < 10_000),
            "the JOIN loss is independent of import caps"
        );
        let store = world.store();
        let native = store
            .native_declarations_at(store.index_baseline().unwrap(), "typescript", "who")
            .unwrap();
        assert!(
            native
                .iter()
                .any(|decl| decl.document.path == "twin/index.ts")
        );
        assert!(
            !native
                .iter()
                .any(|decl| decl.document.path == "packages/foo/inner/index.ts"),
            "the using declaration supplies no matching measured declaration"
        );
    }
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

fn definition_inventory(run: &Run) -> Vec<(String, Vec<String>)> {
    scip::types::Index::parse_from_bytes(&run.artifact)
        .unwrap()
        .documents
        .into_iter()
        .map(|doc| {
            (
                doc.relative_path,
                doc.occurrences
                    .into_iter()
                    .filter(|occ| occ.symbol_roles & 1 != 0)
                    .map(|occ| occ.symbol)
                    .collect(),
            )
        })
        .collect()
}

#[test]
#[ignore = "strict producer: both definitions before L5b, one lost at the 10000-symbol import cap"]
fn definition_dropped_after_10000_symbols_remains_unproven() {
    independent_definition_loss("limit");
}

#[test]
#[ignore = "strict producer: both definitions before L5b, one without a matching native declaration"]
fn definition_dropped_by_join_remains_unproven() {
    independent_definition_loss("join");
}

fn imports_list(first: &str) {
    let mut tree = base(10);
    let mut app: Value = serde_json::from_str(&tree["app/package.json"]).unwrap();
    app["imports"] = json!({"#target":[first,"@test/foo"]});
    tree.insert("app/package.json".into(), app.to_string());
    tree.insert(
        "app/use.ts".into(),
        "import {who} from '#target';\nexport function use(){return who();}\n".into(),
    );
    tree.insert(
        "packages/bar/package.json".into(),
        json!({"name":"@test/bar","version":"1.0.0","main":"index.ts"}).to_string(),
    );
    tree.insert(
        "packages/bar/index.ts".into(),
        "export function who(){return 3;}\n".into(),
    );
    tree.get_mut("yarn.lock").unwrap().push_str(
        "\n\"@test/bar@workspace:packages/bar\":\n  resolution: \"@test/bar@workspace:packages/bar\"\n");
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"nodenext",
        "moduleResolution":"nodenext","target":"es2022"},"include":["app/use.ts"]})
        .to_string(),
    );
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["imports"]
            .as_u64()
            .is_some_and(|count| count > 0)
    );
}

macro_rules! imports_case {
    ($test:ident,$first:literal) => {
        #[test]
        #[ignore = "strict pinned TypeScript imports list and imported MCP refusal"]
        fn $test() {
            imports_list($first);
        }
    };
}
imports_case!(imports_list_member_first_has_no_link, "@test/foo");
imports_case!(imports_list_other_member_first_has_no_link, "@test/bar");
imports_case!(
    imports_list_external_package_first_has_no_link,
    "other-npm-pkg"
);

fn foreign_miss(preset: bool) {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/package.json".into(),
        json!({"name":"@test/foo","version":"1.0.0","main":"node_modules/other/index.js"})
            .to_string(),
    );
    tree.insert(
        "packages/foo/index.ts".into(),
        "export function who(){return 3;}\n".into(),
    );
    if preset {
        tree.insert(
            "tsconfig.json".into(),
            json!({"include":["root.ts"]}).to_string(),
        );
        tree.insert("root.ts".into(), "export const root=1;\n".into());
        tree.insert(
            "app/tsconfig.json".into(),
            json!({"compilerOptions":{"module":"commonjs",
            "moduleResolution":"node10","target":"es2022"},"include":["."]})
            .to_string(),
        );
        tree.insert(
            "packages/foo/tsconfig.json".into(),
            json!({"extends":"preset/tsconfig.json","include":["."]}).to_string(),
        );
        tree.insert(
            "packages/foo/node_modules/preset/tsconfig.json".into(),
            json!({"compilerOptions":{"module":"commonjs",
            "moduleResolution":"node10","target":"es2022"}})
            .to_string(),
        );
    }
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["otherPackageMiss"]
            .as_u64()
            .is_some_and(|count| count > 0)
    );
}

#[test]
#[ignore = "strict pinned producer: another package's miss is not proof"]
fn other_name_node_modules_miss_refuses_link() {
    foreign_miss(true);
}

#[test]
#[ignore = "strict pinned producer: another package's miss is not proof even without that directory"]
fn other_name_node_modules_miss_refuses_link_without_directory_on_disk() {
    foreign_miss(false);
}

#[test]
#[ignore = "strict pinned producer: contextual ambient declaration and imported declared target"]
fn linked_member_ambient_declaration_applies() {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/src/index.ts".into(),
        "declare global { function workspaceAmbient(): string; }\nexport {};\n".into(),
    );
    tree.insert(
        "app/use.ts".into(),
        "import '@test/foo';\nexport function use(){return workspaceAmbient();}\n".into(),
    );
    let world = World::real(&tree);
    let run = world.run();
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["bound"]
            .as_u64()
            .unwrap()
            > 0
    );
    let raw = scip::types::Index::parse_from_bytes(&run.artifact).unwrap();
    let doc = raw
        .documents
        .iter()
        .find(|doc| doc.relative_path == "app/use.ts")
        .unwrap();
    assert!(
        doc.occurrences
            .iter()
            .any(|occ| occ.symbol.ends_with("workspaceAmbient().")
                && !occ.symbol.starts_with("local ")),
        "the linked ambient declaration must affect the program"
    );
    assert_eq!(
        world.target("app/use.ts", "use", "workspaceAmbient"),
        Some("packages/foo/src/index.ts".into()),
        "the linked ambient declaration is the declared target"
    );
    let store = world.store();
    let pin = store.index_baseline().unwrap();
    let declarations = store
        .native_declarations_at(pin, "typescript", "workspaceAmbient")
        .unwrap();
    let target = declarations
        .iter()
        .find(|declaration| {
            declaration.document.path == "packages/foo/src/index.ts"
                && declaration.name.as_deref() == Some("workspaceAmbient")
        })
        .unwrap();
    let callers = store
        .native_declarations_at(pin, "typescript", "use")
        .unwrap();
    let caller = callers
        .iter()
        .find(|declaration| {
            declaration.document.path == "app/use.ts" && declaration.name.as_deref() == Some("use")
        })
        .unwrap();
    let mut mcp = Mcp::handshake(Mcp::start_in(
        &world.checkout,
        &[],
        world.scratch.path().join("ambient-mcp.stderr"),
    ));
    let answer = crate::producer_auto::explored(&mut mcp, &json!(target.syntax_id), "callers");
    let section = &answer["data"]["sections"][0];
    let rows: Vec<_> = section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["type"] == "incoming_call" && row["row"]["ownerSyntaxId"] == caller.syntax_id
        })
        .collect();
    assert_eq!(rows.len(), 1, "{answer}");
    let row = &rows[0]["row"];
    assert_eq!(
        row["binding"]["declaredTarget"],
        json!({"kind":"internal","document":target.document,
            "revisionId":target.revision_id,"syntaxId":target.syntax_id}),
        "{answer}"
    );
    assert_eq!(row["bindingMatch"], "pointsHere", "{answer}");
    assert_eq!(row["binding"]["dispatch"], "unknown", "{answer}");
    assert_eq!(
        section["meta"]["native"]["incoming"]["bindingMatches"]["boundHere"], 0,
        "{answer}"
    );
    assert_eq!(
        section["meta"]["native"]["incoming"]["completeness"]["boundSites"], 0,
        "{answer}"
    );
}

#[test]
#[ignore = "strict producer: a selected placeholder must never count as a bound link"]
fn oversized_member_entry_cannot_be_a_successful_link() {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/src/index.ts".into(),
        format!(
            "//{}\nexport function who(){{return 1;}}\n",
            "x".repeat(2_097_152)
        ),
    );
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(
        run.reply["packageProjects"]["workspaceLinks"]["bound"], 0,
        "{}",
        run.reply
    );
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["uncaptured"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{}",
        run.reply
    );
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

#[test]
#[ignore = "strict producer: a complete empty linked failure preserves skip diagnostics only"]
fn linked_empty_failure_keeps_diagnostics_without_a_repeat() {
    let mut tree = base(10);
    tree.insert("tsconfig.json".into(), json!({"files":[]}).to_string());
    tree.insert(
        "packages/foo/tsconfig.json".into(),
        json!({"compilerOptions":{"module":"not-a-module"},"include":["src"]}).to_string(),
    );
    let (world, _scratch, trace) = preload(&tree, "");
    let run = world.run_result();
    assert_eq!(run.reply["state"], "failed", "{}", run.reply);
    assert_eq!(run.reply["errorCode"], "producer_failed", "{}", run.reply);
    assert_eq!(
        run.reply["packageProjects"]["authored"], "empty",
        "{}",
        run.reply
    );
    assert_eq!(
        run.reply["packageProjects"]["skipTotals"],
        json!({"config":1}),
        "{}",
        run.reply
    );
    assert!(run.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 1);
}

fn library_tree(later: bool) -> Tree {
    let environment = real::real_producer_env();
    let mut env = detect::Environment::from_process().unwrap();
    env.path = environment
        .iter()
        .find(|(key, _)| key == "PATH")
        .unwrap()
        .1
        .clone();
    let target = Target::Real(ProducerName::ScipTypescript);
    let resolution = detect::resolve_base(
        target,
        &target.pin().unwrap(),
        &detect::Declared::new(&env).unwrap(),
        None,
        None,
    )
    .unwrap();
    let output = Command::new(&resolution.node.as_ref().unwrap().path)
        .args(["-e","const r=require('node:module').createRequire(process.argv[1]);process.stdout.write(require('node:path').join(require('node:path').dirname(r.resolve('typescript')),'lib.dom.d.ts'))"])
        .arg(&resolution.launcher).env_clear().envs(environment).output().unwrap();
    assert!(output.status.success());
    let library = String::from_utf8(output.stdout).unwrap();
    let mut tree = base(10);
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"noLib":true,"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":["root.ts"]})
        .to_string(),
    );
    tree.insert("root.ts".into(), "export const root=1;\n".into());
    tree.insert(
        "app/tsconfig.json".into(),
        json!({"compilerOptions":{"noLib":true,"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":["."]})
        .to_string(),
    );
    tree.insert(
        "packages/foo/tsconfig.json".into(),
        json!({"compilerOptions":{"noLib":true,"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":["src"]})
        .to_string(),
    );
    tree.insert(
        "packages/foo/src/index.ts".into(),
        format!("/// <reference path=\"{library}\" />\nexport function who() {{ return 1; }}\n"),
    );
    if later {
        tree.remove("packages/foo/tsconfig.json");
        tree.insert(
            "package.json".into(),
            json!({"name":"root","version":"1.0.0",
            "workspaces":["app","packages/*","z"]})
            .to_string(),
        );
        tree.insert(
            "z/package.json".into(),
            json!({"name":"typescript","version":"5.9.3"}).to_string(),
        );
        tree.insert(
            "z/tsconfig.json".into(),
            json!({"compilerOptions":{"noLib":true},"include":["."]}).to_string(),
        );
        tree.insert(
            "z/index.ts".into(),
            "export function later(){return 7;}\n".into(),
        );
        tree.get_mut("yarn.lock")
            .unwrap()
            .push_str("\n\"typescript@workspace:z\":\n  resolution: \"typescript@workspace:z\"\n");
    } else {
        tree.insert(
            "app/package.json".into(),
            json!({"name":"typescript","version":"5.9.3",
            "dependencies":{"@test/foo":"workspace:*"}})
            .to_string(),
        );
        let lock = tree.get_mut("yarn.lock").unwrap();
        *lock = lock.replace("app@workspace:app", "typescript@workspace:app");
    }
    tree
}

fn package_retry() {
    let (world, scratch, trace) = preload(&library_tree(false), SNAPSHOT_INPUTS);
    let linked = world.run();
    assert_eq!(
        fs::read_to_string(trace).unwrap().lines().count(),
        1,
        "a package retry must not restart the whole run"
    );
    assert_eq!(
        linked.reply["packageProjects"]["workspaceLinks"]["withoutLinks"],
        json!(["app"]),
        "{}; {:?}",
        linked.reply,
        linked.report
    );
    assert!(linked.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    assert_eq!(
        linked.reply["packageProjects"]["workspaceLinks"]["bound"],
        0
    );
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    let (ordinary_bytes, ordinary_report) = same_path_v1_control(scratch.path(), None);
    assert_eq!(
        linked.artifact, ordinary_bytes,
        "discarded documents and outside reads must not leak"
    );
    let ordinary_report: Value = serde_json::from_slice(&ordinary_report).unwrap();
    assert_eq!(
        linked.report.as_ref().unwrap()["ran"],
        ordinary_report["ran"]
    );
    assert_eq!(
        linked.report.as_ref().unwrap()["skipped"],
        ordinary_report["skipped"]
    );
    fs::remove_file(world.checkout.root.join(".yarnrc.yml")).unwrap();
    let ordinary = world.run();
    assert_eq!(
        linked.report.as_ref().unwrap()["ran"],
        ordinary.report.as_ref().unwrap()["ran"]
    );
    assert_eq!(
        linked.report.as_ref().unwrap()["skipped"],
        ordinary.report.as_ref().unwrap()["skipped"]
    );
}

#[test]
#[ignore = "strict pinned producer: one linked R8 retry, ordinary imported target and document control"]
fn linked_package_identity_retry_matches_no_links_documents() {
    package_retry();
}

#[test]
#[ignore = "strict pinned producer: discarded outside reads cannot poison the retained effort"]
fn discarded_link_attempt_outside_reads_do_not_leak() {
    package_retry();
}

#[test]
#[ignore = "strict pinned producer: discarded effort documents, paths and decision counts"]
fn discarded_link_attempt_documents_paths_and_counts_do_not_leak() {
    package_retry();
}

#[test]
#[ignore = "strict pinned producer: retained outside reads still enforce ordinary R8"]
fn kept_linked_library_read_skips_later_typescript_package_with_identity() {
    let world = World::real(&library_tree(true));
    let linked = world.run();
    assert!(
        linked.reply["packageProjects"]["workspaceLinks"]["withoutLinks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(linked.reply["packageProjects"]["workspaceLinks"]["repeatReason"].is_null());
    assert!(
        linked.reply["packageProjects"]["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|skip| skip["path"] == "z" && skip["reason"] == "identity")
    );
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    fs::remove_file(world.checkout.root.join(".yarnrc.yml")).unwrap();
    let ordinary = world.run();
    assert!(
        ordinary.reply["packageProjects"]["ran"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ran| ran[0] == "z")
    );
}

fn repeat_with_sibling() {
    let mut tree = identity_tree("twin");
    let mut manifest: Value = serde_json::from_str(&tree["package.json"]).unwrap();
    manifest["workspaces"] = json!(["app", "packages/*", "z"]);
    tree.insert("package.json".into(), manifest.to_string());
    tree.insert(
        "z/package.json".into(),
        json!({"name":"sibling","version":"1.0.0"}).to_string(),
    );
    tree.insert(
        "z/tsconfig.json".into(),
        json!({"extends":"preset/tsconfig.json","include":["."]}).to_string(),
    );
    tree.insert(
        "node_modules/preset/tsconfig.json".into(),
        json!({"compilerOptions":{"target":"es2022"}}).to_string(),
    );
    tree.insert(
        "z/index.ts".into(),
        "function helper(){return 7;}\nexport function sibling(){return helper();}\n".into(),
    );
    tree.get_mut("yarn.lock")
        .unwrap()
        .push_str("\n\"sibling@workspace:z\":\n  resolution: \"sibling@workspace:z\"\n");
    let (world, scratch, trace) = preload(&tree, SNAPSHOT_INPUTS);
    let linked = world.run();
    assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 2);
    assert_eq!(
        linked.reply["packageProjects"]["workspaceLinks"]["repeatReason"],
        "identity"
    );
    assert_eq!(linked.report.as_ref().unwrap()["version"], 1);
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    assert_eq!(
        world.target("z/index.ts", "sibling", "helper"),
        Some("z/index.ts".into())
    );
    let (ordinary_bytes, ordinary_report) = same_path_v1_control(scratch.path(), None);
    assert_eq!(linked.artifact, ordinary_bytes);
    assert_eq!(linked.report_bytes.as_ref().unwrap(), &ordinary_report);
    // The local evidence run supplies the immutable landed-main blob, outside tracked files.
    if let Some(baseline) = std::env::var_os("TRELLIS_TEST_PACKAGE_BASELINE_DRIVER") {
        let (baseline_bytes, baseline_report) =
            same_path_v1_control(scratch.path(), Some(Path::new(&baseline)));
        assert_eq!(ordinary_bytes, baseline_bytes);
        assert_eq!(ordinary_report, baseline_report);
        println!("E2E-EVIDENCE same-path landed-main v1 SCIP and report bytes match");
    }
    fs::remove_file(world.checkout.root.join(".yarnrc.yml")).unwrap();
    let ordinary = world.run();
    assert_eq!(linked.report_bytes, ordinary.report_bytes);
}

#[test]
#[ignore = "strict producer, one owner repeat, frozen preset overlay and exact v1 output/report control"]
fn rejected_attempt_with_preset_and_sibling_matches_1873_output_and_report_bytes() {
    repeat_with_sibling();
}

#[test]
#[ignore = "strict producer, real imported sibling documents survive whole-run rejection"]
fn whole_run_repeat_preserves_sibling_documents() {
    repeat_with_sibling();
}

#[test]
#[ignore = "strict producer: scoped plan refusal and imported targets for covered/uncovered importers"]
fn parent_specific_resolution_blocks_only_matching_importer() {
    let mut tree = base(10);
    let mut root: Value = serde_json::from_str(&tree["package.json"]).unwrap();
    root["resolutions"] = json!({"app/@test/foo":"workspace:*"});
    tree.insert("package.json".into(), root.to_string());
    tree.insert(
        "packages/consumer/package.json".into(),
        json!({"name":"consumer","version":"1.0.0",
        "dependencies":{"@test/foo":"workspace:*"}})
        .to_string(),
    );
    tree.insert(
        "packages/consumer/tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":["."]})
        .to_string(),
    );
    tree.insert(
        "packages/consumer/use.ts".into(),
        "import {who} from '@test/foo';\nexport function use(){return who();}\n".into(),
    );
    tree.get_mut("yarn.lock").unwrap().push_str(
        "\n\"consumer@workspace:packages/consumer\":\n  resolution: \"consumer@workspace:packages/consumer\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n");
    let world = World::real(&tree);
    let plan = world.plan();
    let links = &plan["inputs"]["packageProjects"]["table"]["links"];
    assert!(links["declared"]["app"].get("@test/foo").is_none());
    assert_eq!(
        links["declared"]["packages/consumer"]["@test/foo"],
        "packages/foo"
    );
    world.run();
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    assert_eq!(
        world.target("packages/consumer/use.ts", "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
}

fn preset_paths(forward: bool, into_modules: bool) {
    let mut tree = base(10);
    tree.insert(
        "node_modules/preset/tsconfig.json".into(),
        json!({"compilerOptions":{
            "module":"commonjs","moduleResolution":"node10","target":"es2022",
            "paths": if into_modules { json!({"@test/foo":["../@test/foo/src/other.ts"]}) }
                else { json!({"~/*":["../../packages/foo/src/*"]}) }
        }})
        .to_string(),
    );
    tree.insert(
        "packages/foo/src/other.ts".into(),
        "export function who(){return 2;}\n".into(),
    );
    tree.insert(
        "tsconfig.json".into(),
        json!({"extends":"preset/tsconfig.json","include":["app/use.ts"]}).to_string(),
    );
    if forward {
        let base = tree["node_modules/preset/tsconfig.json"].clone();
        tree.insert("node_modules/preset/base.json".into(), base);
        tree.insert(
            "node_modules/preset/tsconfig.json".into(),
            json!({"extends":"./base.json"}).to_string(),
        );
    }
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(
        world.target("app/use.ts", "use", "who"),
        (!into_modules).then(|| "packages/foo/src/index.ts".to_owned())
    );
    if into_modules {
        assert!(
            run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["paths"]
                .as_u64()
                .is_some_and(|count| count > 0)
        );
    }
}

#[test]
#[ignore = "strict producer: pathsBasePath of a supplied preset is inside node_modules"]
fn preset_paths_into_node_modules_disable_links() {
    preset_paths(false, true);
}

#[test]
#[ignore = "strict producer: forwarding preserves the original preset pathsBasePath"]
fn forwarded_preset_paths_into_node_modules_disable_links() {
    preset_paths(true, true);
}

#[test]
#[ignore = "strict producer: preset paths back into captured sources keep links eligible"]
fn preset_paths_back_into_member_keep_links() {
    preset_paths(false, false);
}

#[test]
#[ignore = "strict producer: preserveSymlinks is an effective project refusal, not a missing table"]
fn preserve_symlinks_excludes_project_and_counts_projects_without() {
    let mut tree = base(10);
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"preserveSymlinks":true},
        "include":["app/use.ts"]})
        .to_string(),
    );
    let world = World::real(&tree);
    assert_eq!(
        world.plan()["inputs"]["packageProjects"]["table"]["version"],
        2
    );
    let run = world.run();
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["projectsWithout"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

#[test]
#[ignore = "strict producer: a built entry missing from capture is not bypassed"]
fn uncaptured_built_entry_is_not_bypassed() {
    let mut tree = base(10);
    tree.insert(
        "packages/foo/package.json".into(),
        json!({"name":"@test/foo","version":"1.0.0",
        "main":"dist/index.js"})
        .to_string(),
    );
    tree.insert(
        "packages/foo/dist/index.js".into(),
        "export function who(){return 2;}\n".into(),
    );
    let world = World::real(&tree);
    world.run();
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
}

fn automatic_records(world: &World) -> Vec<Value> {
    let mut records: Vec<Value> = fs::read_dir(support::state_dir(&world.checkout).join("runs"))
        .unwrap()
        .map(|entry| {
            serde_json::from_slice(&fs::read(entry.unwrap().path().join("run.json")).unwrap())
                .unwrap()
        })
        .collect();
    records.sort_by_key(|record| record["createdAt"].as_u64());
    records
}

fn settle_automatic(world: &World, minimum: usize) -> Vec<Value> {
    let mut ended = Vec::new();
    trellis::testing::wait_until("workspace-link automatic full batch settled", || {
        if world.exited.with_extension("ready").is_file() {
            let _ = UnixStream::connect(&world.exited);
        }
        ended = automatic_records(world)
            .into_iter()
            .filter(|record| record["origin"] == "auto" && record["finishedAt"].is_u64())
            .collect();
        for record in &ended {
            assert_eq!(record["outcome"], "imported", "{record}");
        }
        let status = support::producer_status(&world.checkout);
        let automatic = &status["producers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "scip-typescript")
            .unwrap()["autoRun"];
        ended.len() >= minimum
            && automatic["state"] == "idle"
            && automatic["reason"].is_null()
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

fn automatic_unused(zero_candidates: bool) {
    let mut tree = base(10);
    tree.insert(
        "app/use.ts".into(),
        "export function use(){return 1;}\n".into(),
    );
    if zero_candidates {
        tree.remove("packages/foo/tsconfig.json");
    }
    let world = World::real_extra(
        &tree,
        &[
            support::native_watcher(),
            support::auto_intervals(50, 0, 200),
        ],
    );
    world.run();
    support::enable_auto(&world.checkout.root, "scip-typescript", "resident = true");
    let before = settle_automatic(&world, 0);
    let status = support::producer_status(&world.checkout);
    let revision = status["head"]["sourceRevision"].clone();
    write(
        &world.checkout.root,
        "app/use.ts",
        "export function use(){return 2;}\n",
    );
    trellis::testing::wait_until("captured edit moved the workspace-link basis", || {
        support::producer_status(&world.checkout)["head"]["sourceRevision"] != revision
    });
    let ended = settle_automatic(&world, before.len() + 1);
    let retained = ended.last().unwrap();
    assert_eq!(retained["resident"], "workspace_links_require_batch");
    assert_eq!(
        retained["packageProjects"]["batchReason"],
        "workspace_links_require_batch"
    );
    assert_eq!(retained["packageProjects"]["workspaceLinks"]["bound"], 0);
    if zero_candidates {
        assert_eq!(retained["packageProjects"]["tried"], 0);
    }
    let records = automatic_records(&world);
    let source = support::producer_status(&world.checkout)["head"]["sourceRevision"].clone();
    write(
        &world.checkout.root,
        ".yarnrc.yml",
        "nodeLinker: node-modules\nenableTransparentWorkspaces: false\n",
    );
    settle_automatic(&world, ended.len());
    assert_eq!(
        source,
        support::producer_status(&world.checkout)["head"]["sourceRevision"]
    );
    assert_eq!(
        records,
        automatic_records(&world),
        "a plan-time-only edit must not make evidence newly due"
    );
}

#[test]
#[ignore = "strict producer: unused active table records full batch through the real automatic owner"]
fn link_table_never_uses_resident_server() {
    automatic_unused(false);
}

#[test]
#[ignore = "strict producer: zero candidates take the recorded #2001 full-batch path; unit clock proves its waits"]
fn workspace_links_autorun_uses_2001_full_batch_waits() {
    automatic_unused(true);
}

fn root_declaration(kind: &str) {
    let mut tree = base(10);
    let mut manifest: Value = serde_json::from_str(&tree["package.json"]).unwrap();
    manifest["dependencies"] = json!({"@test/foo":"workspace:*"});
    tree.insert("package.json".into(), manifest.to_string());
    let lock = tree.get_mut("yarn.lock").unwrap();
    *lock = lock.replace("\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n",
        "\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n");
    let path = match kind {
        "root" => {
            tree.insert("root.ts".into(), tree["app/use.ts"].clone());
            "root.ts"
        }
        "self" => {
            tree.insert("packages/foo/src/use.ts".into(), tree["app/use.ts"].clone());
            "packages/foo/src/use.ts"
        }
        _ => {
            tree.insert(
                "app/package.json".into(),
                json!({"name":"app","version":"1.0.0"}).to_string(),
            );
            let lock = tree.get_mut("yarn.lock").unwrap();
            *lock = lock.replace("\"app@workspace:app\":\n  resolution: \"app@workspace:app\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n",
                "\"app@workspace:app\":\n  resolution: \"app@workspace:app\"\n");
            "app/use.ts"
        }
    };
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":[path]})
        .to_string(),
    );
    let world = World::real(&tree);
    let plan = world.plan();
    assert_eq!(
        plan["inputs"]["packageProjects"]["table"]["links"]["rootDeclared"]["@test/foo"],
        "packages/foo"
    );
    world.run();
    assert_eq!(
        world.target(path, "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
}

#[test]
#[ignore = "strict producer: genuine captured root declaration, not an injected table"]
fn captured_root_import_uses_its_qualifying_declaration() {
    root_declaration("root");
}

#[test]
#[ignore = "strict producer: genuine root fallback for an undeclared member importer"]
fn undeclared_member_uses_qualifying_root_fallback() {
    root_declaration("fallback");
}

#[test]
#[ignore = "strict producer: self import requires and uses a genuine qualifying root fallback"]
fn self_reference_requires_qualifying_root_fallback() {
    root_declaration("self");
}

#[test]
#[ignore = "strict producer: authored bytes precede the package-only overlay"]
fn authored_bytes_with_links_and_packages_equal_links_only() {
    let tree = base(10);
    let packages = World::real(&tree);
    let with_packages = packages.run();
    assert_eq!(
        packages.target("app/use.ts", "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
    let mut authored = tree;
    authored.remove("packages/foo/tsconfig.json");
    let only = World::real(&authored);
    let linked_only = only.run();
    assert_eq!(only.target("app/use.ts", "use", "who"), None);
    let document = |run: &Run| {
        scip::types::Index::parse_from_bytes(&run.artifact)
            .unwrap()
            .documents
            .into_iter()
            .find(|doc| doc.relative_path == "app/use.ts")
            .unwrap()
            .write_to_bytes()
            .unwrap()
    };
    assert_eq!(document(&with_packages), document(&linked_only));
}

#[test]
#[ignore = "strict producer: nonmember authored reference remains readable but is not a package project"]
fn authored_reference_can_still_read_nonmember_tsconfig() {
    let mut tree = base(10);
    let mut manifest: Value = serde_json::from_str(&tree["package.json"]).unwrap();
    manifest["dependencies"] = json!({"@test/foo":"workspace:*"});
    tree.insert("package.json".into(), manifest.to_string());
    let lock = tree.get_mut("yarn.lock").unwrap();
    *lock = lock.replace("\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n",
        "\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n");
    tree.insert(
        "docs/package.json".into(),
        json!({"name":"docs","version":"1.0.0"}).to_string(),
    );
    tree.insert(
        "docs/tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":["shared.ts"]})
        .to_string(),
    );
    tree.insert("docs/shared.ts".into(), tree["app/use.ts"].clone());
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{"module":"commonjs",
        "moduleResolution":"node10","target":"es2022"},"include":["app/use.ts"],
        "references":[{"path":"./docs"}]})
        .to_string(),
    );
    let world = World::real(&tree);
    assert!(
        !world.plan()["inputs"]["packageProjects"]["table"]["configs"]
            .as_array()
            .unwrap()
            .contains(&json!("docs/tsconfig.json"))
    );
    world.run();
    assert_eq!(
        world.target("docs/shared.ts", "use", "who"),
        Some("packages/foo/src/index.ts".into())
    );
}

fn real_layout_control(tree: &Tree, alias: Option<&str>) -> Vec<u8> {
    let world = World::real(tree);
    let mut prepared = world.prepared();
    prepared.package_projects = None;
    let root = &world.checkout.root;
    for folder in ["packages/foo", "packages/bar"] {
        let manifest = root.join(folder).join("package.json");
        if !manifest.exists() {
            continue;
        }
        let manifest: Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
        let link = root
            .join("node_modules")
            .join(manifest["name"].as_str().unwrap());
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(root.join(folder), link).unwrap();
    }
    if let Some(alias) = alias
        && !root.join(alias).exists()
    {
        std::os::unix::fs::symlink("node_modules", root.join(alias)).unwrap();
    }
    let dir = world.scratch.path().join("real-layout-control");
    for name in ["home", "tmp", "out"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    let plan = prepared.build(&world.store(), None, dir.to_str().unwrap());
    let argv: Vec<String> = serde_json::from_value(plan["command"]["argv"].clone()).unwrap();
    let environment: BTreeMap<String, String> =
        serde_json::from_value(plan["command"]["env"].clone()).unwrap();
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .env_clear()
        .envs(environment)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stock real-layout control: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read(dir.join("out/index.scip")).unwrap()
}

fn raw_who_target(bytes: &[u8]) -> String {
    let index = scip::types::Index::parse_from_bytes(bytes).unwrap();
    let caller = index
        .documents
        .iter()
        .find(|doc| doc.relative_path == "app/use.ts")
        .unwrap();
    let symbols: std::collections::BTreeSet<_> = caller
        .occurrences
        .iter()
        .filter(|occ| occ.symbol_roles & 1 == 0 && occ.symbol.ends_with("who()."))
        .map(|occ| occ.symbol.as_str())
        .collect();
    assert_eq!(symbols.len(), 1);
    let paths: std::collections::BTreeSet<_> = index
        .documents
        .iter()
        .filter(|doc| {
            doc.occurrences
                .iter()
                .any(|occ| occ.symbol_roles & 1 != 0 && symbols.contains(occ.symbol.as_str()))
        })
        .map(|doc| doc.relative_path.clone())
        .collect();
    assert_eq!(paths.len(), 1, "{paths:?}");
    paths.into_iter().next().unwrap()
}

fn escaping_manifest_entry(field: &str) {
    let mut tree: Tree = base(10)
        .into_iter()
        .map(|(path, text)| (path, text.replace("@test/foo", "foo")))
        .collect();
    tree.remove("packages/foo/src/index.ts");
    tree.insert(
        "packages/foo/index.ts".into(),
        "export function who(){return 1;}\n".into(),
    );
    tree.insert(
        "packages/foo/tsconfig.json".into(),
        json!({"include":["."]}).to_string(),
    );
    let (entry, outside, source) = if field == "types" {
        (
            "../../types/foo.d.ts",
            "types/foo.d.ts",
            "export declare function who(): number;\n",
        )
    } else {
        (
            "../../lib/foo.ts",
            "lib/foo.ts",
            "export function who(){return 2;}\n",
        )
    };
    tree.insert(outside.into(), source.into());
    let mut manifest = json!({"name":"foo","version":"1.0.0"});
    if field == "main with backslashes" {
        manifest["main"] = json!(entry.replace('/', "\\"));
    } else {
        manifest[field] = json!(entry);
    }
    tree.insert("packages/foo/package.json".into(), manifest.to_string());
    tree.insert(
        "tsconfig.json".into(),
        json!({"compilerOptions":{
        "module":"commonjs","moduleResolution":"node10","target":"es2022"},
        "include":["app/use.ts","packages/foo/index.ts",outside]})
        .to_string(),
    );
    assert_eq!(raw_who_target(&real_layout_control(&tree, None)), outside);
    let world = World::real(&tree);
    let run = world.run();
    assert_eq!(world.target("app/use.ts", "use", "who"), None);
    assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 0);
    assert!(
        run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["outsideMember"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{}",
        run.reply
    );
}

#[test]
#[ignore = "strict real producer and hoisted-layout control"]
fn manifest_types_outside_member_cannot_select_fallback_target() {
    escaping_manifest_entry("types");
}

#[test]
#[ignore = "strict real producer and hoisted-layout control"]
fn manifest_main_with_backslashes_outside_member_cannot_select_fallback_target() {
    escaping_manifest_entry("main with backslashes");
}

#[test]
#[ignore = "strict installed scip-typescript 0.4.0 link proof"]
fn unlinkable_names_and_a_binary_ignore_file_do_not_fail_the_run() {
    let mut tree = base(10);
    let mut app: Value = serde_json::from_str(&tree["app/package.json"]).unwrap();
    app["peerDependencies"] = json!({"#local":"*", "@test/node_modules":"*"});
    tree.insert("app/package.json".into(), app.to_string());
    tree.insert(".gitignore".into(), "build\0/\n".into());
    let world = World::real(&tree);
    let links = world.plan()["inputs"]["packageProjects"]["table"]["links"].clone();
    assert_eq!(links["mentions"]["app"], json!(["@test/foo"]));
    assert_eq!(links["ignore"], json!([]));
    assert_eq!(links["notCaptured"], json!([".gitignore"]));
    let run = world.run();
    assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 1);
}

#[test]
#[ignore = "strict real producer and hoisted-layout control"]
fn manifest_main_outside_member_cannot_select_fallback_target() {
    escaping_manifest_entry("main");
}

#[test]
#[ignore = "strict producer; case-alias mapping has a different target in a normal layout"]
fn case_alias_of_node_modules_never_proves_the_wrong_member() {
    for (alias, preset) in ["NODE_MODULES", "node_moduleſ"]
        .into_iter()
        .flat_map(|alias| [false, true].map(|preset| (alias, preset)))
    {
        let mut tree = base(10);
        tree.insert(
            "packages/bar/package.json".into(),
            json!({"name":"@test/bar","version":"1.0.0","main":"src/index.ts"}).to_string(),
        );
        tree.insert(
            "packages/bar/src/index.ts".into(),
            "export function who(){return 2;}\n".into(),
        );
        tree.get_mut("yarn.lock").unwrap().push_str(
            "\n\"@test/bar@workspace:packages/bar\":\n  resolution: \"@test/bar@workspace:packages/bar\"\n");
        let options = json!({"module":"commonjs","moduleResolution":"node10","target":"es2022",
            "baseUrl":if preset {"../.."} else {"."},
            "paths":{"@test/foo":[format!("{alias}/@test/bar/src/index.ts")]}});
        let mut config = json!({"include":["app/use.ts","packages/foo/src/index.ts","packages/bar/src/index.ts"]});
        if preset {
            tree.insert(
                "node_modules/preset/tsconfig.json".into(),
                json!({"compilerOptions":options}).to_string(),
            );
            config["extends"] = json!("preset/tsconfig.json");
        } else {
            config["compilerOptions"] = options;
        }
        tree.insert("tsconfig.json".into(), config.to_string());
        assert_eq!(
            raw_who_target(&real_layout_control(&tree, Some(alias))),
            "packages/bar/src/index.ts"
        );
        let world = World::real(&tree);
        let run = world.run();
        assert_eq!(world.target("app/use.ts", "use", "who"), None);
        assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 0);
        assert!(
            run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["paths"]
                .as_u64()
                .is_some_and(|count| count > 0),
            "{}",
            run.reply
        );
    }
}

#[test]
#[ignore = "strict producer; import components reject node_modules aliases"]
fn import_node_modules_case_alias_is_refused_before_resolution() {
    for alias in ["NoDe_MoDuLeS", "node_moduleſ"] {
        let mut tree = base(10);
        tree.insert("app/use.ts".into(),
        format!("import {{who}} from '@test/foo/{alias}/hidden';\nexport function use(){{return who();}}\n"));
        tree.insert(
            format!("packages/foo/{alias}/hidden.ts"),
            "export function who(){return 2;}\n".into(),
        );
        let world = World::real(&tree);
        let run = world.run();
        assert_eq!(world.target("app/use.ts", "use", "who"), None);
        assert_eq!(run.reply["packageProjects"]["workspaceLinks"]["bound"], 0);
        assert!(
            run.reply["packageProjects"]["workspaceLinks"]["refusedTotals"]["importText"]
                .as_u64()
                .is_some_and(|count| count > 0),
            "{}",
            run.reply
        );
    }
}

/// #2058: `app` imports a file of its own by its package's name, and another package declares a
/// module of that name.
#[test]
#[ignore = "strict pinned producer and imported MCP evidence"]
fn a_block_of_another_package_never_becomes_the_target() {
    let block = Some("packages/help/src/modules.d.ts".to_owned());
    let file = Some("app/state/track.ts".to_owned());
    let mut own_config = ambient_modules(false);
    own_config.insert(
        "tsconfig.json".into(),
        r#"{"compilerOptions":{"allowJs":true,"target":"es2022","module":"commonjs"}}"#.into(),
    );
    for (tree, start, help) in [
        (ambient_modules(true), &file, &None),
        (ambient_modules(false), &None, &block),
        // The repository's own config: TypeScript decides, as before.
        (own_config, &block, &block),
    ] {
        let world = World::real(&tree);
        world.run();
        assert_eq!(&world.target("app/main.ts", "start", "track"), start);
        assert_eq!(
            &world.target("packages/help/src/index.ts", "help", "track"),
            help
        );
        assert_eq!(world.target("app/relative.ts", "relative", "track"), file);
    }
}
