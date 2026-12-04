use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=names.txt");
    println!("cargo:rerun-if-changed=build.rs");
    let names = fs::read_to_string("names.txt").unwrap();
    let mut code = String::new();
    for name in names.lines().filter(|line| !line.is_empty()) {
        code.push_str(&format!("pub fn {name}() -> u32 {{ 1 }}\n"));
    }
    let out = env::var("OUT_DIR").unwrap();
    fs::write(Path::new(&out).join("generated.rs"), code).unwrap();
}
