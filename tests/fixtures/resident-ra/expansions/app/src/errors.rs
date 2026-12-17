//! Triggers whose expansion does not finish: an unresolved macro and a recursion past the depth
//! bound.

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
