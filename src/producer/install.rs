//! `trellis producer install <producer>` (#880): the only place Trellis runs a producer's
//! install command, and only on that explicit CLI command. It prints the pinned command, asks
//! for confirmation on a terminal unless `--yes` is given, runs exactly that command, and then
//! checks the producer again with `producer doctor`. It never installs a prerequisite. The
//! daemon, `producer plan`, `run`, `pickup`, auto-runs and every read never reach this module;
//! the producer spawn inventory test enforces that.
//!
//! Pyrefly's command is a pinned release archive (#1506): `curl` fetches it into a private
//! directory beside the destination, `tar` extracts its one executable, and the executable is
//! moved into place only when its SHA-256 is the host target's pin. scip-java's is a pinned
//! release launcher (#1510): `curl` fetches it the same way, and it is made executable and
//! moved into place only when its SHA-256 is the pin.

use super::ProducerName;
use super::detect::Declared;
use super::doctor::{self, DownloadInstall, InstallCommand, ProducerReport, ReleaseInstall, State};
use anyhow::{Context, Result, bail};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitStatus;

/// The largest release archive or launcher `curl` fetches.
const MAX_RELEASE_BYTES: u64 = 256 * 1024 * 1024;

pub const PREREQUISITE_MISSING: &str = "prerequisite_missing";
pub const CONFIRMATION_REQUIRED: &str = "confirmation_required";
pub const INSTALL_DECLINED: &str = "install_declined";
pub const INSTALL_FAILED: &str = "install_failed";
pub const NO_INSTALL_COMMAND: &str = "no_install_command";

/// What `producer install` does once the command has been printed.
pub enum Confirmation {
    /// `--yes`: no prompt.
    Assumed,
    /// Ask on the terminal; refuse when stdin is not one.
    Ask,
}

/// Where the install command's stdout goes. Its stderr is always the CLI's stderr.
pub enum ChildOutput {
    Inherit,
    /// `--json`: the CLI's stdout carries only the JSON report.
    Stderr,
}

/// Run `producer`'s pinned install command under `declared` and return the doctor entry
/// afterwards. A producer that is already ready runs nothing. Progress goes to `out`.
pub fn run_pinned_install(
    producer: ProducerName,
    declared: &Declared,
    confirmation: Confirmation,
    child_output: ChildOutput,
    out: &mut dyn Write,
) -> Result<ProducerReport> {
    let before = doctor::check(producer, declared);
    if before.state == State::Ready {
        writeln!(
            out,
            "{} is already ready ({}); nothing was run.",
            producer.as_str(),
            before.pinned
        )?;
        return Ok(before);
    }
    let Some(command) = doctor::pinned_install(producer, &declared.home) else {
        bail!(
            "{NO_INSTALL_COMMAND}: {} has no pinned install command; nothing was run",
            producer.as_str()
        );
    };
    writeln!(out, "Pinned install command for {}:", producer.as_str())?;
    writeln!(out, "  {}", command.display())?;
    // The output directory the command writes into, created first when absent.
    let create = command
        .output()
        .and_then(Path::parent)
        .filter(|dir| !dir.is_dir())
        .map(Path::to_path_buf);
    if let Some(dir) = &create {
        writeln!(out, "  (creates {} first)", dir.display())?;
    }
    let missing: Vec<String> = before
        .prerequisites
        .iter()
        .filter(|need| !need.present && need.needed_for.contains(&"install"))
        .map(|need| format!("{} ({})", need.name, need.detail))
        .collect();
    if !missing.is_empty() {
        bail!(
            "{PREREQUISITE_MISSING}: {}; Trellis does not install prerequisites, nothing was run",
            missing.join("; ")
        );
    }
    // Every tool the command runs, found on the declared PATH before anything runs.
    let tools: Vec<&str> = match &command {
        InstallCommand::Run { argv } => vec![argv[0].as_str()],
        // GNU tar runs `gzip` itself, from the same PATH.
        InstallCommand::Release(_) => vec!["curl", "tar", "gzip"],
        InstallCommand::Download(_) => vec!["curl"],
    };
    let mut programs = Vec::new();
    for tool in tools {
        let Some(program) = doctor::on_path(tool, declared) else {
            bail!("{PREREQUISITE_MISSING}: no {tool} on the declared PATH; nothing was run");
        };
        programs.push(program);
    }
    if let Confirmation::Ask = confirmation {
        let stdin = std::io::stdin();
        if !stdin.is_terminal() {
            bail!(
                "{CONFIRMATION_REQUIRED}: stdin is not a terminal; pass --yes to run the pinned \
                 command; nothing was run"
            );
        }
        let mut stderr = std::io::stderr();
        write!(stderr, "Run it? [y/N] ")?;
        stderr.flush()?;
        let mut answer = String::new();
        stdin.lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "YES" | "Yes") {
            bail!("{INSTALL_DECLINED}: nothing was run");
        }
    }
    out.flush()?;
    if let Some(dir) = &create {
        std::fs::create_dir_all(dir)?;
    }
    match &command {
        InstallCommand::Run { argv } => {
            // Adding the component must never install the toolchain, a prerequisite.
            let rustup = producer == ProducerName::RustAnalyzer;
            let status = run(&programs[0], &argv[1..], &child_output, rustup)?;
            if !status.success() {
                bail!(
                    "{INSTALL_FAILED}: `{}` exited with {status}",
                    command.display()
                );
            }
        }
        InstallCommand::Release(release) => {
            install_release(release, &programs[0], &programs[1], &child_output)?;
        }
        InstallCommand::Download(download) => {
            install_download(download, &programs[0], &child_output)?;
        }
    }
    let after = doctor::check(producer, declared);
    Ok(after)
}

/// Run one install tool with `args`, its stdout as `child_output` says.
fn run(
    program: &Path,
    args: &[impl AsRef<OsStr>],
    child_output: &ChildOutput,
    rustup: bool,
) -> Result<ExitStatus> {
    let mut child = std::process::Command::new(program);
    child.args(args);
    if let ChildOutput::Stderr = child_output {
        child.stdout(std::io::stderr());
    }
    if rustup {
        child.env("RUSTUP_AUTO_INSTALL", "0");
    }
    Ok(child.status()?)
}

/// Fetch `release` with `curl`, extract its executable with `tar` into a private directory
/// beside the destination, and move it into place only when its SHA-256 is the pinned one. The
/// private directory is removed on every exit; a failure leaves the destination as it was.
pub fn install_release(
    release: &ReleaseInstall,
    curl: &Path,
    tar: &Path,
    child_output: &ChildOutput,
) -> Result<()> {
    let dir = release
        .destination
        .parent()
        .context("install destination has no directory")?;
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".trellis-install-")
        .tempdir_in(dir)
        .with_context(|| format!("create a private directory in {}", dir.display()))?;
    let archive = staging.path().join("release.tar.gz");
    let max = MAX_RELEASE_BYTES.to_string();
    let fetch: [&OsStr; 13] = [
        "--fail".as_ref(),
        "--location".as_ref(),
        "--silent".as_ref(),
        "--show-error".as_ref(),
        "--proto".as_ref(),
        "=https".as_ref(),
        "--proto-redir".as_ref(),
        "=https".as_ref(),
        "--max-filesize".as_ref(),
        max.as_ref(),
        "--output".as_ref(),
        archive.as_os_str(),
        release.url.as_ref(),
    ];
    let status = run(curl, &fetch, child_output, false)?;
    if !status.success() {
        bail!(
            "{INSTALL_FAILED}: `curl` exited with {status} fetching {}; nothing was installed",
            release.url
        );
    }
    let extract: [&OsStr; 5] = [
        "-xzf".as_ref(),
        archive.as_os_str(),
        "-C".as_ref(),
        staging.path().as_os_str(),
        release.member.as_ref(),
    ];
    let status = run(tar, &extract, child_output, false)?;
    if !status.success() {
        bail!(
            "{INSTALL_FAILED}: `tar` exited with {status} extracting {}; nothing was installed",
            release.member
        );
    }
    let extracted = staging.path().join(release.member);
    if !fs::symlink_metadata(&extracted).is_ok_and(|meta| meta.is_file()) {
        bail!(
            "{INSTALL_FAILED}: the archive holds no regular file {}; nothing was installed",
            release.member
        );
    }
    let observed = super::detect::sha256_of(&extracted)
        .map_err(|error| anyhow::anyhow!("{INSTALL_FAILED}: {error}; nothing was installed"))?;
    if observed != release.sha256 {
        bail!(
            "{INSTALL_FAILED}: the downloaded {} has sha256 {observed}, not the pinned {}; \
             nothing was installed",
            release.member,
            release.sha256
        );
    }
    fs::set_permissions(&extracted, fs::Permissions::from_mode(0o755))?;
    fs::rename(&extracted, &release.destination).with_context(|| {
        format!(
            "{INSTALL_FAILED}: move {} to {}",
            release.member,
            release.destination.display()
        )
    })?;
    Ok(())
}

/// Fetch `download` with `curl` (https only, redirects included, at most `MAX_RELEASE_BYTES`)
/// into a private directory beside the destination, and make it executable and move it into
/// place only when its SHA-256 is the pinned one (#1510). The private directory is removed on
/// every exit; a failure leaves the destination as it was.
pub fn install_download(
    download: &DownloadInstall,
    curl: &Path,
    child_output: &ChildOutput,
) -> Result<()> {
    let dir = download
        .destination
        .parent()
        .context("install destination has no directory")?;
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".trellis-install-")
        .tempdir_in(dir)
        .with_context(|| format!("create a private directory in {}", dir.display()))?;
    let file = staging.path().join("download");
    let max = MAX_RELEASE_BYTES.to_string();
    let fetch: [&OsStr; 13] = [
        "--fail".as_ref(),
        "--location".as_ref(),
        "--silent".as_ref(),
        "--show-error".as_ref(),
        "--proto".as_ref(),
        "=https".as_ref(),
        "--proto-redir".as_ref(),
        "=https".as_ref(),
        "--max-filesize".as_ref(),
        max.as_ref(),
        "--output".as_ref(),
        file.as_os_str(),
        download.url.as_ref(),
    ];
    let status = run(curl, &fetch, child_output, false)?;
    if !status.success() {
        bail!(
            "{INSTALL_FAILED}: `curl` exited with {status} fetching {}; nothing was installed",
            download.url
        );
    }
    if !fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file()) {
        bail!("{INSTALL_FAILED}: curl wrote no regular file; nothing was installed");
    }
    let observed = super::detect::sha256_of(&file)
        .map_err(|error| anyhow::anyhow!("{INSTALL_FAILED}: {error}; nothing was installed"))?;
    if observed != download.sha256 {
        bail!(
            "{INSTALL_FAILED}: the download has sha256 {observed}, not the pinned {}; nothing \
             was installed",
            download.sha256
        );
    }
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
    fs::rename(&file, &download.destination).with_context(|| {
        format!(
            "{INSTALL_FAILED}: move the download to {}",
            download.destination.display()
        )
    })?;
    Ok(())
}
