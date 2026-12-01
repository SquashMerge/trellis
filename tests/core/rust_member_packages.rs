//! Rust external packages of Cargo workspace members (#1265): each member's crate roots bind
//! the packages its own captured `Cargo.toml` declares.
#![cfg(feature = "test-support")]
use super::rust_workspace_members::{indexed, read};
use serde_json::Value;
use trellis::{model::IndexPin, store::Store};

const ROOT: &str = r#"[workspace]
members = ["crates/*"]
[workspace.dependencies]
tauri-plugin-shell = "2"
quick = { package = "rquickjs", version = "0.6" }
"#;
const APP: &str = r#"[package]
name = "app"
version = "0.1.0"
edition = "2021"
[dependencies]
axum = "0.7"
js = { package = "rquickjs", version = "0.6" }
tauri-plugin-shell = { workspace = true }
wire = "1"
[dev-dependencies]
insta = "1"
[build-dependencies]
cc = "1"
[target.'cfg(unix)'.dependencies]
wire = { package = "other-wire", version = "1" }
"#;
const APP_LIB: &str = r#"use axum::Router;
use js::Runtime;
use tauri_plugin_shell::ShellExt;
use wire::Thing;
use cc::Build;
pub fn run() {}
#[cfg(test)]
mod tests {
    use insta::assert_snapshot;
}
"#;
const PLUGIN: &str = r#"[package]
name = "plugin"
version = "0.1.0"
edition = "2021"
[dependencies]
quick = { workspace = true, package = "plain" }
"#;
const RULES: &str = r#"version = 1
[external_policy]
deny = [
  { language = "rust", package = "axum", stdlib = false },
  { language = "rust", package = "insta", stdlib = false },
]
"#;

fn fixture() -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
    indexed(
        vec![
            ("Cargo.toml", ROOT),
            ("crates/app/Cargo.toml", APP),
            ("crates/app/src/lib.rs", APP_LIB),
            ("crates/app/build.rs", "use cc::Build;\nfn main() {}\n"),
            ("crates/plugin/Cargo.toml", PLUGIN),
            ("crates/plugin/src/lib.rs", "use quick::Runtime;\n"),
            (".trellis/rules.toml", RULES),
        ],
        &[],
    )
}

/// The package an edge from `source` reaches for the site spelled `spelling`, in `role`.
fn package_of(data: &Value, role: &str, source: &str, spelling: &str) -> Option<String> {
    data[role].as_array().unwrap().iter().find_map(|edge| {
        let found = edge["source"]["path"] == source
            && edge["target"]["kind"] == "externalPackage"
            && edge["sites"]
                .as_array()
                .unwrap()
                .iter()
                .any(|site| site["spelling"] == spelling);
        found.then(|| edge["target"]["package"].as_str().unwrap().to_owned())
    })
}
fn reason<'a>(data: &'a Value, source: &str, spelling: &str) -> Option<&'a str> {
    data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source"]["path"] == source && row["site"]["spelling"] == spelling)
        .map(|row| row["reason"].as_str().unwrap())
}

/// Acceptance 1–5 of #1265 in one virtual workspace.
#[test]
fn member_crates_bind_their_own_cargo_dependencies() {
    let (_state, _root, store, pin) = fixture();
    let data = read(&store, "references", pin);
    let lib = "crates/app/src/lib.rs";
    // 1. A member's own registry dependency resolves.
    assert_eq!(
        package_of(&data, "production", lib, "axum::Router").as_deref(),
        Some("axum"),
        "{data}"
    );
    // 3. A renamed key binds its package; an inherited entry resolves, its `package`
    // included, and a member-side `package` beside `workspace = true` is ignored.
    assert_eq!(
        package_of(&data, "production", lib, "js::Runtime").as_deref(),
        Some("rquickjs")
    );
    assert_eq!(
        package_of(&data, "production", lib, "tauri_plugin_shell::ShellExt").as_deref(),
        Some("tauri-plugin-shell")
    );
    assert_eq!(
        package_of(
            &data,
            "production",
            "crates/plugin/src/lib.rs",
            "quick::Runtime"
        )
        .as_deref(),
        Some("rquickjs")
    );
    // 2. A dev dependency used under `#[cfg(test)]` resolves as a test edge.
    assert_eq!(
        package_of(&data, "tests", lib, "insta::assert_snapshot").as_deref(),
        Some("insta")
    );
    // 4. A build dependency named from `src/` stays unknown, and so does `build.rs`.
    assert_eq!(
        reason(&data, lib, "cc::Build"),
        Some("rust_export_name_set_unknown")
    );
    assert_eq!(
        reason(&data, "crates/app/build.rs", "cc::Build"),
        Some("rust_module_ownership_unproved")
    );
    // 5. A key bound to two identities across the member's tables has its own reason.
    assert_eq!(
        reason(&data, lib, "wire::Thing"),
        Some("rust_dependency_conflict")
    );

    let checked = read(&store, "check", pin);
    let external = |rows: &str, package: &str| {
        checked[rows]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["rule"] == "$external" && row["destination"]["package"] == package)
            .cloned()
    };
    let axum = external("instances", "axum").expect("axum instance");
    assert_eq!(axum["status"], "deviates", "{checked}");
    assert_eq!(axum["target"]["path"], lib);
    let insta = external("testOnly", "insta").expect("insta test-only instance");
    assert_eq!(insta["status"], "deviates");
    assert!(external("instances", "insta").is_none());
}

const SHARED_ROOT: &str = r#"[package]
name = "root"
version = "0.1.0"
edition = "2021"
[dependencies]
axum = "0.7"
[workspace]
members = ["crates/*"]
exclude = ["tools/probe"]
[workspace.dependencies]
wire = { path = "crates/wire", package = "real-wire" }
nested = { workspace = true, path = "crates/wire", package = "real-wire" }
"#;

/// A crate root that another retained package also names binds no package, and an
/// inherited renamed path dependency takes the workspace entry's `package` (#1265 review).
#[test]
fn shared_roots_bind_nothing_and_inherited_path_renames_use_the_workspace_package() {
    let (_state, _root, store, pin) = indexed(
        vec![
            ("Cargo.toml", SHARED_ROOT),
            ("src/lib.rs", "use axum::Router;\n"),
            ("src/main.rs", "use axum::Router;\nfn main() {}\n"),
            // Excluded, so not a member, but it names `src/lib.rs` as its library root too.
            (
                "tools/probe/Cargo.toml",
                "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n[lib]\npath = \"../../src/lib.rs\"\n",
            ),
            // A Rust source below it is what makes the capture retain its manifest.
            ("tools/probe/src/main.rs", "fn main() {}\n"),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nwire = { workspace = true, package = \"ignored\" }\noff = { workspace = false, path = \"../wire\", package = \"real-wire\" }\nnested = { workspace = true }\n",
            ),
            (
                "crates/app/src/lib.rs",
                "use wire::Thing;\npub fn a(_: off::Thing) {}\npub fn b(_: nested::Thing) {}\n",
            ),
            (
                "crates/wire/Cargo.toml",
                "[package]\nname = \"real-wire\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("crates/wire/src/lib.rs", "pub struct Thing;\n"),
        ],
        &[],
    );
    let data = read(&store, "references", pin);
    assert_eq!(
        package_of(&data, "production", "src/main.rs", "axum::Router").as_deref(),
        Some("axum"),
        "{data}"
    );
    assert_eq!(
        package_of(&data, "production", "src/lib.rs", "axum::Router"),
        None
    );
    assert!(
        reason(&data, "src/lib.rs", "axum::Router").is_some(),
        "{data}"
    );
    assert!(
        data["production"].as_array().unwrap().iter().any(|edge| {
            edge["source"]["path"] == "crates/app/src/lib.rs"
                && edge["target"]["path"] == "crates/wire/src/lib.rs"
        }),
        "{data}"
    );
    assert_eq!(reason(&data, "crates/app/src/lib.rs", "wire::Thing"), None);
    // `workspace = false` and an inherited entry that itself says `workspace` prove
    // nothing: no edge, natively or to a package.
    for spelling in ["off::Thing", "nested::Thing"] {
        assert!(
            reason(&data, "crates/app/src/lib.rs", spelling).is_some(),
            "{spelling}: {data}"
        );
        assert!(
            !data["production"].as_array().unwrap().iter().any(|edge| {
                edge["source"]["path"] == "crates/app/src/lib.rs"
                    && edge["sites"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|site| site["spelling"] == spelling)
            }),
            "{spelling}: {data}"
        );
    }
}
