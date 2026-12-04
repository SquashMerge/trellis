//! #1506: Pyrefly's release install fetches the archive with `curl`, extracts its one
//! executable with `tar`, and installs it only when its SHA-256 is the pin. `curl` is a fake
//! that copies a local archive; `tar` is the system's.
use super::doctor::ReleaseInstall;
use super::install::{ChildOutput, install_release};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const URL: &str = "https://example.invalid/pyrefly-test.tar.gz";

/// A `curl` that records its argv and copies `archive` to its `--output`.
fn fake_curl(dir: &Path, archive: &Path) -> PathBuf {
    let curl = dir.join("curl");
    let record = dir.join("curl.argv");
    fs::write(
        &curl,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{record}'\nwhile [ $# -gt 1 ]; do\n  \
             if [ \"$1\" = --output ]; then cp '{archive}' \"$2\"; exit $?; fi\n  shift\ndone\n\
             exit 22\n",
            record = record.display(),
            archive = archive.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
    curl
}

/// A `.tar.gz` holding `pyrefly` with `bytes`, built with the system `tar`.
fn archive(dir: &Path, bytes: &[u8]) -> PathBuf {
    let content = dir.join("content");
    fs::create_dir_all(&content).unwrap();
    fs::write(content.join("pyrefly"), bytes).unwrap();
    fs::write(content.join("README"), b"other member\n").unwrap();
    let archive = dir.join("release.tar.gz");
    let status = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&content)
        .args(["pyrefly", "README"])
        .status()
        .unwrap();
    assert!(status.success());
    archive
}

fn release(home: &Path, bytes: &[u8]) -> ReleaseInstall {
    ReleaseInstall {
        url: URL.into(),
        member: "pyrefly",
        sha256: hex::encode(Sha256::digest(bytes)),
        destination: home.join(".local/bin/pyrefly"),
    }
}

fn tar() -> PathBuf {
    ["/usr/bin/tar", "/bin/tar"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .expect("a system tar")
}

/// Nothing but the destination is left in its directory: the private directory is gone.
fn leftovers(home: &Path) -> Vec<String> {
    fs::read_dir(home.join(".local/bin"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name != "pyrefly")
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_release_whose_executable_is_the_pin_is_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let curl = fake_curl(tmp.path(), &archive(tmp.path(), b"pinned pyrefly"));
    let release = release(&home, b"pinned pyrefly");
    // A previous binary at the destination is replaced.
    fs::create_dir_all(home.join(".local/bin")).unwrap();
    fs::write(&release.destination, b"old pyrefly").unwrap();
    install_release(&release, &curl, &tar(), &ChildOutput::Inherit).unwrap();
    assert_eq!(fs::read(&release.destination).unwrap(), b"pinned pyrefly");
    let mode = fs::metadata(&release.destination)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert!(leftovers(&home).is_empty(), "{:?}", leftovers(&home));
    // `curl` fetched exactly the pinned URL, over https only, bounded.
    let argv = fs::read_to_string(tmp.path().join("curl.argv")).unwrap();
    let argv: Vec<&str> = argv.lines().collect();
    assert_eq!(argv.last(), Some(&URL));
    for flag in [
        "--fail",
        "--proto",
        "=https",
        "--proto-redir",
        "--max-filesize",
    ] {
        assert!(argv.contains(&flag), "{argv:?}");
    }
}

#[test]
fn a_release_whose_executable_is_not_the_pin_installs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let curl = fake_curl(tmp.path(), &archive(tmp.path(), b"some other pyrefly"));
    let release = release(&home, b"pinned pyrefly");
    let error = install_release(&release, &curl, &tar(), &ChildOutput::Inherit)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("install_failed: the downloaded pyrefly has sha256 "),
        "{error}"
    );
    assert!(error.contains(&release.sha256), "{error}");
    assert!(!release.destination.exists());
    assert!(leftovers(&home).is_empty(), "{:?}", leftovers(&home));
}

#[test]
fn a_failed_fetch_or_a_missing_member_installs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let release = release(&home, b"pinned pyrefly");
    // `curl` fails (as `--fail` does on an HTTP error).
    let failing = tmp.path().join("failing-curl");
    fs::write(&failing, "#!/bin/sh\nexit 22\n").unwrap();
    fs::set_permissions(&failing, fs::Permissions::from_mode(0o755)).unwrap();
    let error = install_release(&release, &failing, &tar(), &ChildOutput::Inherit)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("install_failed: `curl` exited with"),
        "{error}"
    );
    assert!(!release.destination.exists());
    assert!(leftovers(&home).is_empty());
    // An archive without the member.
    let content = tmp.path().join("other");
    fs::create_dir_all(&content).unwrap();
    fs::write(content.join("README"), b"no binary\n").unwrap();
    let archive = tmp.path().join("other.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&content)
            .arg("README")
            .status()
            .unwrap()
            .success()
    );
    let curl = fake_curl(tmp.path(), &archive);
    let error = install_release(&release, &curl, &tar(), &ChildOutput::Inherit)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("install_failed: `tar` exited with"),
        "{error}"
    );
    assert!(!release.destination.exists());
    assert!(leftovers(&home).is_empty());
}

/// A symlink named like the executable is never followed or installed.
#[test]
fn a_symlinked_member_installs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let content = tmp.path().join("content");
    fs::create_dir_all(&content).unwrap();
    fs::write(tmp.path().join("target"), b"pinned pyrefly").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("target"), content.join("pyrefly")).unwrap();
    let archive = tmp.path().join("link.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&content)
            .arg("pyrefly")
            .status()
            .unwrap()
            .success()
    );
    let curl = fake_curl(tmp.path(), &archive);
    let release = release(&home, b"pinned pyrefly");
    let error = install_release(&release, &curl, &tar(), &ChildOutput::Inherit)
        .unwrap_err()
        .to_string();
    assert!(error.contains("holds no regular file pyrefly"), "{error}");
    assert!(!release.destination.exists());
}
