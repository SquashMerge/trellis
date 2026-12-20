macro_rules! keep { ($e:expr) => { $e }; }
pub mod provider {
    pub const Present: i32 = 0;
}
pub fn unresolved() -> i32 {
    keep!(Present)
}
pub fn captured() {
    use crate::provider::Present;
    let _ = format_args!("{Present}");
}
pub fn qualified() -> i32 {
    keep!(crate::provider::Present)
}
