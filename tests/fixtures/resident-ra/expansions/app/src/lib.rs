//! The expansion sidecar fixture (#1690): one example of each trigger kind, origin, call shape
//! and generated member.

mod bounded;
mod defs;
pub mod errors;

macro_rules! call_it {
    ($f:ident) => {
        $f()
    };
}

macro_rules! value_of {
    ($f:ident) => {
        $f
    };
}

macro_rules! twice {
    ($f:ident) => {{
        let first = $f;
        first() + $f()
    }};
}

macro_rules! nested {
    ($f:ident) => {
        call_it!($f)
    };
}

macro_rules! construct {
    ($t:ident, $v:expr) => {
        $t($v)
    };
}

macro_rules! call_method {
    ($e:expr, $m:ident) => {
        $e.$m()
    };
}

macro_rules! from_body {
    () => {
        helper()
    };
}

macro_rules! make_debug_value {
    () => {
        #[derive(Debug)]
        pub struct Made;
    };
}

macro_rules! make_conditional {
    () => {
        #[cfg_attr(all(), derive(macros::Describe))]
        pub struct MadeConditional;
    };
}

macro_rules! make_impl {
    ($t:ident) => {
        impl $t {
            pub fn made() -> u32 {
                helper()
            }
        }
    };
}

pub fn helper() -> u32 {
    1
}

pub struct Point {
    pub x: u32,
}

impl Point {
    pub fn get(&self) -> u32 {
        self.x
    }
}

pub struct Pair(pub u32);

make_impl!(Point);

#[derive(Debug, Clone, macros::Describe)]
pub struct Shape;

#[macros::traced]
pub fn traced() -> u32 {
    call_it!(helper)
}

#[macros::identity]
#[macros::traced_alt]
pub fn stacked() -> u32 {
    helper()
}

#[cfg_attr(all(), derive(macros::Describe))]
pub struct Conditional;

#[cfg_attr(any(), derive(Debug))]
pub struct Inactive;

make_debug_value!();

make_conditional!();

macros::make_answer!();

pub fn uses() -> u32 {
    let p = Point { x: 2 };
    let a = call_it!(helper);
    let f = value_of!(helper);
    let b = twice!(helper);
    let c = nested!(helper);
    let d = construct!(Pair, 3).0;
    let e = call_method!(p, get);
    let g = from_body!();
    let h = defs::invoke!(helper);
    a + f() + b + c + d + e + g + h + Point::made() + Shape.describe() + answer() + traced_marker() + stacked_marker()
        + Conditional.describe()
        + MadeConditional.describe()
}
