//! #1788: literal-inert local macros (A), qualified ecosystem macros (B) and the scan fixes
//! (C), at the scanner and identity level. The published-fixture regressions are in
//! `mcp::projection::completeness_tests`.
use super::*;

fn identity(document: &str) -> Identity {
    Identity::of(document.as_bytes())
}

/// Whether the invocation `call`, at its last occurrence in `document`, resolves to a
/// literal-inert local macro.
fn inert(document: &str, call: &str) -> bool {
    identity(document)
        .inert
        .contains(&document.rfind(call).unwrap())
}

/// `document` read with only `gap` (its last occurrence) as an opaque region: where `probe`
/// first matches, relative to the gap.
fn probe(document: &str, gap: &str, probe: Probe<'_>) -> Option<usize> {
    let start = document.rfind(gap).unwrap();
    let regions = DocumentRegions {
        vid: 0,
        unread: false,
        path: "src/lib.rs".into(),
        language: "rust".into(),
        rust_opaque: true,
        regions: rust_regions(
            vec![(start, gap.as_bytes().to_vec())],
            "src/lib.rs",
            &identity(document),
        ),
        any_at: None,
        whole: None,
        searched: true,
        called_at: None,
        module_at: None,
    };
    regions.first(probe).map(|at| at - start)
}

/// Where an unrelated name could be in the invocation `call` of `document`.
fn any_name(document: &str, call: &str) -> Option<usize> {
    probe(document, call, Probe::Name("unrelated"))
}

const ENSURE: &str = "macro_rules! ensure_that { ($c:expr, $($m:tt)+) => { if !$c { return Err(format!($($m)+)); } }; }\n";

/// A: the shapes this repository uses, and the note's positive cases, are literal-inert; their
/// literals are skipped as a list macro's are, but their other tokens still count.
#[test]
fn literal_inert_local_macros_skip_their_literals() {
    for (document, call) in [
        // P1, `selected_ensure!`.
        (
            format!(
                "{ENSURE}pub fn caller(x: bool) -> Result<(), String> {{ ensure_that!(x, \"no {{}} here\", 1); Ok(()) }}\n"
            ),
            "ensure_that!(x, \"no {} here\", 1)",
        ),
        // P2, transitive.
        (
            "macro_rules! inner { ($s:literal) => { let _ = format!($s); }; }\nmacro_rules! outer { ($s:literal) => { inner!($s); }; }\npub fn caller() { outer!(\"piece\"); }\n".to_owned(),
            "outer!(\"piece\")",
        ),
        // P3, self-recursive.
        (
            "macro_rules! each { () => {}; ($s:literal $(, $r:literal)*) => { let _ = $s; each!($($r),*); }; }\npub fn caller() { each!(\"a\", \"b\"); }\n".to_owned(),
            "each!(\"a\", \"b\")",
        ),
        // P4, function-local, with a block.
        (
            "pub fn caller() -> i32 {\n    macro_rules! expired { ($label:literal, $body:block) => { { let _ = $label; $body } }; }\n    expired!(\"piece\", { 1 })\n}\n".to_owned(),
            "expired!(\"piece\", { 1 })",
        ),
        // P5, a generated item with an attribute.
        (
            "macro_rules! per_tool { ($($name:ident => $lit:literal),* $(,)?) => { $( #[test] fn $name() { helper($lit); } )* }; }\npub fn helper(_: &str) {}\nper_tool! { first => \"piece\", second => \"other\" }\n".to_owned(),
            "per_tool! { first => \"piece\", second => \"other\" }",
        ),
        // P6, a re-export does not capture an invocation in textual scope.
        (
            "macro_rules! m { ($s:literal) => { let _ = $s; }; }\npub(crate) use m;\nmod inner { use crate::other::m; pub fn caller() { m!(\"piece\"); } }\n".to_owned(),
            "m!(\"piece\")",
        ),
        // Attributes on the definition from the closed list, after an inner attribute.
        (
            "#![allow(dead_code)]\n/// Docs.\n#[macro_export]\n#[allow(unused)]\n#[rustfmt::skip]\n#[clippy::format_args]\nmacro_rules! m { ($s:literal) => { let _ = $s; }; }\npub fn caller() { m!(\"piece\"); }\n".to_owned(),
            "m!(\"piece\")",
        ),
    ] {
        assert!(inert(&document, call), "{document}");
        assert_eq!(any_name(&document, call), None, "{document}");
        // A literal-inert macro is still a user macro for calls inside a declaration.
        assert_eq!(
            probe(&document, call, Probe::CallWithin(0, usize::MAX)),
            Some(0),
            "{document}"
        );
    }
    // Identifiers in an invocation always count (P1 with the target as an argument).
    let document = format!(
        "{ENSURE}pub fn caller() -> Result<(), String> {{ ensure_that!(target() > 0, \"message\"); Ok(()) }}\n"
    );
    let call = "ensure_that!(target() > 0, \"message\")";
    assert!(inert(&document, call));
    assert_eq!(
        probe(&document, call, Probe::Name("target")),
        call.find("target")
    );
    // The definition's own body is still probed, so a name it spells counts.
    let document = "macro_rules! relay { ($x:literal) => { target() + $x }; }\npub fn caller() -> i32 { relay! { 1 } }\n";
    assert!(inert(document, "relay! { 1 }"));
    let definition = &document[..document.find('\n').unwrap()];
    assert!(probe(document, definition, Probe::Name("target")).is_some());
}

/// P10: an inert macro's literal keeps its placeholders for references.
#[test]
fn an_inert_macros_literal_keeps_its_placeholders() {
    let document = "macro_rules! say { ($s:literal) => { let _ = format!($s); }; }\npub fn caller() { say!(\"{LIMIT}\"); }\n";
    let call = "say!(\"{LIMIT}\")";
    assert!(inert(document, call));
    assert_eq!(
        probe(document, call, Probe::Reference("LIMIT")),
        call.find('{')
    );
    assert_eq!(probe(document, call, Probe::Name("LIMIT")), None);
}

/// A3 and A4: each rule that makes a definition not inert, so its literals stay code. Each
/// invocation is charged at its own first literal.
#[test]
fn definitions_that_could_change_a_literal_are_not_inert() {
    for (definitions, call) in [
        // N1, transitive forwarding into `include!`, two and three deep.
        (
            "macro_rules! inner { ($s:literal) => { include!($s) }; }\nmacro_rules! outer { ($s:literal) => { inner!($s) }; }\n",
            "outer!(\"code parts/piece.inc\")",
        ),
        (
            "macro_rules! a { ($s:literal) => { include!($s) }; }\nmacro_rules! b { ($s:literal) => { a!($s) }; }\nmacro_rules! c { ($s:literal) => { b!($s) }; }\n",
            "c!(\"piece.inc\")",
        ),
        // N2, a `tt` into `include!`.
        (
            "macro_rules! fwd { ($x:tt) => { include!($x) }; }\n",
            "fwd!(\"piece.inc\")",
        ),
        // N3, a wild run into a local forwarder, or into one from elsewhere.
        (
            "macro_rules! relay { ($s:literal) => { include!($s) }; }\nmacro_rules! wrap { ($($t:tt)*) => { relay!($($t)*) }; }\n",
            "wrap!(\"piece.inc\")",
        ),
        (
            "macro_rules! wrap { ($($t:tt)*) => { relay!($($t)*) }; }\n",
            "wrap!(\"piece.inc\")",
        ),
        // N4, assembled invocations.
        (
            "macro_rules! m { ($a:tt, $c:tt) => { $a ! $c }; }\n",
            "m!(include, (\"piece.inc\"))",
        ),
        (
            "macro_rules! m { ($b:tt, $a:ident, $c:tt) => { $a $b $c }; }\n",
            "m!(!, include, (\"piece.inc\"))",
        ),
        (
            "macro_rules! m { ($($t:tt),*) => { $($t)* }; }\n",
            "m!(include, !, (\"piece.inc\"))",
        ),
        // N5, metavariable paths.
        (
            "macro_rules! m { ($m:ident, $s:literal) => { $m!($s) }; }\n",
            "m!(fwd, \"piece.inc\")",
        ),
        (
            "macro_rules! m { ($s:literal) => { $crate::fwd!($s) }; }\n",
            "m!(\"piece.inc\")",
        ),
        (
            "macro_rules! m { ($i:ident, $s:literal) => { $i::json!($s) }; }\n",
            "m!(helper, \"piece.inc\")",
        ),
        // N6, concatenation, built-ins that read text, and a nested definition.
        (
            "macro_rules! m { ($s:literal) => { concat!($s, \"x\") }; }\n",
            "m!(\"piece\")",
        ),
        (
            "macro_rules! m { ($s:literal) => { env!($s) }; }\n",
            "m!(\"piece\")",
        ),
        (
            "macro_rules! m { ($s:literal) => { macro_rules! n { () => { $s } } }; }\n",
            "m!(\"piece\")",
        ),
        // N7, attributes.
        (
            "macro_rules! m { ($s:literal) => { #[path = $s] mod x; }; }\n",
            "m!(\"piece.inc\")",
        ),
        (
            "macro_rules! m { ($s:literal) => { { #[path = \"x.inc\"] const X: &str = $s; X } }; }\n",
            "m!(\"piece\")",
        ),
        (
            "macro_rules! m { ($m:meta, $s:literal) => { { #[$m] const X: &str = $s; X } }; }\n",
            "m!(doc = \"x\", \"piece\")",
        ),
        (
            "macro_rules! m { ($s:literal) => { { #[doc = $s] const X: u8 = 1; X } }; }\n",
            "m!(\"piece\")",
        ),
        // T8, a matcher that strips a qualifier (N15).
        (
            "macro_rules! strip { (tokio :: $($t:tt)*) => { $($t)* }; }\n",
            "strip!(tokio::select!(\"piece.inc\"))",
        ),
        (
            "macro_rules! strip { (tokio :: $e:expr) => { $e }; }\n",
            "strip!(tokio::select!(\"piece.inc\"))",
        ),
        (
            "macro_rules! strip { ($q:ident $c:tt $($t:tt)*) => { $($t)* }; }\n",
            "strip!(tokio :: select!(\"piece.inc\"))",
        ),
        // T1: a repetition before a fixed path could extend it with a qualifier
        // (`run!("piece.inc", fwd)` invokes `fwd::std::stringify!`).
        (
            "macro_rules! run { ($file:literal $(, $q:ident)?) => { $($q ::)? std::stringify!($file) }; }\n",
            "run!(\"piece.inc\", fwd)",
        ),
        (
            "macro_rules! run { ($file:literal $(, $q:ident)?) => { $($q)? ::std::stringify!($file) }; }\n",
            "run!(\"piece.inc\", fwd)",
        ),
        // T3, a run beside other tokens, or substituted twice.
        (
            "macro_rules! m { ($($t:tt)*) => { x $($t)* }; }\n",
            "m!(\"piece\")",
        ),
        (
            "macro_rules! m { ($t:tt) => { [$t, f $t] }; }\n",
            "m!(\"piece\")",
        ),
        // T5 and T7: metavariable expressions, unknown fragments and shapes.
        (
            "macro_rules! m { ($s:literal) => { $$ $s }; }\n",
            "m!(\"piece\")",
        ),
        (
            "macro_rules! m { ($s:literal) => { $undeclared }; }\n",
            "m!(\"piece\")",
        ),
        (
            "macro_rules! m { ($s:unknown) => { $s }; }\n",
            "m!(\"piece\")",
        ),
        ("macro_rules! m { ($s:literal) { $s }; }\n", "m!(\"piece\")"),
        // T9: a binding in the transcriber.
        (
            "macro_rules! m { ($s:literal) => { { use x as y; $s } }; }\n",
            "m!(\"piece\")",
        ),
        // A4: mutual recursion, and a nested macro defined after this one.
        (
            "macro_rules! a { ($s:literal) => { b!($s) }; }\nmacro_rules! b { ($s:literal) => { a!($s) }; }\n",
            "a!(\"piece\")",
        ),
        (
            "macro_rules! a { ($s:literal) => { b!($s) }; }\nmacro_rules! b { ($s:literal) => { $s }; }\n",
            "a!(\"piece\")",
        ),
        // A1: attributes off the closed list.
        (
            "#[cfg(any())]\nmacro_rules! m { ($s:literal) => { $s }; }\n",
            "m!(\"piece\")",
        ),
        (
            "#[cfg_attr(all(), allow(unused))]\nmacro_rules! m { ($s:literal) => { $s }; }\n",
            "m!(\"piece\")",
        ),
        (
            "#[macro_export(local_inner_macros)]\nmacro_rules! m { ($s:literal) => { $s }; }\n",
            "m!(\"piece\")",
        ),
        // N8, a later definition of the same name that forwards.
        (
            "macro_rules! m { ($s:literal) => { $s }; }\nmacro_rules! m { ($s:literal) => { include!($s) }; }\n",
            "m!(\"piece.inc\")",
        ),
        // #2154: the same with the later name in another spelling that Rust reads as equal: `e`
        // and U+0301, and U+212A for `K`.
        (
            "macro_rules! r#\u{e9}cho { ($s:literal) => { $s }; }\nmacro_rules! e\u{301}cho { ($s:literal) => { include!($s) }; }\n",
            "r#\u{e9}cho!(\"piece.inc\")",
        ),
        (
            "macro_rules! KEEP { ($s:literal) => { $s }; }\nmacro_rules! \u{212a}EEP { ($s:literal) => { include!($s) }; }\n",
            "KEEP!(\"piece.inc\")",
        ),
        // #2154: no macro is proved by a name outside ASCII, neither its own nor one it uses.
        (
            "macro_rules! \u{e9}cho { ($s:literal) => { $s }; }\n",
            "\u{e9}cho!(\"piece\")",
        ),
        (
            "macro_rules! \u{212a}EEP { ($s:literal) => { $s }; }\n",
            "KEEP!(\"piece\")",
        ),
        (
            "macro_rules! KEEP { ($s:literal) => { $s }; }\n",
            "\u{212a}EEP!(\"piece\")",
        ),
        // One such definition is enough, before or after an ASCII one.
        (
            "macro_rules! \u{212a}EEP { ($s:literal) => { $s }; }\nmacro_rules! KEEP { ($s:literal) => { $s }; }\n",
            "KEEP!(\"piece\")",
        ),
        (
            "macro_rules! KEEP { ($s:literal) => { $s }; }\nmacro_rules! \u{212a}EEP { ($s:literal) => { $s }; }\n",
            "KEEP!(\"piece\")",
        ),
        (
            "macro_rules! \u{e9}cho { ($s:literal) => { $s }; }\nmacro_rules! m { ($s:literal) => { \u{e9}cho!($s) }; }\n",
            "m!(\"piece\")",
        ),
        // A1.5: a listed name, or a name a `macro` item also defines.
        (
            "macro_rules! vec { ($s:literal) => { $s }; }\n",
            "vec!(\"piece\")",
        ),
    ] {
        let document = format!("{definitions}pub fn caller() {{ let _ = {call}; }}\n");
        assert!(!inert(&document, call), "{document}");
        // At the first literal, or earlier where C4 charges the invocation itself.
        let at = any_name(&document, call);
        assert!(
            at.is_some_and(|at| at <= call.find('"').unwrap()),
            "{document} {at:?}"
        );
    }
}

/// #2154: C4 finds a macro that loads a module under another spelling of its name.
#[test]
fn a_module_macro_is_found_in_every_spelling() {
    for (defined, used) in [
        ("\u{e9}", "e\u{301}"),
        ("e\u{301}", "r#\u{e9}"),
        ("K", "\u{212a}"),
    ] {
        let call = format!("{used}!(hidden)");
        let document =
            format!("macro_rules! {defined} {{ ($m:ident) => {{ mod $m; }}; }}\n{call};\n");
        assert!(
            probe(&document, &call, Probe::Name("target")).is_some(),
            "{document}"
        );
    }
}

/// A2: only an unqualified invocation in a local definition's textual scope resolves to it.
#[test]
fn only_invocations_in_textual_scope_resolve_locally() {
    let definition = "macro_rules! m { ($s:literal) => { $s }; }\n";
    let call = "m!(\"piece.inc\")";
    for document in [
        // Before the definition.
        format!("pub fn caller() {{ let _ = {call}; }}\n{definition}"),
        // In a sibling function.
        format!("pub fn other() {{ {definition} }}\npub fn caller() {{ let _ = {call}; }}\n"),
        // Qualified.
        format!("{definition}pub(crate) use m;\npub fn caller() {{ let _ = crate::{call}; }}\n"),
        format!("{definition}pub fn caller() {{ let _ = ::{call}; }}\n"),
        format!("{definition}pub fn caller() {{ let _ = self::{call}; }}\n"),
        // Defined inside another macro's tokens.
        format!(
            "cfg_if::cfg_if! {{ if #[cfg(all())] {{ {definition} }} }}\npub fn caller() {{ let _ = {call}; }}\n"
        ),
        // Inside another definition's transcriber, where it is a template.
        format!("{definition}macro_rules! outer {{ () => {{ {call} }}; }}\n"),
    ] {
        assert!(!inert(&document, call), "{document}");
    }
    // An invocation that carries a `path` attribute (A3), directly or in `cfg_attr`.
    for item in [
        "#[path = \"code.inc\"] mod hidden;",
        "#[cfg_attr(all(), path = \"code.inc\")] mod hidden;",
        "#[path = \"code.inc\"] const X: u8 = 1;",
    ] {
        let document = format!(
            "macro_rules! items {{ ($($i:item)*) => {{ $($i)* }}; }}\npub fn f() {{ let _ = items! {{ {item} }}; }}\n"
        );
        assert!(!inert(&document, "items!"), "{document}");
    }
}

/// A1.6: any `#[macro_use]` (N14) turns literal-inert local macros off, since another
/// document's definitions could shadow them.
#[test]
fn a_macro_use_turns_local_macros_off() {
    let call = "m!(\"piece.inc\")";
    for document in [
        "macro_rules! m { ($s:literal) => { $s }; }\n#[macro_use]\nmod fwd;\npub fn caller() { let _ = m!(\"piece.inc\"); }\n",
        "macro_rules! m { ($s:literal) => { $s }; }\n#[macro_use]\nmod fwd { macro_rules! m { ($s:literal) => { include!($s) }; } }\npub fn caller() { let _ = m!(\"piece.inc\"); }\n",
        "#[macro_use]\nextern crate log;\nmacro_rules! m { ($s:literal) => { $s }; }\npub fn caller() { let _ = m!(\"piece.inc\"); }\n",
    ] {
        assert!(!inert(document, call), "{document}");
        assert_eq!(any_name(document, call), Some(3), "{document}");
    }
}

/// A5: at most 64 definitions and 64 KiB of definition text are read, and local macros nest
/// at most 8 deep.
#[test]
fn local_macros_are_bounded() {
    let many = |count: usize| {
        let mut document: String = (0..count)
            .map(|n| format!("macro_rules! m{n} {{ ($s:literal) => {{ $s }}; }}\n"))
            .collect();
        document.push_str("pub fn caller() {\n");
        for n in 0..count {
            document.push_str(&format!("    let _ = m{n}!(\"piece\");\n"));
        }
        document.push_str("}\n");
        document
    };
    let document = many(64);
    assert!(inert(&document, "m63!(\"piece\")"));
    let document = many(65);
    assert!(inert(&document, "m63!(\"piece\")"));
    assert!(!inert(&document, "m64!(\"piece\")"));
    // Depth: a chain where each macro invokes the one before.
    let chain = |depth: usize| {
        let mut document = "macro_rules! c0 { ($s:literal) => { $s }; }\n".to_owned();
        for n in 1..=depth {
            document.push_str(&format!(
                "macro_rules! c{n} {{ ($s:literal) => {{ c{}!($s) }}; }}\n",
                n - 1
            ));
        }
        document.push_str(&format!(
            "pub fn caller() {{ let _ = c{depth}!(\"piece\"); }}\n"
        ));
        (document, format!("c{depth}!(\"piece\")"))
    };
    let (document, call) = chain(8);
    assert!(inert(&document, &call));
    let (document, call) = chain(9);
    assert!(!inert(&document, &call));
    // Text: the definition that crosses 64 KiB and every later one are not inert.
    let filler = |n: usize, bytes: usize| {
        format!(
            "macro_rules! big{n} {{ ($s:literal) => {{ ($s, \"{}\") }}; }}\n",
            "x".repeat(bytes)
        )
    };
    let document = format!(
        "{}{}{}pub fn caller() {{ let _ = (big0!(\"piece\"), big1!(\"piece\"), big2!(\"piece\")); }}\n",
        filler(0, 40 << 10),
        filler(1, 30 << 10),
        filler(2, 10),
    );
    assert!(inert(&document, "big0!(\"piece\")"));
    assert!(!inert(&document, "big1!(\"piece\")"));
    assert!(!inert(&document, "big2!(\"piece\")"));
}

/// B: the new ecosystem entries are proved only qualified by exactly their crate; their
/// crates join the known crates, so rebinding one proves nothing.
#[test]
fn ecosystem_macros_are_proved_only_qualified() {
    for call in [
        "tokio::select! { _ = f => { let _ = \"piece\"; } }",
        "::tokio::join!(async { \"piece\" })",
        "futures::select_biased! { _ = f => \"piece\" }",
        "tracing::enabled!(target: \"piece\", Level::INFO)",
        "tracing::info_span!(\"piece\")",
        "log::log_enabled!(target: \"piece\", Level::Info)",
        "anyhow::format_err!(\"piece\")",
        "std::thread_local!(static X: &str = \"piece\")",
        "thread_local! { static X: &str = \"piece\"; }",
    ] {
        let document = format!("pub fn caller() {{ let _ = {call}; }}\n");
        assert_eq!(any_name(&document, call), None, "{call}");
    }
    for (header, call) in [
        ("", "helper::select! { \"piece.inc\" }"),
        ("", "select! { \"piece.inc\" }"),
        ("use tokio::select;\n", "select! { \"piece.inc\" }"),
        (
            "mod tokio { pub use helper::relay as select; }\n",
            "tokio::select! { \"piece.inc\" }",
        ),
        (
            "use {core::mem, helper::tokio};\n",
            "tokio::select! { \"piece.inc\" }",
        ),
        (
            "use helper as futures;\n",
            "futures::join! { \"piece.inc\" }",
        ),
        ("", "tokio::spawn! { \"piece.inc\" }"),
        // `thread_local!` is proved unqualified or as `std::thread_local!` only.
        ("", "core::thread_local!(static X: &str = \"piece.inc\")"),
    ] {
        let document = format!("{header}pub fn caller() {{ let _ = {call}; }}\n");
        assert_eq!(any_name(&document, call), call.find('"'), "{document}");
    }
}

/// C1: a keyword of every edition before `!` is the operator; `async`, `try`, `dyn` and a raw
/// identifier stay macro names.
#[test]
fn a_keyword_before_a_bang_is_the_operator() {
    let call = "json!([if !(x.contains(\"piece\")) { 1 } else { 2 }])";
    let document = format!("pub fn caller(x: &str) {{ let _ = {call}; }}\n");
    assert_eq!(any_name(&document, call), None);
    for call in [
        "json!([r#if!(\"piece.inc\")])",
        "json!([async!(\"piece.inc\")])",
        "json!([try!(\"piece.inc\")])",
        "json!([dyn!(\"piece.inc\")])",
    ] {
        let document = format!("pub fn caller() {{ let _ = {call}; }}\n");
        assert_eq!(any_name(&document, call), call.find('"'), "{call}");
    }
}

/// C2: `macro_use` is the attribute only inside an attribute's brackets or a macro's tokens.
#[test]
fn macro_use_outside_an_attribute_is_an_identifier() {
    for document in [
        "pub fn f(flags: &Flags) -> bool { let macro_use = flags.macro_use; macro_use }\n",
        "pub struct Flags { macro_use: bool }\n",
        "pub fn f(s: &S) { s.shadows.macro_use(); }\n",
    ] {
        assert!(identity(document).clean(), "{document}");
    }
    // A precise-capturing bound is not a `use` item either.
    for document in [
        "pub fn f<'a>(x: &'a u8) -> impl Sized + use<'a> { x }\n",
        "pub fn g() -> impl Fn() + use <> { || () }\n",
    ] {
        assert!(identity(document).clean(), "{document}");
    }
    for document in [
        "#[cfg_attr(all(), macro_use)]\nextern crate helper;\n",
        "#[macro_use]\nfn f() {}\n",
        "pub fn f() { let _ = other! { macro_use }; }\n",
    ] {
        assert!(identity(document).poisoned, "{document}");
    }
}

/// C3: a document where a macro could generate a binding proves nothing.
#[test]
fn a_document_where_a_macro_could_bind_proves_nothing() {
    let json = "serde_json::json!([\"piece.inc\"])";
    for header in [
        // (a) A binding word in a transcriber or a non-list invocation's tokens.
        "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }\nshadow!(tokio);\n",
        "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }\npub fn f() { let _ = shadow!(serde_json); }\n",
        "macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nload!(mod, tokio);\n",
        "macro_rules! load { ($keyword:tt, $name:ident) => { $keyword $name; }; }\nload!(mod, serde_json);\n",
        "macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nmacro_rules! outer { ($k:ident, $n:ident) => { load!($k, $n); }; }\nouter!(mod, tokio);\n",
        "pub fn f() { let _ = other!(use x as y); }\n",
        // (b) An unseen expansion in item or statement position.
        "shadow!(serde_json);\n",
        "pub fn f() { shadow!(serde_json); }\n",
        "#[cfg(all())]\nshadow!(serde_json);\n",
        "include!(\"defs.rs\");\n",
        "pub fn f() { include!(\"defs.rs\"); }\n",
        "cfg_if::cfg_if! { if #[cfg(all())] { pub fn g() {} } }\n",
        "macro_rules! pass { ($($t:tt)*) => { $($t)* }; }\npub fn f() { let _ = pass!(shadow!(serde_json)); }\n",
        "macro_rules! reduced { ($s:literal) => { const X: &str = concat!($s); }; }\nreduced!(\"x\");\n",
        // `${concat}` or `concat_idents!` anywhere.
        "macro_rules! m { ($n:ident) => { ${concat($n, _x)} }; }\n",
        "pub fn f() { let _ = json!(concat_idents!(a, b)); }\n",
    ] {
        let document = format!("{header}pub fn caller() {{ let _ = {json}; }}\n");
        assert!(identity(&document).poisoned, "{document}");
        assert_eq!(any_name(&document, json), json.find('"'), "{document}");
    }
    // Controls: an unseen macro in expression position, an inert macro or `thread_local!` at
    // item level, a qualified ecosystem macro in statement position.
    for header in [
        "pub fn f() { let _ = other!(x); }\n",
        "thread_local! { static X: u8 = 1; }\n",
        "std::thread_local! { static X: u8 = 1; }\n",
        "pub async fn f() { tokio::select! { _ = g() => {} } }\n",
        "macro_rules! pass { ($($t:tt)*) => { $($t)* }; }\npass! { pub fn g() {} }\n",
    ] {
        let document = format!("{header}pub fn caller() {{ let _ = {json}; }}\n");
        assert!(!identity(&document).poisoned, "{document}");
        assert_eq!(any_name(&document, json), None, "{document}");
    }
}

/// C4: a `mod` token in any macro's tokens, or in a transcriber, could load a file; the
/// invocation itself is charged, even with no literal.
#[test]
fn a_module_a_macro_could_load_holds_any_name() {
    for (document, call) in [
        (
            "macro_rules! load { (\"piece\") => { mod hidden; }; }\nload!(\"piece\");\n",
            "load!(\"piece\")",
        ),
        (
            "macro_rules! load { () => { mod hidden; }; }\nload!();\n",
            "load!()",
        ),
        (
            "macro_rules! load { ($n:ident) => { mod $n; }; }\nload!(hidden);\n",
            "load!(hidden)",
        ),
        (
            "macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nload!(mod, hidden);\n",
            "load!(mod, hidden)",
        ),
        (
            "macro_rules! items { ($($i:item)*) => { $($i)* }; }\nitems! { mod hidden; }\n",
            "items! { mod hidden; }",
        ),
        (
            "thread_local! { static X: u8 = { #[path = \"hidden.inc\"] mod hidden; hidden::v() }; }\n",
            "thread_local! { static X: u8 = { #[path = \"hidden.inc\"] mod hidden; hidden::v() }; }",
        ),
        ("pub fn f() { json!({ mod x; }) }\n", "json!({ mod x; })"),
    ] {
        assert!(
            probe(document, call, Probe::Name("target")).is_some(),
            "{document}"
        );
        assert!(
            probe(document, call, Probe::Reference("target")).is_some(),
            "{document}"
        );
    }
    // The invocation of a module-loading macro is charged at its own name, not only at the
    // definition.
    let document = "macro_rules! load { () => { mod hidden; }; }\nload!();\n";
    assert_eq!(probe(document, "load!()", Probe::Name("target")), Some(0));
    // A `mod` outside any macro is #1703's concern; a raw `r#mod` is an identifier.
    for (document, call) in [
        (
            "pub fn f() { json!({ r#mod: 1 }) }\n",
            "json!({ r#mod: 1 })",
        ),
        ("mod hidden;\npub fn f() { json!(1) }\n", "json!(1)"),
    ] {
        assert_eq!(
            probe(document, call, Probe::Name("target")),
            None,
            "{document}"
        );
    }
}

/// A6 and N10: an included file's local macros count only when its includer proves every
/// name, and an includer's definition never proves an invocation in the included text.
#[test]
fn an_included_files_local_macros_follow_its_includer() {
    let included = "macro_rules! m { ($s:literal) => { format!($s) }; }\npub fn f() { let _ = m!(\"piece\"); }\n";
    assert!(inert(included, "m!(\"piece\")"));
    assert!(identity(included).inherited().inert.is_empty());
    // Without a definition of its own, the included text's `m!` is a user macro.
    let included = "pub fn f() { let _ = m!(\"piece\"); }\n";
    assert!(!inert(included, "m!(\"piece\")"));
}

/// N11: in a poisoned document no local macro is inert; nor where the scan is not whole.
#[test]
fn a_poisoned_document_has_no_inert_macro() {
    let call = "m!(\"piece\")";
    for document in [
        "use helper as serde_json;\nmacro_rules! m { ($s:literal) => { format!($s) }; }\npub fn caller() { let _ = m!(\"piece\"); }\n",
        "macro_rules! m { ($s:literal) => { $s }; }\npub fn caller() { let _ = m!(\"piece\"); }\nconst X: &str = x\"y\";\n",
    ] {
        assert!(!inert(document, call), "{document}");
    }
    assert_eq!(
        any_name(
            "use helper as serde_json;\nmacro_rules! m { ($s:literal) => { format!($s) }; }\npub fn caller() { let _ = m!(\"piece\"); }\n",
            call
        ),
        Some(3)
    );
}

/// Rust's whitespace (Pattern_White_Space) separates tokens, so a binding word followed by an
/// invisible separator such as U+200E is still that word, for C3 and for C4 (Prime2 on
/// #1799).
#[test]
fn rust_whitespace_separates_a_binding_word() {
    for space in [
        "\u{200E}", "\u{200F}", "\u{0085}", "\u{2028}", "\u{2029}", "\u{000B}", "\u{000C}",
    ] {
        let text = format!("mod{space}tokio");
        let words: Vec<&str> = Lexer::new(text.as_bytes())
            .map(|(from, to, _)| &text[from..to])
            .collect();
        assert_eq!(words, ["mod", "tokio"], "{space:?}");
        let load = "macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\n";
        // C3: a generated `mod tokio;` could rebind the qualifier.
        let call = "tokio::select!(\"piece.inc\")";
        let document =
            format!("{load}load!(mod{space}, tokio);\npub fn caller() {{ let _ = {call}; }}\n");
        assert!(identity(&document).poisoned, "{space:?}");
        assert_eq!(any_name(&document, call), call.find('"'), "{space:?}");
        // C4: a literal-free invocation that loads a module holds any name.
        let call = format!("load!(mod{space}, hidden)");
        let document = format!("{load}{call};\n");
        assert!(
            probe(&document, &call, Probe::Name("target")).is_some(),
            "{space:?}"
        );
        // The same holds between a word and `!`, and in the identity scan.
        let document = format!("pub fn f() {{ let _ = other!(use{space}x as y); }}\n");
        assert!(identity(&document).poisoned, "{space:?}");
    }
}

/// A5: the analysis of nested repetitions is charged step by step, so its work stays within
/// [`macros::STEPS`] whatever their shape; past the bound, and past the nesting bound, the
/// definition is not inert (Prime2 on #1799).
#[test]
fn nested_repetitions_are_bounded_in_steps() {
    // Nested unseparated repetitions, each with several elements.
    let nested = |levels: usize| {
        let mut matcher = "$a:ident b".to_owned();
        for level in 0..levels {
            matcher = format!("$( c{level} {matcher} d )*");
        }
        format!(
            "macro_rules! deep {{ ({matcher}) => {{ 1 }}; }}\npub fn caller() {{ let _ = deep!(\"piece\"); }}\n"
        )
    };
    let read = |document: &str| {
        let mut read = macros::Document::read(document.as_bytes());
        let inert = !read.inert(&Identity::default()).is_empty();
        (inert, read.steps())
    };
    let (proved, steps) = read(&nested(5));
    assert!(proved);
    assert!(steps < macros::STEPS / 4, "{steps}");
    let document = nested(13);
    assert!(document.len() < 512);
    let (proved, steps) = read(&document);
    assert!(!proved);
    // After the bound each pending call returns at its first step, so the overshoot is at
    // most a few steps per nesting level.
    assert!(steps > macros::STEPS, "{steps}");
    assert!(steps <= macros::STEPS + 64 * macros::NESTING, "{steps}");
    assert!(!inert(&document, "deep!"));
    // Groups nested past the bound.
    let groups = format!(
        "macro_rules! deep {{ ({}$s:literal{}) => {{ $s }}; }}\npub fn caller() {{ let _ = deep!(\"piece\"); }}\n",
        "(".repeat(macros::NESTING + 1),
        ")".repeat(macros::NESTING + 1),
    );
    assert!(!read(&groups).0);
    // Either bound latches: a shallow definition after a deep one is not inert either.
    let shallow = "macro_rules! flat { ($s:literal) => { $s }; }\npub fn later() { let _ = flat!(\"piece\"); }\n";
    assert!(inert(shallow, "flat!(\"piece\")"));
    for deep in [groups.as_str(), document.as_str()] {
        let both = format!("{deep}{shallow}");
        assert!(!inert(&both, "flat!(\"piece\")"), "{both}");
    }
}

/// Rust whitespace is written as ASCII spaces only between tokens: a literal keeps its bytes,
/// so an `include!` path holding U+200E or a vertical tab is looked up exactly as written
/// (Prime2 on #1799).
#[test]
fn a_literal_keeps_its_whitespace_bytes() {
    for name in ["piece\u{200E}.rs", "piece\u{000B}.rs", "piece\u{2028}x.rs"] {
        let gap = format!("include!(\"{name}\")");
        let document = format!("pub fn caller() {{ let _ = {gap}; }}\n");
        let start = document.rfind(&gap).unwrap();
        let regions = rust_regions(
            vec![(start, gap.as_bytes().to_vec())],
            "src/lib.rs",
            &identity(&document),
        );
        let masks = regions[0].masks.as_ref().unwrap();
        let expected = format!("src/{name}");
        assert!(
            matches!(
                masks.includes.as_slice(),
                [(_, Include::Path { path, .. })] if *path == expected
            ),
            "{name:?}"
        );
        // A separator of the same characters still separates tokens.
        let spaced = format!(
            "pub fn caller() {{ let _ = include{}!(\"{name}\"); }}\n",
            '\u{200E}'
        );
        let gap = &spaced[spaced.find("include").unwrap()..spaced.rfind(';').unwrap()];
        let start = spaced.find(gap).unwrap();
        let regions = rust_regions(
            vec![(start, gap.as_bytes().to_vec())],
            "src/lib.rs",
            &identity(&spaced),
        );
        let masks = regions[0].masks.as_ref().unwrap();
        assert!(
            matches!(
                masks.includes.as_slice(),
                [(_, Include::Path { path, .. })] if *path == expected
            ),
            "{name:?} separated"
        );
    }
}

/// #1820: a default-size file (2 MiB) nested at every level is read in one pass: no walk
/// over the open groups at each delimiter, word or invocation.
#[test]
fn deep_nesting_is_read_in_one_pass() {
    for (open, close) in [
        ("(\"p\" ", ")"),
        ("m!(path ", ")"),
        ("#[a(path ", ")]"),
        ("macro_rules! m { (mod ", ")}"),
    ] {
        let levels = 2 * 1024 * 1024 / (open.len() + close.len());
        let read = identity(&format!("{}{}", open.repeat(levels), close.repeat(levels)));
        assert!(read.inert.is_empty(), "{open}");
    }
}
