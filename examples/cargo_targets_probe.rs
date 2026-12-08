//! #1610 probe: prints the Cargo target Trellis assigns to every Rust document of a checkout.
//! Usage: cargo_targets_probe <checkout>; reads `git ls-files` for `*.rs` and `Cargo.toml`.
use trellis::scip_raw::CargoTargetsBuilder;
fn main() {
    let root = std::path::PathBuf::from(std::env::args().nth(1).expect("checkout"));
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["ls-files"])
        .output()
        .unwrap();
    let files: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let config: Vec<serde_json::Value> = files
        .iter()
        .filter(|f| *f == "Cargo.toml" || f.ends_with("/Cargo.toml"))
        .map(|f| {
            let bytes = std::fs::read(root.join(f)).unwrap();
            serde_json::json!({"path": f, "type": "present", "bytes": hex::encode(bytes)})
        })
        .collect();
    let mut builder = CargoTargetsBuilder::from_native_config(&config);
    let rust: Vec<&String> = files.iter().filter(|f| f.ends_with(".rs")).collect();
    for f in &rust {
        builder.add_document(f, &std::fs::read(root.join(f)).unwrap());
    }
    let targets = builder.finish();
    for f in rust {
        match targets.target_of(f) {
            Some(t) => println!("{f}\t{}\t{}\t{}", t.kind, t.root, t.package),
            None => println!("{f}\t-\t-\t-"),
        }
    }
}
