//! Scoped symbol keys and declaration targets.
use super::{
    join_store::{self, GlobalJoinReads, JoinStore},
    measured::ScopedKey,
    staged,
};
use crate::{native_evidence as native, scip_raw::CapturedClaim, semantic_evidence as semantic};
use anyhow::Result;

pub(super) fn scoped_key(
    symbol: &str,
    document: &native::DocumentKey,
) -> (String, Option<native::DocumentKey>) {
    (
        symbol.to_owned(),
        symbol.starts_with("local ").then(|| document.clone()),
    )
}

pub(super) fn symbol_key(symbol: &str, document: &native::DocumentKey) -> semantic::SymbolKey {
    scoped_symbol_key(&scoped_key(symbol, document))
}

/// The contract key of a join identity: document scope for a local symbol, target scope for
/// one scoped to a Cargo target's crate root (owner ruling 2026-10-30, #394), else global.
pub(super) fn scoped_symbol_key(key: &ScopedKey) -> semantic::SymbolKey {
    semantic::SymbolKey {
        scheme: semantic::SymbolScheme::Scip,
        symbol: key.0.clone(),
        scope: match &key.1 {
            None => semantic::SymbolScope::Global,
            Some(_) if key.0.starts_with("local ") => semantic::SymbolScope::Document,
            Some(_) => semantic::SymbolScope::Target,
        },
        document: key.1.clone(),
    }
}

/// The Cargo target of a claim's document, if its target is determined (#394).
pub(super) fn claim_target(
    source_set_id: &str,
    claim: &CapturedClaim,
) -> Option<join_store::ClaimTarget> {
    claim.envelope.cargo_target.as_ref().map(|target| {
        (
            native::DocumentKey {
                source_set_id: source_set_id.to_owned(),
                language: claim.language.clone(),
                path: target.root.clone(),
            },
            target
                .is_lib()
                .then(|| (target.package.clone(), target.version.clone())),
        )
    })
}

/// The identity a definition or symbol information defines: a local symbol in its document,
/// any other in its document's Cargo target, or globally when that target is not determined.
pub(super) fn defining_key(
    symbol: &str,
    document: &native::DocumentKey,
    target: Option<&join_store::ClaimTarget>,
) -> ScopedKey {
    match target {
        Some((root, _)) if !symbol.starts_with("local ") => (symbol.to_owned(), Some(root.clone())),
        _ => scoped_key(symbol, document),
    }
}

/// Whether a SCIP key's package is the Cargo package `name` (and `version`, when the manifest
/// states one). A key that names no package, or a package without a name, passes: it carries
/// nothing to check against.
fn key_names_package(symbol: &str, name: &str, version: Option<&str>) -> bool {
    let Ok(parsed) = scip::symbol::parse_symbol(symbol) else {
        return false;
    };
    match parsed.package.as_ref() {
        Some(package) if !package.name.is_empty() => {
            package.name == name && version.is_none_or(|version| package.version == version)
        }
        _ => true,
    }
}

/// Whether `symbol` is, or is inside, something scip-typescript made up a name for (#1979): a
/// property of an object literal (`Box0:`) or an unnamed type (`typeLiteral2:`), which it writes
/// as SCIP meta descriptors. The one other use it makes of them is the type reference around an
/// unnamed type (`Partial:typeLiteral2:`). The number comes from a counter of the file being
/// emitted, so two projects can number one declaration differently, and two declarations of a
/// file that is reached through several others can get one number.
pub(super) fn made_up_name(symbol: &str) -> bool {
    symbol.starts_with("scip-typescript ")
        && symbol.contains(':')
        && scip::symbol::parse_symbol(symbol).is_ok_and(|symbol| {
            symbol
                .descriptors
                .iter()
                .any(|part| part.suffix.enum_value() == Ok(scip::types::descriptor::Suffix::Meta))
        })
}

/// Whether a made-up name used in `document` doesn't say which code it means, from the documents
/// of its definitions, of which the first two are enough.
pub(super) fn uncertain_definitions<D: PartialEq>(
    definitions: &[D],
    document: &D,
    single_project: bool,
) -> bool {
    match definitions {
        [only] => !single_project && only != document,
        // Also without a definition: the file that has it may not be part of the project, so the
        // name isn't known to be from outside the checkout.
        _ => true,
    }
}

/// The identity a use names (#394). A symbol present in the use's own Cargo target is that
/// target's. Otherwise one present in exactly one library target is that library's: a library
/// is the only kind of target another can depend on, and rust-analyzer's key names its
/// package. A use in a document without a determined target takes a library's key only when
/// that library is the one target defining it, since the document may belong to a target that
/// defines the same key. Every other use names the global key.
pub(super) fn using_key<G: GlobalJoinReads>(
    index: &G,
    symbol: &str,
    document: &native::DocumentKey,
    target: Option<&join_store::ClaimTarget>,
) -> Result<ScopedKey> {
    if symbol.starts_with("local ") {
        return Ok(scoped_key(symbol, document));
    }
    if let Some((root, _)) = target
        && index.presence(symbol, Some(root))? != (false, false)
    {
        return Ok((symbol.to_owned(), Some(root.clone())));
    }
    let defining = index.defining_targets(symbol)?;
    // The library must also be the package rust-analyzer's key names: its manifest name, and
    // its version when the manifest states one (supervisor ruling on #394 ruling 2).
    let named = |package: &Option<join_store::LibraryPackage>| {
        package
            .as_ref()
            .is_some_and(|(name, version)| key_names_package(symbol, name, version.as_deref()))
    };
    let library = match (target, &defining[..]) {
        (None, [(root, package)]) if named(package) => Some(root),
        (None, _) => None,
        (Some(_), _) => match &defining
            .iter()
            .filter(|(_, package)| named(package))
            .collect::<Vec<_>>()[..]
        {
            [(root, _)] => Some(root),
            _ => None,
        },
    };
    Ok((symbol.to_owned(), library.cloned()))
}

/// The symbol of the crate root module of a global rust-analyzer `symbol`'s package, and, for
/// an item of a trait `impl`, the symbol of the `impl`'s self type if the module that holds the
/// `impl` declares it: `a/T#` for `a/impl#[T][Trait]f().`. `None` for any other producer's
/// symbol.
pub(super) fn rust_crate_and_impl_type(symbol: &str) -> Option<(String, Option<String>)> {
    let mut fields = symbol.splitn(5, ' ');
    let (scheme, manager) = (fields.next()?, fields.next()?);
    let (_name, _version, descriptors) = (fields.next()?, fields.next()?, fields.next()?);
    if (scheme, manager) != ("rust-analyzer", "cargo") {
        return None;
    }
    let header = symbol.len() - descriptors.len();
    let root = format!("{}crate/", &symbol[..header]);
    // Past the leading module names: an item at the crate root has none.
    let mut at = header;
    while let Some(end) = name_end(symbol, at) {
        if symbol.as_bytes().get(end) != Some(&b'/') {
            break;
        }
        at = end + 1;
    }
    let self_type = symbol[at..].strip_prefix("impl#[").and_then(|_| {
        let start = at + "impl#[".len();
        let end = name_end(symbol, start)?;
        if !symbol[end..].starts_with("][") {
            return None;
        }
        // A generic type is written with its arguments, in backticks: `S<T>`.
        let name = symbol[start..end].trim_matches('`');
        let name = name.split('<').next().unwrap_or(name);
        Some(format!("{}{name}#", &symbol[..at]))
    });
    Some((root, self_type))
}

/// The end of the descriptor name at `at`: plain, or in backticks, where a doubled backtick is
/// one of its characters. `None` when there is none, or its backtick is never closed.
fn name_end(symbol: &str, mut at: usize) -> Option<usize> {
    let bytes = symbol.as_bytes();
    if bytes.get(at) == Some(&b'`') {
        at += 1;
        loop {
            at += symbol[at..].find('`')? + 1;
            if bytes.get(at) != Some(&b'`') {
                return Some(at);
            }
            at += 1;
        }
    }
    let length = symbol[at..]
        .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '+' | '-' | '$'))
        .unwrap_or(symbol.len() - at);
    (length > 0).then_some(at + length)
}

/// Whether a symbol no claim declares may still name a declaration of this artifact (#1817).
/// rust-analyzer gives a file that several modules load one module path, so a use through
/// another path names a symbol nothing defines, perhaps in a module that another file declares.
/// Only an item of a trait `impl` for a type its module declares is taken for one a derive
/// wrote. The key's package and version must be a crate's of this artifact: any other crate has
/// no source here.
pub(super) fn may_be_declared<S: JoinStore, G: GlobalJoinReads>(
    store: &S,
    index: &G,
    symbol: &str,
    document: &native::DocumentKey,
    target: Option<&join_store::ClaimTarget>,
    operation: &mut S::Operation,
) -> Result<bool> {
    store.reserve_operation(operation, || Ok(2 * (symbol.len() + "crate/".len()) as u64))?;
    let Some((root, self_type)) = rust_crate_and_impl_type(symbol) else {
        return Ok(false);
    };
    if !index.presence(&root, None)?.0 {
        return Ok(false);
    }
    let Some(self_type) = self_type else {
        return Ok(true);
    };
    let key = using_key(index, &self_type, document, target)?;
    let declared = index.declarations(&key, &mut |bytes| {
        store.reserve_operation(operation, || Ok(bytes))
    })?;
    Ok(declared.is_empty())
}

pub(super) fn declaration_targets<S: JoinStore, G: GlobalJoinReads>(
    store: &S,
    index: &G,
    document: &native::DocumentKey,
    symbol: &str,
    operation: &mut S::Operation,
) -> Result<Vec<semantic::Target>> {
    scoped_declaration_targets(store, index, &scoped_key(symbol, document), operation)
}

pub(super) fn scoped_declaration_targets<S: JoinStore, G: GlobalJoinReads>(
    store: &S,
    index: &G,
    key: &ScopedKey,
    operation: &mut S::Operation,
) -> Result<Vec<semantic::Target>> {
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            std::mem::size_of::<ScopedKey>() as u64,
            key.0.len() as u64,
            key.1.as_ref().map_or(Ok(0), staged::sizes::document)?,
        ])
    })?;
    let rows = index.declarations(key, &mut |bytes| {
        store.reserve_operation(operation, || Ok(bytes))
    })?;
    store.reserve_operation(operation, || {
        let revisions = (rows.len() as u64)
            .checked_mul(store.revision_id().len() as u64)
            .ok_or_else(|| {
                crate::scip_raw::ScipCaptureError::LimitExceeded("unit expansion".into())
            })?;
        staged::sizes::sum(&[
            std::mem::size_of::<Vec<semantic::Target>>() as u64,
            staged::target_size::target_slots(rows.len())?,
            revisions,
        ])
    })?;
    let mut targets = Vec::with_capacity(rows.len());
    targets.extend(
        rows.into_iter()
            .map(|(document, syntax_id)| semantic::Target::Internal {
                syntax_id,
                document,
                revision_id: store.revision_id().to_owned(),
            }),
    );
    Ok(targets)
}
pub(super) fn declaration_target<S: JoinStore, G: GlobalJoinReads>(
    store: &S,
    index: &G,
    document: &native::DocumentKey,
    symbol: &str,
    operation: &mut S::Operation,
) -> Result<Option<semantic::Target>> {
    let items = declaration_targets(store, index, document, symbol, operation)?;
    Ok((items.len() == 1)
        .then(|| items.into_iter().next())
        .flatten())
}

#[cfg(test)]
mod tests {
    use super::rust_crate_and_impl_type;

    #[test]
    fn a_rust_symbol_names_its_crate_and_the_type_a_trait_impl_is_for() {
        for (symbol, parsed) in [
            ("a/impl#[T][Clone]clone().", Some(Some("a/T#"))),
            ("impl#[T][Clone]clone().", Some(Some("T#"))),
            (
                "a/b/impl#[`T<'a, U>`][`From<X>`]from().",
                Some(Some("a/b/T#")),
            ),
            (
                "a/`r#type`/impl#[T][Clone]clone().",
                Some(Some("a/`r#type`/T#")),
            ),
            (
                "a/`x``/ y`/impl#[T][Clone]clone().",
                Some(Some("a/`x``/ y`/T#")),
            ),
            ("a/impl#[T]new().", Some(None)),
            ("a/T#field.", Some(None)),
            ("a/b/f().", Some(None)),
            ("f().", Some(None)),
            ("a/", Some(None)),
            ("crate/", Some(None)),
            ("a/impl#[`open][Clone]clone().", Some(None)),
        ] {
            let package = "rust-analyzer cargo p 0.1.0";
            assert_eq!(
                rust_crate_and_impl_type(&format!("{package} {symbol}")),
                parsed.map(|of: Option<&str>| (
                    format!("{package} crate/"),
                    of.map(|of| format!("{package} {of}"))
                )),
                "{symbol}"
            );
        }
        for symbol in ["scip-typescript npm p 0.1.0 a/`b.ts`/f().", "local 3"] {
            assert_eq!(rust_crate_and_impl_type(symbol), None, "{symbol}");
        }
    }
}

#[cfg(test)]
mod made_up_name_tests {
    use super::made_up_name;

    /// #1979: the names scip-typescript 0.4.0 makes up, and what lies inside them, but no other
    /// name of its, whatever kind of declaration it is for and whatever characters it has.
    #[test]
    fn only_names_with_a_meta_descriptor_are_made_up() {
        for (made_up, names) in [
            (
                true,
                &[
                    "Box0:",
                    "Box0:Box#open().",
                    "typeLiteral2:x.",
                    "A#Wrapped:typeLiteral0:x.",
                ][..],
            ),
            (
                false,
                &[
                    "Plain#",
                    "Plain#word.",
                    "Box0#open().",
                    "typeLiteral2.",
                    "C#`<get>g`().",
                    "C#[T]",
                    "f().(a)",
                    "N/inner.",
                    "C#`a:b`().",
                ],
            ),
        ] {
            for name in names {
                let symbol = format!("scip-typescript npm p 1.0.0 src/`a.ts`/{name}");
                assert_eq!(made_up_name(&symbol), made_up, "{symbol}");
            }
        }
        for symbol in ["local 3", "scip-java maven a b 1 p/Box0:open()."] {
            assert!(!made_up_name(symbol), "{symbol}");
        }
    }
}
