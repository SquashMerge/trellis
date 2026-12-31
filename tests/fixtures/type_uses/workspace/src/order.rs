use crate::stock::{Item, LIMIT, Priced, Size, Stock};

impl Priced for Item {
    fn price(&self) -> u32 {
        self.count * LIMIT
    }
}
pub fn sized(size: Size) -> Stock {
    match size {
        Size::Small => vec![],
        Size::Large => Vec::with_capacity(LIMIT as usize),
    }
}
pub fn one() -> Item {
    Item { count: 1 }
}
pub fn deep() -> u32 {
    crate::stock::shelf::DEPTH
}
