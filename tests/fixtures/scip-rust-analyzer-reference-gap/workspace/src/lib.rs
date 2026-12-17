macro_rules! passthrough { ($e:expr) => { $e }; }
pub fn target() {}
pub fn caller() {
    passthrough!(target());
    target();
}
