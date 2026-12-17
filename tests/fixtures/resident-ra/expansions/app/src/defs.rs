//! A macro defined in one document and used in another: editing its body changes the user's
//! sidecar entry while the user's SCIP stays the same.

macro_rules! invoke {
    ($f:ident) => {
        $f()
    };
}

pub(crate) use invoke;
