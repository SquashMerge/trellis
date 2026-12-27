pub mod rates;
pub mod table;
pub use rates::flat as shared;

#[cfg(test)]
mod tests {
    pub const HELD: fn(u32) -> u32 = crate::rates::flat;
}
