//! scip-typescript module markers resolved against authenticated package roots.
//!
//! Owner ruling 2026-10-29 (#443): an empty-range module-definition marker is valid when its
//! module path equals the document path relative to the producer's project root or the
//! nearest package root. The project root is the descriptor's bound workspace root. Package
//! roots are the `package.json` files retained in the captured native config, never the
//! symbol string.
//!
//! Python module markers resolve against the checkout root and the source roots the captured
//! root `pyproject.toml` declares (#771, #1506): a document's module path is its path below the
//! longest declared root that contains it, else below the checkout root.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The npm package identity scip-typescript derives from one `package.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Package {
    name: String,
    version: String,
}

impl Package {
    fn anonymous() -> Self {
        Self {
            name: String::new(),
            version: String::new(),
        }
    }

    /// scip-typescript 0.4.0 `Packages.symbol`: a string `name` with a string `version`, or
    /// `HEAD` when the version is missing; anything else is the anonymous package.
    fn from_manifest(bytes: &[u8]) -> Self {
        let Ok(Value::Object(manifest)) = serde_json::from_slice::<Value>(bytes) else {
            return Self::anonymous();
        };
        let Some(Value::String(name)) = manifest.get("name") else {
            return Self::anonymous();
        };
        let version = match manifest.get("version") {
            Some(Value::String(version)) => version.clone(),
            _ => "HEAD".to_owned(),
        };
        // A symbol spells an empty field as `.`, which parses back to empty.
        let field = |text: &str| {
            if text == "." {
                String::new()
            } else {
                text.to_owned()
            }
        };
        Self {
            name: field(name),
            version: field(&version),
        }
    }
}

/// Package roots keyed by workspace-relative directory (`""` is the workspace root), and the
/// declared Python source roots, longest first.
#[derive(Debug, Default, Clone)]
pub struct ModuleRoots {
    packages: BTreeMap<String, Package>,
    python: Vec<String>,
}

/// Literal source-root directories a root `pyproject.toml` declares (#771, #1506): uv workspace
/// `members`, setuptools `package-dir` `""` and `packages.find.where`, the parent directories of
/// hatch wheel `packages`, Poetry `packages` `from`, and uv's build-backend `module-root`. A
/// malformed manifest, a non-string entry or an absolute, traversing or glob entry declares
/// nothing. No nested manifest, installed distribution or `sys.path` is read.
pub fn python_source_roots(bytes: &[u8]) -> BTreeSet<String> {
    let Some(table) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(text).ok())
    else {
        return BTreeSet::new();
    };
    let at = |path: &[&str]| -> Option<&toml::Value> {
        let mut value = table.get(path[0]);
        for key in &path[1..] {
            value = value.and_then(|value| value.get(key));
        }
        value
    };
    let strings = |path: &[&str]| -> Vec<&str> {
        match at(path) {
            Some(toml::Value::Array(items)) => {
                items.iter().filter_map(toml::Value::as_str).collect()
            }
            Some(toml::Value::String(item))
                if matches!(path.last(), Some(&"" | &"module-root")) =>
            {
                vec![item]
            }
            _ => Vec::new(),
        }
    };
    let poetry_from: Vec<&str> = match at(&["tool", "poetry", "packages"]) {
        Some(toml::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("from").and_then(toml::Value::as_str))
            .collect(),
        _ => Vec::new(),
    };
    let mut roots = BTreeSet::new();
    for (entries, parent) in [
        (strings(&["tool", "uv", "workspace", "members"]), false),
        (strings(&["tool", "setuptools", "package-dir", ""]), false),
        (
            strings(&["tool", "setuptools", "packages", "find", "where"]),
            false,
        ),
        (
            strings(&["tool", "hatch", "build", "targets", "wheel", "packages"]),
            true,
        ),
        (poetry_from, false),
        (
            strings(&["tool", "uv", "build-backend", "module-root"]),
            false,
        ),
    ] {
        for entry in entries {
            let entry = entry.strip_prefix("./").unwrap_or(entry);
            let entry = entry.strip_suffix('/').unwrap_or(entry);
            let literal = entry.split('/').all(|segment| {
                !matches!(segment, "" | "." | "..")
                    && !segment.contains(['\\', ':', '*', '?', '[', ']', '{', '}', '!'])
            });
            let root = if parent {
                entry.rsplit_once('/').map(|(root, _)| root)
            } else {
                Some(entry)
            };
            if let Some(root) = root.filter(|_| literal) {
                roots.insert(root.to_owned());
            }
        }
    }
    roots
}

/// The longest of `roots` (longest first) that is an ancestor directory of `path`, or `""`.
pub fn python_root<'r>(roots: &'r [String], path: &str) -> &'r str {
    roots
        .iter()
        .find(|root| {
            path.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .map_or("", String::as_str)
}

/// `roots` ordered longest first, then by name, so the first that contains a path is the longest.
pub fn longest_first(roots: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut roots: Vec<String> = roots.into_iter().collect();
    roots.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    roots.dedup();
    roots
}

impl ModuleRoots {
    /// Reads the present `package.json` entries of a retained native config.
    pub fn from_native_config(config: &[Value]) -> Self {
        let mut packages = BTreeMap::new();
        let mut python = Vec::new();
        for entry in config {
            let (Some(path), Some("present"), Some(bytes)) = (
                entry["path"].as_str(),
                entry["type"].as_str(),
                entry["bytes"].as_str(),
            ) else {
                continue;
            };
            if path == "pyproject.toml" {
                if let Ok(bytes) = hex::decode(bytes) {
                    python = longest_first(python_source_roots(&bytes));
                }
                continue;
            }
            let dir = match path.strip_suffix("package.json") {
                Some("") => "",
                Some(dir) => match dir.strip_suffix('/') {
                    Some(dir) => dir,
                    None => continue,
                },
                None => continue,
            };
            let Ok(bytes) = hex::decode(bytes) else {
                continue;
            };
            packages.insert(dir.to_owned(), Package::from_manifest(&bytes));
        }
        Self { packages, python }
    }

    /// The path of a Python `document` below its module root: the longest declared source root
    /// that contains it, else the checkout root (#1506).
    pub(crate) fn python_module_relative<'d>(&self, document: &'d str) -> &'d str {
        match python_root(&self.python, document) {
            "" => document,
            root => &document[root.len() + 1..],
        }
    }

    /// The package and module path scip-typescript assigns to `document`: the nearest
    /// ancestor directory with a `package.json`, else the project (workspace) root.
    fn resolve<'d>(&self, document: &'d str) -> (Package, &'d str) {
        let mut dir = document;
        loop {
            dir = dir.rsplit_once('/').map_or("", |(parent, _)| parent);
            let relative = if dir.is_empty() {
                document
            } else {
                &document[dir.len() + 1..]
            };
            if let Some(package) = self.packages.get(dir) {
                return (package.clone(), relative);
            }
            if dir.is_empty() {
                return (Package::anonymous(), relative);
            }
        }
    }

    /// Whether `symbol` is exactly the module marker of `document` under its package root.
    pub(crate) fn names_document(&self, symbol: &scip::types::Symbol, document: &str) -> bool {
        let Some(path) = typescript_module_path(symbol) else {
            return false;
        };
        let (package, relative) = self.resolve(document);
        let (manager, name, version) = symbol.package.as_ref().map_or(("", "", ""), |p| {
            (&p.manager[..], &p.name[..], &p.version[..])
        });
        manager == "npm" && name == package.name && version == package.version && path == relative
    }
}

/// The module path of a scip-typescript file marker: every descriptor is a package segment.
pub(crate) fn typescript_module_path(symbol: &scip::types::Symbol) -> Option<String> {
    use scip::types::descriptor::Suffix;
    (symbol.scheme == "scip-typescript"
        && !symbol.descriptors.is_empty()
        && symbol
            .descriptors
            .iter()
            .all(|descriptor| descriptor.suffix.enum_value() == Ok(Suffix::Package)))
    .then(|| {
        symbol
            .descriptors
            .iter()
            .map(|descriptor| descriptor.name.as_str())
            .collect::<Vec<_>>()
            .join("/")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roots(manifests: &[(&str, &str)]) -> ModuleRoots {
        let config: Vec<Value> = manifests
            .iter()
            .map(|(path, text)| {
                json!({"path": path, "type": "present", "bytes": hex::encode(text), "byteLength": text.len()})
            })
            .chain([json!({"path": "Cargo.toml", "type": "present", "bytes": "00"})])
            .chain([json!({"path": "lib/package.json", "type": "absent"})])
            .collect();
        ModuleRoots::from_native_config(&config)
    }

    fn names(roots: &ModuleRoots, symbol: &str, document: &str) -> bool {
        roots.names_document(&scip::symbol::parse_symbol(symbol).unwrap(), document)
    }

    /// #1506: the declared Python source roots, and a path below the longest that holds it.
    #[test]
    fn python_source_roots_are_the_declared_literal_roots() {
        let declared = r#"
[tool.uv.workspace]
members = ["plugins/a", "./plugins/b/", "packages/*", "../outside", "/abs", ".", "", 7]
[tool.setuptools]
package-dir = { "" = "src", "named" = "lib/named" }
[tool.setuptools.packages.find]
where = ["lib"]
[tool.hatch.build.targets.wheel]
packages = ["core", "pkgs/one/one"]
[tool.poetry]
packages = [{ include = "app", from = "py" }, { include = "other" }]
[tool.uv.build-backend]
module-root = "source"
"#;
        assert_eq!(
            python_source_roots(declared.as_bytes())
                .into_iter()
                .collect::<Vec<_>>(),
            [
                "lib",
                "pkgs/one",
                "plugins/a",
                "plugins/b",
                "py",
                "source",
                "src"
            ]
        );
        assert!(python_source_roots(b"[tool.uv.workspace\nmembers = ['a']").is_empty());
        let roots = roots(&[("pyproject.toml", declared)]);
        assert_eq!(roots.python_module_relative("src/pkg/a.py"), "pkg/a.py");
        assert_eq!(roots.python_module_relative("plugins/a/m.py"), "m.py");
        assert_eq!(roots.python_module_relative("srcx/a.py"), "srcx/a.py");
        assert_eq!(roots.python_module_relative("tools/a.py"), "tools/a.py");
        assert_eq!(
            longest_first(["a".to_owned(), "a/b".to_owned(), "c".to_owned()]),
            ["a/b", "a", "c"]
        );
    }

    #[test]
    fn markers_resolve_against_the_nearest_package_root_or_project_root() {
        let roots = roots(&[
            ("package.json", r#"{"name":"root","version":"2.0.0"}"#),
            ("tools/x/package.json", r#"{"name":"@s/x"}"#),
            ("tools/y/package.json", r#"{"version":"1.0.0"}"#),
            ("tools/z/package.json", "not json"),
        ]);
        assert!(names(
            &roots,
            "scip-typescript npm root 2.0.0 src/`a.js`/",
            "src/a.js"
        ));
        assert!(names(
            &roots,
            "scip-typescript npm @s/x HEAD `a.js`/",
            "tools/x/a.js"
        ));
        assert!(names(
            &roots,
            "scip-typescript npm @s/x HEAD lib/`a.js`/",
            "tools/x/lib/a.js"
        ));
        assert!(names(
            &roots,
            "scip-typescript npm . . `a.js`/",
            "tools/y/a.js"
        ));
        assert!(names(
            &roots,
            "scip-typescript npm . . `a.js`/",
            "tools/z/a.js"
        ));
        // Wrong package, version, manager, path, or a nearer root that was skipped.
        assert!(!names(
            &roots,
            "scip-typescript npm other 2.0.0 src/`a.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &roots,
            "scip-typescript npm root 1.0.0 src/`a.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &roots,
            "scip-typescript pip root 2.0.0 src/`a.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &roots,
            "scip-typescript npm root 2.0.0 src/`b.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &roots,
            "scip-typescript npm root 2.0.0 tools/x/`a.js`/",
            "tools/x/a.js"
        ));
        assert!(!names(
            &roots,
            "scip-typescript npm root 2.0.0 `a.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &roots,
            "scip-typescript npm root 2.0.0 src/`a.js`/f().",
            "src/a.js"
        ));
        let anonymous = ModuleRoots::default();
        assert!(names(
            &anonymous,
            "scip-typescript npm . . src/`a.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &anonymous,
            "scip-typescript npm root 2.0.0 src/`a.js`/",
            "src/a.js"
        ));
        assert!(!names(
            &anonymous,
            "scip-typescript npm . . Users/me/src/`a.js`/",
            "src/a.js"
        ));
    }
}
