pm::make!();

pub fn total() -> u32 {
    made_one() + gen::generated_one() + gen::plain()
}

/// Present only when a build script sets the `extra` cfg.
#[cfg(extra)]
pub fn extra_total() -> u32 {
    total() + 1
}
