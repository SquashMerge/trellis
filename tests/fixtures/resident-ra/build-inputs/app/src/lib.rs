pm::make!();

pub fn total() -> u32 {
    made_one() + gen::generated_one() + gen::plain()
}
