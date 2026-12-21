//! Proc macros for the expansion sidecar fixture (#1690): each emits tokens with call-site
//! spans, which have no source projection (origin `generated`).
use proc_macro::TokenStream;

/// The item, its tokens and spans kept, then a generated function that calls `crate::helper`.
#[proc_macro_attribute]
pub fn traced(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut out = item;
    out.extend(
        "pub fn traced_marker() -> u32 { crate::helper() }"
            .parse::<TokenStream>()
            .unwrap(),
    );
    out
}

/// `impl <Name> { pub fn describe(&self) -> u32 { crate::helper() } }` for the annotated struct.
#[proc_macro_derive(Describe)]
pub fn describe(input: TokenStream) -> TokenStream {
    let text = input.to_string();
    let name = text
        .split_whitespace()
        .skip_while(|word| *word != "struct")
        .nth(1)
        .unwrap_or("Unknown")
        .trim_end_matches(';')
        .to_owned();
    format!("impl {name} {{ pub fn describe(&self) -> u32 {{ crate::helper() }} }}")
        .parse()
        .unwrap()
}

/// `pub fn answer() -> u32 { crate::helper() }`.
#[proc_macro]
pub fn make_answer(_input: TokenStream) -> TokenStream {
    "pub fn answer() -> u32 { crate::helper() }".parse().unwrap()
}

/// The item unchanged, spans kept.
#[proc_macro_attribute]
pub fn identity(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// As `traced`, with its own marker: stacked under `identity`, it runs inside `identity`'s
/// expansion.
#[proc_macro_attribute]
pub fn traced_alt(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut out = item;
    out.extend(
        "pub fn stacked_marker() -> u32 { crate::helper() }"
            .parse::<TokenStream>()
            .unwrap(),
    );
    out
}

/// The item twice, spans kept: once as it is, once inside `const _: () = { ... };`.
#[proc_macro_attribute]
pub fn duplicated(_attr: TokenStream, item: TokenStream) -> TokenStream {
    use proc_macro::{Delimiter, Group, TokenTree};
    let mut out = item.clone();
    out.extend("const _: () =".parse::<TokenStream>().unwrap());
    out.extend([TokenTree::Group(Group::new(Delimiter::Brace, item))]);
    out.extend(";".parse::<TokenStream>().unwrap());
    out
}
