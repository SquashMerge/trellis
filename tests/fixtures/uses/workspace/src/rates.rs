/// See [`flat`].
pub fn flat(amount: u32) -> u32 {
    amount / 10
}
pub struct Rates;
impl Rates {
    pub fn scaled(amount: u32) -> u32 {
        amount * 2
    }
}
