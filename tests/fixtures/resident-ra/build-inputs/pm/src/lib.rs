use proc_macro::TokenStream;

#[proc_macro]
pub fn make(_input: TokenStream) -> TokenStream {
    "pub fn made_one() -> u32 { 2 }".parse().unwrap()
}
