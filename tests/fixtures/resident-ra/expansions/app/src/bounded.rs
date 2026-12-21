//! Wide and deep nested expansions, for the bounds on nested work: `wide!()` holds six nested
//! calls, and `deeper!()` recurses without end. Also a call-free expansion against one that
//! calls a closure literal.

macro_rules! leaf {
    () => {
        1
    };
}

macro_rules! wide {
    () => {
        leaf!() + leaf!() + leaf!() + leaf!() + leaf!() + leaf!()
    };
}

macro_rules! deeper {
    () => {
        deeper!()
    };
}

pub fn wide_one() -> u32 {
    wide!()
}

pub fn deep_one() {
    deeper!();
}

macro_rules! call_free {
    () => {
        1 + 2
    };
}

macro_rules! call_closure {
    () => {
        (|| 3)()
    };
}

/// A call-free expansion, and one whose only invocation has no callee name.
pub fn accounted() -> u32 {
    call_free!() + call_closure!()
}

/// An attribute that re-emits its item twice: the `leaf!()` inside is a source trigger with two
/// exact copies to expand.
#[macros::duplicated]
pub fn duplicated_one() -> u32 {
    leaf!()
}
