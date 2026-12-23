pub mod left;
pub mod right;
pub mod util;
#[path = "alt.rs"]
pub mod alt;
pub mod pulled {
    include!("pulled.rs");
}
pub mod kept {
    #[derive(Clone)]
    pub struct Item;
}
macro_rules! modules {
    () => {
        pub mod made {
            pub fn built() {}
        }
    };
}
modules!();
pub fn first() {
    left::shared::same();
    left::nest::leaf::tip();
    left::nest::below::root();
}
pub fn second() {
    right::shared::same();
    right::nest::leaf::tip();
    right::nest::below::root();
}
pub fn written(item: &kept::Item) {
    let _ = item.clone();
    made::built();
}
pub fn third() {
    alt::renamed();
    pulled::piece();
    #[path = "alt.rs"]
    mod kept;
    kept::renamed();
}
