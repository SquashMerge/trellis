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

/// A fingerprint of what Pyrefly reads outside the worktree: for every site-packages directory,
/// each top-level entry's name, kind, size and modification time, and the size and modification
/// time of every `*.dist-info/METADATA` and `RECORD` and `*.pth` file (an install, upgrade or
/// removal changes these); and the bytes of a custom typeshed's `VERSIONS`. An edit inside an
/// installed module that keeps its package's directory entry is not seen (a documented limit:
/// the reconciliation full run picks it up).
pub fn fingerprint(site_packages: &[PathBuf], typeshed_versions: Option<&Path>) -> String {
    let mut hash = Sha256::new();
    let mut put = |text: &str| {
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    };
    for root in site_packages {
        put(&root.to_string_lossy());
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
                    put(&stat(&entry.join(file)));
                }
            }
        }
    }
    if let Some(versions) = typeshed_versions {
        put(&versions.to_string_lossy());
        match std::fs::read(versions) {
            Ok(bytes) => put(&hex(&Sha256::digest(&bytes))),
            Err(error) => put(&format!("unreadable {}", error.kind())),
        }
    }
    hex(&hash.finalize())
}

/// A path's name, kind, size and modification time, without following a symbolic link.
fn stat(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            use std::os::unix::fs::MetadataExt;
            let kind = if meta.is_dir() {
                "d"
            } else if meta.is_symlink() {
                "l"
            } else {
                "f"
            };
            format!(
                "{name}\0{kind}\0{}\0{}.{}",
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec()
            )
        }
        Err(error) => format!("{name}\0missing {}", error.kind()),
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
        // A missing directory is a value of its own, not an error.
        assert_ne!(
            fingerprint(&[dir.join("gone")], None),
            fingerprint(&[], None)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
