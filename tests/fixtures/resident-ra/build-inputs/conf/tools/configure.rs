fn main() {
    println!("cargo:rerun-if-changed=names.txt");
    println!("cargo:rustc-cfg=configured");
}
