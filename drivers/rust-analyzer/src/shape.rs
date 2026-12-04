//! The dependents rule's syntactic half (#1419 design §4, amendment A3): a document's shape is
//! its token stream without trivia, with every eligible function body replaced by a
//! placeholder. An edit that keeps the shape changes only eligible bodies, and only those can be
//! re-emitted alone. Whether a changed body's macro calls expand to an item is the semantic
//! half, in `main.rs`.

use syntax::{
    AstNode, AstToken, Edition, NodeOrToken, SourceFile, SyntaxKind, SyntaxNode, TextRange,
    WalkEvent,
    ast::{self, HasAttrs},
};

/// Attributes that cannot rewrite or observe a body. Any other attribute on a function or an
/// enclosing item, or inside a body, makes the body ineligible: an attribute macro sees it.
pub const INERT_ATTRIBUTES: [&str; 12] = [
    "allow",
    "warn",
    "deny",
    "expect",
    "inline",
    "cold",
    "must_use",
    "track_caller",
    "deprecated",
    "doc",
    "test",
    "cfg",
];

/// A document's shape, and its eligible bodies in order.
#[derive(Debug, Eq, PartialEq)]
pub struct Shape {
    tokens: Vec<(SyntaxKind, String)>,
    pub bodies: Vec<Body>,
}

impl Shape {
    /// Whether two shapes are the same token stream, bodies aside.
    pub fn same(&self, other: &Shape) -> bool {
        self.tokens == other.tokens
    }
}

/// One eligible body.
#[derive(Debug, Eq, PartialEq)]
pub struct Body {
    pub range: TextRange,
    pub text: String,
}

/// The shape of `text`, parsed in `edition`. A document that does not parse cleanly has none.
pub fn shape(text: &str, edition: Edition) -> Result<Shape, &'static str> {
    let parse = SourceFile::parse(text, edition);
    if !parse.errors().is_empty() {
        return Err("syntax error");
    }
    let file = parse.tree();
    let bodies: std::collections::HashSet<TextRange> = file
        .syntax()
        .descendants()
        .filter_map(ast::Fn::cast)
        .filter(eligible)
        .filter_map(|function| function.body().map(|body| body.syntax().text_range()))
        .collect();
    let mut tokens = Vec::new();
    let mut out = Vec::new();
    let mut walk = file.syntax().preorder_with_tokens();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(element) = event else {
            continue;
        };
        match element {
            NodeOrToken::Node(node) => {
                if node.kind() == SyntaxKind::BLOCK_EXPR && bodies.contains(&node.text_range()) {
                    tokens.push((SyntaxKind::BLOCK_EXPR, "{…}".to_owned()));
                    out.push(Body {
                        range: node.text_range(),
                        text: node.text().to_string(),
                    });
                    walk.skip_subtree();
                }
            }
            NodeOrToken::Token(token) => {
                let trivia = match token.kind() {
                    SyntaxKind::WHITESPACE => true,
                    SyntaxKind::COMMENT => {
                        !ast::Comment::cast(token.clone()).is_some_and(|c| c.is_doc())
                    }
                    _ => false,
                };
                if !trivia {
                    tokens.push((token.kind(), token.text().to_owned()));
                }
            }
        }
    }
    Ok(Shape {
        tokens,
        bodies: out,
    })
}

/// An item kind other than a macro call (a macro call's expansion is checked semantically).
pub fn is_item(node: &SyntaxNode) -> bool {
    ast::Item::cast(node.clone()).is_some_and(|item| !matches!(item, ast::Item::MacroCall(_)))
}

fn inert(attr: &ast::Attr) -> bool {
    let Some(meta) = attr.syntax().children().next() else {
        return false;
    };
    match meta.kind() {
        SyntaxKind::CFG_META => true,
        SyntaxKind::PATH_META | SyntaxKind::KEY_VALUE_META | SyntaxKind::TOKEN_TREE_META => meta
            .children()
            .find_map(ast::Path::cast)
            .and_then(|path| path.as_single_name_ref())
            .is_some_and(|name| INERT_ATTRIBUTES.contains(&name.text())),
        // `cfg_attr`, `unsafe(...)` and anything else may expand to another attribute.
        _ => false,
    }
}

/// Whether `function`'s body is eligible (design §4).
fn eligible(function: &ast::Fn) -> bool {
    let Some(body) = function.body() else {
        return false;
    };
    // A const fn's value and an `impl Trait` return's auto traits leak out of the body.
    if function.const_token().is_some() || function.async_token().is_some() {
        return false;
    }
    if function.ret_type().is_some_and(|ret| {
        ret.syntax()
            .descendants()
            .any(|node| node.kind() == SyntaxKind::IMPL_TRAIT_TYPE)
    }) {
        return false;
    }
    // Inside another body, or inside a macro's token tree.
    if function.syntax().ancestors().skip(1).any(|node| {
        matches!(
            node.kind(),
            SyntaxKind::BLOCK_EXPR
                | SyntaxKind::STMT_LIST
                | SyntaxKind::TOKEN_TREE
                | SyntaxKind::MACRO_CALL
                | SyntaxKind::MACRO_RULES
                | SyntaxKind::MACRO_DEF
        )
    }) {
        return false;
    }
    // The function's attributes and every enclosing item's, the file's inner attributes
    // included.
    for node in function.syntax().ancestors() {
        if let Some(owner) = ast::AnyHasAttrs::cast(node)
            && owner.attrs().any(|attr| !inert(&attr))
        {
            return false;
        }
    }
    // A block-local item, a `impl` above all, is visible far outside the body.
    let inner = body.syntax().descendants().skip(1);
    for node in inner {
        if is_item(&node) {
            return false;
        }
        if let Some(attr) = ast::Attr::cast(node)
            && !inert(&attr)
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bodies(text: &str) -> usize {
        shape(text, Edition::Edition2024).unwrap().bodies.len()
    }

    fn same(a: &str, b: &str) -> bool {
        let a = shape(a, Edition::Edition2024).unwrap();
        let b = shape(b, Edition::Edition2024).unwrap();
        a.same(&b)
    }

    #[test]
    fn a_body_edit_keeps_the_shape() {
        assert!(same(
            "fn f() -> u32 { g(1) }\nfn g(x: u32) -> u32 { x }\n",
            "fn f() -> u32 {\n    // note\n    let y = 2;\n    g(y)\n}\nfn g(x: u32) -> u32 { x }\n",
        ));
        assert!(same(
            "impl S { #[inline] pub fn m(&self) { self.a(); } }",
            "impl S { #[inline] pub fn m(&self) { self.b(); format!(\"{}\", 1); } }",
        ));
    }

    #[test]
    fn a_signature_or_item_edit_changes_it() {
        assert!(!same("fn f() {}", "fn f(x: u8) {}"));
        assert!(!same("fn f() {}", "fn f() {}\nfn g() {}"));
        assert!(!same("struct S;", "struct S(u8);"));
        assert!(!same("use a::b;", "use a::c;"));
        // A doc comment is documentation, not trivia.
        assert!(!same("/// a\nfn f() {}", "/// b\nfn f() {}"));
        assert!(same("// a\nfn f() {}", "// b\nfn f() {}"));
    }

    #[test]
    fn ineligible_bodies_stay_in_the_shape() {
        assert_eq!(bodies("const fn f() -> u8 { 1 }"), 0);
        assert_eq!(bodies("async fn f() { g().await }"), 0);
        assert_eq!(
            bodies("fn f() -> impl Iterator<Item = u8> { std::iter::empty() }"),
            0
        );
        assert_eq!(
            bodies("fn f() -> Box<dyn Fn() -> impl Sized> { todo!() }"),
            0
        );
        assert_eq!(bodies("#[tokio::main] fn f() { }"), 0);
        assert_eq!(bodies("#[async_trait] impl T for S { fn f(&self) { } }"), 0);
        assert_eq!(bodies("#![feature(x)]\nfn f() { }"), 0);
        assert_eq!(bodies("fn f() { impl S { fn g() {} } }"), 0);
        assert_eq!(bodies("fn f() { struct L; }"), 0);
        assert_eq!(bodies("fn f() { use std::fmt; }"), 0);
        assert_eq!(bodies("fn f() { #[derive(Debug)] struct L; }"), 0);
        assert_eq!(bodies("fn f() { #[my_attr] let x = 1; }"), 0);
        assert_eq!(bodies("#[cfg_attr(test, tokio::test)] fn f() { }"), 0);
        assert_eq!(bodies("#[rustfmt::skip] fn f() { }"), 0);
        assert_eq!(bodies("macro_rules! m { () => { fn g() { } } }"), 0);
        assert_eq!(bodies("m! { fn g() { } }"), 0);
        // Eligible ones.
        assert_eq!(bodies("#[test] fn f() { assert!(true); }"), 1);
        assert_eq!(
            bodies("#[cfg(test)] mod t { #[allow(dead_code)] fn f() { } }"),
            1
        );
        assert_eq!(
            bodies("fn f() -> Result<(), E> { let c = |x| x + 1; Ok(()) }"),
            1
        );
        assert_eq!(bodies("trait T { fn d(&self) { self.x() } }"), 1);
        assert_eq!(bodies("unsafe fn f() { }"), 1);
        assert_eq!(
            bodies("#[doc = \"x\"] #[cfg(unix)] #[must_use] fn f() -> u8 { 1 }"),
            1
        );
    }

    #[test]
    fn a_change_from_ineligible_to_eligible_changes_the_shape() {
        // The body is replaced only where it is eligible, so the token streams differ.
        assert!(!same("fn f() { struct L; }", "fn f() { }"));
        assert!(!same("fn f() { }", "fn f() { impl S {} }"));
    }

    #[test]
    fn a_document_that_does_not_parse_has_no_shape() {
        assert_eq!(shape("fn f( {", Edition::Edition2024), Err("syntax error"));
    }
}
