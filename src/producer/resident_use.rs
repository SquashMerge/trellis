//! A resident run's use of its server (#1417; design in the #1417 amendments). The run holds the
//! server's lease from `ResidentOwner`; this module is what it says on the lease: the resident
//! row's command, the driver's ready handshake, one NDJSON request and its bounded reply, the
//! server's `worktree.json`, and the decision whether a use asks for a delta or a full emission.
//!
//! The driver is `drivers/scip-typescript-resident.cjs`, compiled in. The test stub speaks the
//! same protocol under test-support.
use super::detect::{Declared, Resolution};
use super::profiles::{self, CommandSpec, Row, Rules, Stub, Target};
use super::resident::{Handshake, ServerIo};
use super::worktree::ServerManifest;
use super::{ProducerName, TrustProfile};
use crate::batch_descriptor::{
    DeltaBase, Descriptor, DescriptorComponents, GenerationRuntime, GenerationTrust,
};
use crate::scip_admission::PinnedProducer;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

/// The driver's file name under a server's `driver/`.
pub const DRIVER_FILE: &str = "scip-typescript-resident.cjs";
/// The driver Trellis writes, never one read from the checkout.
pub const DRIVER: &[u8] = include_bytes!("drivers/scip-typescript-resident.cjs");
/// The driver's SHA-256, fixed by build.rs.
pub use crate::producer_pin::SCIP_TYPESCRIPT_DRIVER_SHA256 as DRIVER_SHA256;
/// The name of the driver's entry in a resident batch's `generation.runtime` (#1417 identity).
pub const DRIVER_RUNTIME: &str = "trellis-scip-typescript-driver";
/// The longest protocol line either side accepts.
pub const MAX_LINE: usize = 1024 * 1024;
/// The protocol version of every line.
const PROTOCOL: u64 = 1;

/// The run record's note when a checkout's project references keep the run on its batch
/// command (owner ruling, #1417 question 6).
pub const PROJECT_REFERENCES: &str = "resident: project references unsupported";

/// The driver entry a resident batch adds to `generation.runtime`. It makes the resident
/// emitter's identity distinct from the batch command's (Decision 0005; #1416 rule 2), so a CLI
/// batch, or a batch of another driver, is never a resident delta's base.
pub fn runtime_entry() -> GenerationRuntime {
    GenerationRuntime {
        name: DRIVER_RUNTIME.to_owned(),
        sha256: DRIVER_SHA256.to_owned(),
    }
}

/// `runtime` with the driver entry, sorted by name as the generation table requires.
pub fn with_driver(mut runtime: Vec<GenerationRuntime>) -> Vec<GenerationRuntime> {
    runtime.retain(|entry| entry.name != DRIVER_RUNTIME);
    runtime.push(runtime_entry());
    runtime.sort_by(|a, b| a.name.cmp(&b.name));
    runtime
}

/// Whether `row`'s resident mode serves this run: a checkout whose scip-typescript project has
/// references runs the batch command (`typescript.projectReferences` is not `[]`).
pub fn serves(row: &Row, settings: &[super::settings::Setting]) -> bool {
    match row.target {
        Target::Real(ProducerName::ScipTypescript) => settings
            .iter()
            .find(|setting| setting.name == "typescript.projectReferences")
            .is_none_or(|setting| setting.value.as_array().is_some_and(Vec::is_empty)),
        _ => true,
    }
}

/// The resident command of `row`, with every server path under `server`: the batch row's
/// restricted environment, the row's heap, and the driver at the relative path
/// `../driver/<file>`, run in `<server>/worktree`. The driver hash is in argv, so the server key
/// changes with the driver but not with the server's ID once `server` is a placeholder.
#[allow(clippy::too_many_arguments)]
pub fn command(
    row: &Row,
    resolution: &Resolution,
    declared: &Declared,
    stub: Option<&Stub>,
    pin: &PinnedProducer,
    rules: &Rules,
    server: &str,
    memory_mib: u64,
) -> Result<CommandSpec> {
    let batch = profiles::command(
        row, resolution, declared, stub, pin, rules, server, memory_mib,
    );
    let driver = format!("../driver/{DRIVER_FILE}");
    let argv = match row.target {
        Target::Real(ProducerName::ScipTypescript) => {
            let node = resolution
                .node
                .as_ref()
                .ok_or_else(|| anyhow!("producer_unavailable: no node"))?;
            let package = super::detect::scip_typescript_package(&resolution.launcher)
                .ok_or_else(|| anyhow!("producer_unavailable: no scip-typescript package"))?;
            vec![
                node.path.to_string_lossy().into_owned(),
                format!(
                    "--max-old-space-size={}",
                    profiles::node_heap_mib(memory_mib)
                ),
                driver,
                "--package".to_owned(),
                package.to_string_lossy().into_owned(),
                "--driver-sha256".to_owned(),
                DRIVER_SHA256.to_owned(),
            ]
        }
        Target::Stub => {
            let mut argv = vec![resolution.launcher.to_string_lossy().into_owned()];
            argv.extend(stub.map(|stub| stub.args.clone()).unwrap_or_default());
            argv.extend([
                "--resident-driver".to_owned(),
                driver,
                "--driver-sha256".to_owned(),
                DRIVER_SHA256.to_owned(),
            ]);
            argv
        }
        Target::Real(_) => bail!("invalid_request: no resident row"),
    };
    Ok(CommandSpec {
        argv,
        env: batch.env,
        bin_links: Vec::new(),
    })
}

/// The placeholder that stands for a server's directory when its key is computed.
pub const SERVER_PLACEHOLDER: &str = "{serverDir}";

/// Write the driver into a new server's directory, with the server's private `home/`, `tmp/`,
/// `out/` and `logs/`. Trellis writes these; nothing comes from the checkout.
pub fn prepare_dirs(server: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for name in ["driver", "home", "tmp", "out", "logs"] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(server.join(name))
            .with_context(|| format!("create {name}"))?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(server.join("driver").join(DRIVER_FILE))
        .context("create the resident driver")?;
    file.write_all(DRIVER).context("write the resident driver")
}

// --- worktree.json ---

/// `worktree.json` of the server in `server`, if one was written.
pub fn read_manifest(server: &Path) -> Result<Option<ServerManifest>> {
    match fs::read(server.join("worktree.json")) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).context("producer_state_corrupt: worktree.json")?,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("read worktree.json"),
    }
}

/// Replace `worktree.json` atomically. Only the run holding the server's lease writes it.
pub fn write_manifest(server: &Path, manifest: &ServerManifest) -> Result<()> {
    let temporary = server.join("worktree.json.tmp");
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .context("create worktree.json")?;
        file.write_all(&serde_json::to_vec(manifest)?)
            .context("write worktree.json")?;
    }
    fs::rename(&temporary, server.join("worktree.json")).context("replace worktree.json")
}

// --- Protocol ---

/// One line of at most [`MAX_LINE`] bytes, without its newline. End of input, an oversized
/// line or one that is not UTF-8 is an error: the lease then fails.
pub fn read_line(reader: &mut dyn BufRead) -> Result<String> {
    let mut line = Vec::new();
    let read = reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)
        .context("resident: read")?;
    ensure!(read > 0, "resident: end of output");
    ensure!(
        line.last() == Some(&b'\n'),
        if line.len() > MAX_LINE {
            "resident: line over 1 MiB"
        } else {
            "resident: end of output"
        }
    );
    line.pop();
    String::from_utf8(line).map_err(|_| anyhow!("resident: line is not UTF-8"))
}

fn write_line(io: &mut ServerIo, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() < MAX_LINE, "resident: request over 1 MiB");
    bytes.push(b'\n');
    io.input
        .write_all(&bytes)
        .and_then(|()| io.input.flush())
        .context("resident: write")
}

/// The driver's ready line.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ready {
    pub v: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub driver_sha256: String,
    pub scip_typescript: String,
    pub typescript: String,
    pub node: String,
}

/// Check a ready line: the driver Trellis compiled in, the pinned scip-typescript version, and a
/// TypeScript version (recorded for the delta gate).
pub fn check_ready(line: &str, pinned_version: &str) -> Result<Ready> {
    let ready: Ready =
        serde_json::from_str(line).map_err(|_| anyhow!("resident: malformed ready line"))?;
    ensure!(
        ready.v == PROTOCOL && ready.kind == "ready",
        "resident: malformed ready line"
    );
    ensure!(
        ready.driver_sha256 == DRIVER_SHA256,
        "resident: driver hash mismatch"
    );
    ensure!(
        ready.scip_typescript == pinned_version,
        "resident: scip-typescript version mismatch"
    );
    ensure!(
        !ready.typescript.is_empty() && ready.typescript.len() <= 64,
        "resident: malformed ready line"
    );
    Ok(ready)
}

/// The resident row's ready handshake: one ready line, checked.
pub fn handshake(pinned_version: String) -> Handshake {
    Box::new(move |io: &mut ServerIo| {
        let line = read_line(&mut *io.output)?;
        check_ready(&line, &pinned_version).map(drop)
    })
}

/// What a use asks for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Op {
    Full,
    Delta {
        from: String,
        base: DeltaBase,
        typescript: String,
        changed: Vec<String>,
        added: Vec<String>,
        deleted: Vec<String>,
    },
}

/// One request: `id`, the revision the worktree holds, the run's project root URI (the
/// artifact's `Metadata.project_root`) and the output under the server's `out/`.
pub fn request(id: &str, revision: &str, project_root: &str, op: &Op) -> Value {
    let mut value = json!({
        "v": PROTOCOL,
        "id": id,
        "revision": revision,
        "projectRoot": project_root,
        "output": output_path(id),
    });
    match op {
        Op::Full => value["op"] = json!("full"),
        Op::Delta {
            from,
            base,
            typescript,
            changed,
            added,
            deleted,
        } => {
            value["op"] = json!("delta");
            value["from"] = json!(from);
            value["base"] = json!(base.base_source_revision);
            value["typescript"] = json!(typescript);
            value["changed"] = json!(changed);
            value["added"] = json!(added);
            value["deleted"] = json!(deleted);
        }
    }
    value
}

/// A use's output, relative to the server directory.
pub fn output_path(id: &str) -> String {
    format!("out/{id}.scip")
}

/// How a use ended, as the driver replied.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reply {
    /// A full emission: asked for, or escalated from a delta for `reason`.
    Full {
        reason: Option<String>,
        typescript: String,
    },
    /// A closed delta: `reemitted` documents' output can differ from the base's; `emitted` are
    /// the ones the artifact holds.
    Delta {
        typescript: String,
        reemitted: BTreeSet<String>,
        emitted: BTreeSet<String>,
    },
    /// The driver is not at the `from` revision: the run asks for a full emission instead.
    StateMismatch,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawReply {
    v: u64,
    id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    mode: Option<String>,
    reason: Option<String>,
    typescript: Option<String>,
    reemitted: Option<Vec<String>>,
    emitted: Option<Vec<String>>,
    revision: Option<Value>,
    code: Option<String>,
    message: Option<String>,
}

/// Parse a reply to request `id`. An `error` reply, a reply to another request, and anything
/// malformed are errors; the lease then fails.
pub fn parse_reply(line: &str, id: &str) -> Result<Reply> {
    let raw: RawReply =
        serde_json::from_str(line).map_err(|_| anyhow!("resident: malformed reply"))?;
    ensure!(raw.v == PROTOCOL, "resident: malformed reply");
    if raw.kind == "error" {
        let code: String = raw
            .code
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(32)
            .collect();
        let _ = raw.message;
        bail!("resident: driver error ({code})");
    }
    ensure!(
        raw.id.as_deref() == Some(id),
        "resident: reply to another request"
    );
    let _ = raw.revision;
    match (raw.kind.as_str(), raw.mode.as_deref()) {
        ("stateMismatch", None) => Ok(Reply::StateMismatch),
        ("done", Some("full")) => Ok(Reply::Full {
            reason: raw.reason.map(|reason| reason.chars().take(64).collect()),
            typescript: raw.typescript.unwrap_or_default(),
        }),
        ("done", Some("delta")) => {
            let (Some(reemitted), Some(emitted)) = (raw.reemitted, raw.emitted) else {
                bail!("resident: malformed reply");
            };
            let reemitted: BTreeSet<String> = reemitted.into_iter().collect();
            let emitted: BTreeSet<String> = emitted.into_iter().collect();
            ensure!(
                !emitted.is_empty() && emitted.is_subset(&reemitted),
                "resident: malformed reply"
            );
            Ok(Reply::Delta {
                typescript: raw.typescript.unwrap_or_default(),
                reemitted,
                emitted,
            })
        }
        _ => bail!("resident: malformed reply"),
    }
}

/// Send one request and read its reply.
pub fn exchange(io: &mut ServerIo, id: &str, request: &Value) -> Result<Reply> {
    write_line(io, request)?;
    let line = read_line(&mut *io.output)?;
    parse_reply(&line, id)
}

// --- Mode ---

/// The base of the producer's selection at the head, as a use's mode decision sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedBase {
    pub descriptor_sha256: String,
    pub descriptor: Descriptor,
    /// The settings digest of the run that wrote it, from its run record.
    pub settings_sha256: Option<String>,
}

/// What this run would write: its producer, trust profile, runtime (driver entry included),
/// settings and captured components.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ours {
    pub pin: PinnedProducer,
    pub trust: TrustProfile,
    pub runtime: Vec<GenerationRuntime>,
    pub settings_sha256: String,
    pub components: DescriptorComponents,
    pub source_set_id: String,
}

/// Everything a use's mode depends on (design §4).
#[derive(Clone, Debug)]
pub struct ModeFacts<'a> {
    /// The pin's delta mode is qualified for this driver; its TypeScript version, then.
    pub qualified: Option<&'a str>,
    /// The automatic owner asked for a full reconciliation run.
    pub full_requested: bool,
    /// The revision of the driver's last completed emission.
    pub emitted: Option<&'a str>,
    /// A non-document input changed since that emission.
    pub inputs_changed: bool,
    pub base: Option<&'a SelectedBase>,
    pub ours: &'a Ours,
}

/// A delta on `base` from the driver's revision, or a full emission for a reason.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Mode {
    Full(&'static str),
    Delta {
        from: String,
        base: DeltaBase,
        typescript: String,
    },
}

fn trust_of(trust: TrustProfile) -> GenerationTrust {
    match trust {
        TrustProfile::Restricted => GenerationTrust::Restricted,
        TrustProfile::Trusted => GenerationTrust::Trusted,
    }
}

/// The mode of one use. A delta is asked for only when every condition holds: a qualified pin,
/// no reconciliation due, a driver that has emitted, unchanged non-document inputs, and a full
/// selected base of the identical producer, trust profile, runtime and settings whose captured
/// components equal this run's. Otherwise the use is full.
pub fn decide(facts: &ModeFacts<'_>) -> Mode {
    let Some(typescript) = facts.qualified else {
        return Mode::Full("not qualified");
    };
    if facts.full_requested {
        return Mode::Full("reconciliation");
    }
    let Some(from) = facts.emitted else {
        return Mode::Full("first use");
    };
    if facts.inputs_changed {
        return Mode::Full("inputs changed");
    }
    let Some(base) = facts.base else {
        return Mode::Full("no base");
    };
    let descriptor = &base.descriptor;
    let ours = facts.ours;
    let same_identity = descriptor.delta.is_none()
        && descriptor.producer.name == ours.pin.name
        && descriptor.producer.version == ours.pin.version
        && descriptor.producer.executable_hash == ours.pin.executable_hash
        && descriptor.trust_origin == ours.pin.trust_origin
        && descriptor.profile_id == ours.pin.profile_id
        && descriptor.generation.as_ref().is_some_and(|generation| {
            generation.trust_profile == Some(trust_of(ours.trust))
                && generation.runtime == ours.runtime
        })
        && base.settings_sha256.as_deref() == Some(ours.settings_sha256.as_str());
    if !same_identity {
        return Mode::Full("base identity");
    }
    if descriptor.components != ours.components || descriptor.source_set.id != ours.source_set_id {
        return Mode::Full("base components");
    }
    Mode::Delta {
        from: from.to_owned(),
        base: DeltaBase {
            base_descriptor_sha256: base.descriptor_sha256.clone(),
            base_source_revision: descriptor.source_revision.clone(),
        },
        typescript: typescript.to_owned(),
    }
}

/// Check a delta reply against the request: every re-emitted document is a document of a
/// requested language at the run's revision, and the driver loaded the qualified TypeScript.
pub fn check_delta(
    reemitted: &BTreeSet<String>,
    requested: &BTreeSet<String>,
    typescript: &str,
    qualified: &str,
) -> Result<()> {
    ensure!(
        typescript == qualified,
        "resident: delta from another TypeScript"
    );
    ensure!(
        reemitted.is_subset(requested),
        "resident: re-emitted document outside the request"
    );
    Ok(())
}

/// The run record's note for a use: `resident: delta`, `resident: full` or
/// `resident: full (<reason>)`.
pub fn note(reply: &Reply, asked: &Mode) -> String {
    match (reply, asked) {
        (Reply::Delta { .. }, _) => "resident: delta".to_owned(),
        (
            Reply::Full {
                reason: Some(reason),
                ..
            },
            _,
        ) => format!("resident: full (escalated: {reason})"),
        (_, Mode::Full(reason)) => format!("resident: full ({reason})"),
        _ => "resident: full".to_owned(),
    }
}

#[cfg(test)]
#[path = "resident_use_tests.rs"]
mod tests;
