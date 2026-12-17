//! #1569, slice 4: `trellis rules check` and `trellis rules for` read a nested app's own
//! `.trellis/rules.toml` beside the root file.
use std::{fs, path::Path, process::Command};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn cli(home: &Path, root: &Path, args: &[&str]) -> Command {
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .env(crate::child::DAEMON_STDERR, home.join("daemon.stderr"))
        .args(args)
        .arg("--workspace")
        .arg(root);
    command
}

#[test]
fn rules_check_and_rules_for_read_a_nested_rules_file() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let root = temp.path().join("project");
    let package = |name: &str, tables: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
    };
    write(&root, "Cargo.toml", &package("outer", ""));
    write(&root, "src/main.rs", "fn main() {}\n");
    write(
        &root,
        "inner/Cargo.toml",
        &package("inner", "[workspace]\n"),
    );
    write(
        &root,
        "inner/src/lib.rs",
        "pub mod a;\npub fn run() {\n    a::go();\n}\n",
    );
    write(&root, "inner/src/a.rs", "pub fn go() {}\n");
    write(
        &root,
        ".trellis/rules.toml",
        "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n",
    );
    write(
        &root,
        "inner/.trellis/rules.toml",
        "version = 1\n[layers.api]\norder = 1\npaths = [\"src/lib.rs\"]\n\
         [layers.core]\norder = 2\npaths = [\"src/a.rs\"]\n",
    );
    crate::child::run_cli_json(&mut cli(&home, &root, &["index"]), "index");
    let reply = crate::child::run_cli_json(
        &mut cli(&home, &root, &["rules", "check", "--format", "json"]),
        "rules check",
    );
    let data = &reply["payload"];
    let pair = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target"]["path"] == "inner/src/lib.rs" && row["rule"] == "$layers")
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(
        (
            &pair["sourceLayer"],
            &pair["destinationLayer"],
            &pair["status"]
        ),
        (
            &serde_json::json!("inner:api"),
            &serde_json::json!("inner:core"),
            &serde_json::json!("conforms")
        )
    );
    let reply = crate::child::run_cli_json(
        &mut cli(
            &home,
            &root,
            &[
                "rules",
                "for",
                "--format",
                "json",
                "--path",
                "inner/src/a.rs",
            ],
        ),
        "rules for",
    );
    let path = &reply["payload"]["paths"][0];
    assert_eq!(path["layer"]["name"], "inner:core", "{reply}");
    assert_eq!(path["scope"]["rulesFile"], "inner/.trellis/rules.toml");
}
