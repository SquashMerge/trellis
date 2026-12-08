macro_rules! items {
    ($($item:item)*) => { $($item)* };
}

items! {
    mod inner;
}

pub fn run() -> u8 {
    inner::value()
}
