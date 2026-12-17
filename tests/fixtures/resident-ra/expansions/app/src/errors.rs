//! Triggers whose expansion does not finish: an unresolved macro, a recursion past the depth
//! bound, and an attribute macro whose item re-emits an unresolved macro.

macro_rules! forever {
    () => {
        forever!()
    };
}

pub fn unresolved() {
    missing_macro!();
}

pub fn recursing() {
    forever!();
}

#[macros::identity]
pub fn wraps_unresolved() {
    missing_again!();
}
