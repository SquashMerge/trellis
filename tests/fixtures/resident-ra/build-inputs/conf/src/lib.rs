/// Present when the build script ran.
#[cfg(configured)]
pub fn only_when_configured() -> u32 {
    1
}

/// Present when it did not.
#[cfg(not(configured))]
pub fn only_without_configuration() -> u32 {
    2
}
