#[path = "shared.rs"]
mod mine;
#[path = "alt.rs"]
mod util;
fn main() {
    mine::same();
    fixture::left::nest::leaf::tip();
    old::right::shared::same();
    std::process::id();
    util::renamed();
    let _ = fixture::util::Part.clone();
}
