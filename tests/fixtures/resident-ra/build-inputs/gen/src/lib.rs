include!(concat!(env!("OUT_DIR"), "/generated.rs"));

pub fn plain() -> u32 {
    generated_one() + 1
}
