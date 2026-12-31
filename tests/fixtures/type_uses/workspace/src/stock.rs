pub struct Item {
    pub count: u32,
}
pub enum Size {
    Small,
    Large,
}
pub trait Priced {
    fn price(&self) -> u32;
}
pub type Stock = Vec<Item>;
pub const LIMIT: u32 = 3;
pub mod shelf {
    pub const DEPTH: u32 = 2;
}
