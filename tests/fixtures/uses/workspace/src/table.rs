use crate::rates::{flat, Rates};

pub const TABLE: [fn(u32) -> u32; 2] = [flat, Rates::scaled];

pub fn direct() -> u32 {
    flat(3)
}
pub fn mapped(xs: Vec<u32>) -> Vec<u32> {
    xs.into_iter().map(flat).map(Rates::scaled).collect()
}
pub fn grouped() -> u32 {
    (flat)(4)
}
pub fn cast() -> u32 {
    (flat as fn(u32) -> u32)(5)
}
pub fn listed() -> Vec<fn(u32) -> u32> {
    vec![flat]
}
use crate::rates::flat as plain;
pub fn renamed() -> u32 {
    plain(6)
}
