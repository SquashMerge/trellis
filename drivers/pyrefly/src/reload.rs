//! When a delta step needs a new server (#1508 amendment A2, the #1507 spike's condition C2).
//!
//! Pyrefly's dependency tracking covers the Python modules it loads, but not what it reads once,
//! when a check's configuration and SCIP writer are set up: its config files and the files they
//! extend, the files that mark a project root, the pytest configuration the SCIP writer reads
//! to tell test files apart, and the installed packages (`.pth` files, `*.dist-info` metadata
//! that names a dependency's package and version, stub packages, any installed module) and a
//! custom typeshed's `VERSIONS`. A step that changes one of these answers `reload`, and Trellis
//! starts a new server, whose first use is a full emission.
//!
//! The site-packages directories and a custom typeshed lie outside the worktree Trellis syncs,
//! so the driver fingerprints them itself, at every full emission, and compares the fingerprint
//! at every delta.

use pyrefly_config::config::ConfigFile;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The files pytest reads its configuration from, which the SCIP writer's `TestFiles` reads at
/// the project root to mark test files (Pyrefly's `report/scip/test_files.rs`, `CONFIG_FILES`).
pub const PYTEST_CONFIG_NAMES: &[&str] = &[
    "pytest.toml",
    ".pytest.toml",
    "pytest.ini",
    ".pytest.ini",
    "tox.ini",
    "setup.cfg",
];

/// Why changing the file at `path` needs a new server, if it does: one of the file names above,
/// one of the loaded configs or a file they extend (`configs`), a `.pth` file, or a file in a
/// site-packages directory (`site_packages`).
pub fn reason(path: &Path, configs: &[PathBuf], site_packages: &[PathBuf]) -> Option<String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let named = ConfigFile::CONFIG_FILE_NAMES.contains(&name)
        || ConfigFile::ADDITIONAL_ROOT_FILE_NAMES.contains(&name)
        || PYTEST_CONFIG_NAMES.contains(&name)
        || name == ConfigFile::TYPESHED_VERSIONS_FILE_NAME
        || ConfigFile::is_watched_metadata(path);
    if named {
        return Some(format!("config: {name}"));
    }
    if configs.iter().any(|config| config == path) {
        return Some("config: extended".to_owned());
    }
    if site_packages.iter().any(|root| path.starts_with(root)) {
        return Some("site-packages".to_owned());
    }
    None
}

/// A fingerprint of what Pyrefly reads outside the worktree, as it reads it, through symbolic
/// links: for every site-packages directory, each top-level entry's name, the link it is (if
/// any), and the kind, size and modification time of what it names; the bytes of every
/// `*.dist-info/METADATA` and `RECORD` (which name a dependency's package and version) and of
/// every `*.pth` file; and the bytes of a custom typeshed's `VERSIONS`. An install, upgrade or
/// removal, or an edit of a linked target, changes it. An edit inside an installed module that
/// keeps its package's directory entry is not seen (a documented limit: the reconciliation full
/// run picks it up).
pub fn fingerprint(site_packages: &[PathBuf], typeshed_versions: Option<&Path>) -> String {
    let mut hash = Sha256::new();
    let mut put = |text: &str| {
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    };
    for root in site_packages {
        put(&root.to_string_lossy());
        put(&stat(root));
        let mut entries: Vec<PathBuf> = match std::fs::read_dir(root) {
            Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
            Err(error) => {
                put(&format!("unreadable {}", error.kind()));
                continue;
            }
        };
        entries.sort();
        for entry in entries {
            put(&stat(&entry));
            let name = entry
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if name.ends_with(".dist-info") {
                for file in ["METADATA", "RECORD"] {
                    let file = entry.join(file);
                    put(&stat(&file));
                    put(&content(&file));
                }
            } else if name.ends_with(".pth") {
                put(&content(&entry));
            }
        }
    }
    if let Some(versions) = typeshed_versions {
        put(&versions.to_string_lossy());
        put(&stat(versions));
        put(&content(versions));
    }
    hex(&hash.finalize())
}

/// A path's name, the link it is (if any), and the kind, size and modification time of what it
/// names, following links as Pyrefly's reads do.
fn stat(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let link = std::fs::read_link(path)
        .map(|target| target.to_string_lossy().into_owned())
        .unwrap_or_default();
    match std::fs::metadata(path) {
        Ok(meta) => {
            use std::os::unix::fs::MetadataExt;
            let kind = if meta.is_dir() { "d" } else { "f" };
            format!(
                "{name}\0{link}\0{kind}\0{}\0{}.{}",
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec()
            )
        }
        Err(error) => format!("{name}\0{link}\0missing {}", error.kind()),
    }
}

/// The SHA-256 of a file's bytes, read through links, or why it could not be read.
fn content(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => hex(&Sha256::digest(&bytes)),
        Err(error) => format!("unreadable {}", error.kind()),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_pytest_and_metadata_files_reload_at_any_depth() {
        for path in [
            "/w/pyproject.toml",
            "/w/sub/pyproject.toml",
            "/w/pyrefly.toml",
            "/w/.pyrefly.toml",
            "/w/uv.lock",
            "/w/mypy.ini",
            "/w/pyrightconfig.json",
            "/w/setup.cfg",
            "/w/tox.ini",
            "/w/pytest.ini",
            "/w/.pytest.ini",
            "/w/pytest.toml",
            "/w/.pytest.toml",
            "/w/typeshed/stdlib/VERSIONS",
            "/w/lib/extra.pth",
        ] {
            assert!(reason(Path::new(path), &[], &[]).is_some(), "{path}");
        }
        for path in [
            "/w/pkg/core.py",
            "/w/conftest.py",
            "/w/README.md",
            "/w/setup.py",
        ] {
            assert_eq!(reason(Path::new(path), &[], &[]), None, "{path}");
        }
    }

    #[test]
    fn extended_configs_and_site_packages_reload() {
        let configs = [PathBuf::from("/w/conf/base.toml")];
        let site = [PathBuf::from("/w/.venv/lib/site-packages")];
        assert_eq!(
            reason(Path::new("/w/conf/base.toml"), &configs, &site).as_deref(),
            Some("config: extended")
        );
        assert_eq!(
            reason(
                Path::new("/w/.venv/lib/site-packages/x/__init__.py"),
                &configs,
                &site
            )
            .as_deref(),
            Some("site-packages")
        );
        assert_eq!(
            reason(Path::new("/w/conf/other.toml"), &configs, &site),
            None
        );
    }

    #[test]
    fn the_fingerprint_sees_installs_metadata_and_versions() {
        let dir = std::env::temp_dir().join(format!("pyrefly-driver-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let site = dir.join("site");
        let dist = site.join("dep-1.0.dist-info");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("METADATA"), "Name: dep\nVersion: 1.0\n").unwrap();
        std::fs::write(dist.join("RECORD"), "dep/__init__.py,,\n").unwrap();
        let versions = dir.join("VERSIONS");
        std::fs::write(&versions, "os: 3.0-\n").unwrap();
        let roots = [site.clone()];
        let first = fingerprint(&roots, Some(&versions));
        assert_eq!(first, fingerprint(&roots, Some(&versions)));
        // A METADATA rewritten with another size (a version change).
        std::fs::write(dist.join("METADATA"), "Name: dep\nVersion: 1.10\n").unwrap();
        let second = fingerprint(&roots, Some(&versions));
        assert_ne!(first, second);
        // A new top-level entry (an install, a stub package, a .pth file).
        std::fs::write(site.join("extra.pth"), "/x\n").unwrap();
        let third = fingerprint(&roots, Some(&versions));
        assert_ne!(second, third);
        // A typeshed VERSIONS edit.
        std::fs::write(&versions, "os: 3.1-\n").unwrap();
        assert_ne!(third, fingerprint(&roots, Some(&versions)));
        // The target of a linked METADATA is edited: the link itself is unchanged, but what
        // Pyrefly reads is not (#1521 review). Same size, same second, other bytes.
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let target = elsewhere.join("METADATA");
        std::fs::write(&target, "Name: dep\nVersion: 1.0\n").unwrap();
        std::fs::remove_file(dist.join("METADATA")).unwrap();
        std::os::unix::fs::symlink(&target, dist.join("METADATA")).unwrap();
        let linked = fingerprint(&roots, Some(&versions));
        std::fs::write(&target, "Name: dep\nVersion: 2.0\n").unwrap();
        assert_ne!(linked, fingerprint(&roots, Some(&versions)));
        // A linked package directory, retargeted.
        let package_a = elsewhere.join("a");
        let package_b = elsewhere.join("b");
        std::fs::create_dir_all(&package_a).unwrap();
        std::fs::create_dir_all(package_b.join("sub")).unwrap();
        std::os::unix::fs::symlink(&package_a, site.join("linked")).unwrap();
        let before = fingerprint(&roots, Some(&versions));
        std::fs::remove_file(site.join("linked")).unwrap();
        std::os::unix::fs::symlink(&package_b, site.join("linked")).unwrap();
        assert_ne!(before, fingerprint(&roots, Some(&versions)));
        // A linked .pth file's target, edited in place.
        let pth = elsewhere.join("paths.pth");
        std::fs::write(&pth, "/a\n").unwrap();
        std::os::unix::fs::symlink(&pth, site.join("paths.pth")).unwrap();
        let before = fingerprint(&roots, Some(&versions));
        std::fs::write(&pth, "/b\n").unwrap();
        assert_ne!(before, fingerprint(&roots, Some(&versions)));
        // A missing directory is a value of its own, not an error.
        assert_ne!(
            fingerprint(&[dir.join("gone")], None),
            fingerprint(&[], None)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
