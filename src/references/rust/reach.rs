//! Native path reach sites (#1271, owner ruling 2026-11-20, item 5): a `#[path = "..."]`
//! module, an `include!("...")` of the standard library and a Cargo `path` dependency reach a
//! Rust module by a file path, not by a name. Each is an `import` site whose destination is
//! the captured Rust module at that path, or `unknown` with a named reason. These sites never
//! feed crate ownership, module scopes or the edition proof (#1165): a `#[path]` module stays
//! a custom root, and an `include!` keeps its scope opaque.
use super::*;

/// A `#[path = "..."]` attribute on a `mod` item: the site is the attribute.
pub(in crate::references) const PATH_ATTRIBUTE: &str = "path_attribute";
/// An `include!("...")` call: the site is the macro call.
pub(in crate::references) const INCLUDE: &str = "include";
/// A Cargo `path` dependency entry: a structural site at the declaring member's crate root,
/// with range `{0,0}` and the entry's key as its spelling.
pub(in crate::references) const CARGO_PATH: &str = "cargo_path";

/// The path normalizes inside the checkout, but no captured Rust document is there.
pub(in crate::references) const UNCAPTURED: &str = "rust_path_uncaptured";
/// The path is absolute, or its `..` segments leave the checkout.
pub(in crate::references) const OUTSIDE_CHECKOUT: &str = "rust_path_outside_checkout";
/// The path is no plain literal, or does not normalize: a non-literal argument, an escape, a
/// backslash, a NUL or an empty path.
pub(in crate::references) const UNNORMALIZED: &str = "rust_path_unnormalized";
/// The directory a `#[path]` is read from is not proved: the `mod` item is inline, or is
/// inside an inline module or a block.
pub(in crate::references) const BASE_UNPROVED: &str = "rust_path_base_unproved";

/// Whether a raw site's kind is a path reach.
pub(in crate::references) fn is_reach(kind: &str) -> bool {
    matches!(kind, PATH_ATTRIBUTE | INCLUDE | CARGO_PATH)
}

/// `path` read from the directory `dir` (`""` is the checkout's) and normalized, or why it
/// cannot be.
pub(in crate::references) fn normalize(
    dir: &str,
    path: &str,
) -> std::result::Result<String, &'static str> {
    if path.is_empty() || path.contains(['\\', '\0']) {
        return Err(UNNORMALIZED);
    }
    if path.starts_with('/') {
        return Err(OUTSIDE_CHECKOUT);
    }
    crate::references::cargo_workspace::join(dir, path).ok_or(OUTSIDE_CHECKOUT)
}

/// The directory of the file at `path`.
fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The value of a plain or raw string literal with no escape, or `None`.
fn literal(doc: &DocumentInput, node: Node<'_>) -> Option<String> {
    let spelled = text(doc, node);
    match node.kind() {
        "string_literal" => {
            let value = spelled.strip_prefix('"')?.strip_suffix('"')?;
            (!value.contains('\\')).then(|| value.to_owned())
        }
        "raw_string_literal" => {
            let rest = spelled.strip_prefix('r')?;
            let hashes = rest.len() - rest.trim_start_matches('#').len();
            let fence = "#".repeat(hashes);
            let value = rest
                .strip_prefix(fence.as_str())?
                .strip_prefix('"')?
                .strip_suffix(fence.as_str())?
                .strip_suffix('"')?;
            Some(value.to_owned())
        }
        _ => None,
    }
}

/// The `mod` item an outer attribute applies to: the next sibling past other attributes and
/// comments.
fn attributed<'t>(attribute: Node<'t>) -> Option<Node<'t>> {
    let mut next = attribute.next_sibling();
    while let Some(node) = next {
        match node.kind() {
            "attribute_item" | "line_comment" | "block_comment" => next = node.next_sibling(),
            _ => return Some(node),
        }
    }
    None
}

/// The range of the `mod` item that the `#[path]` attribute at `start..end` applies to: the
/// item whose role the site takes.
pub(in crate::references) fn attributed_item(
    tree: &Tree,
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    let attribute = tree.root_node().descendant_for_byte_range(start, end)?;
    let attribute = if attribute.kind() == "attribute_item" {
        attribute
    } else {
        let mut node = attribute;
        while node.kind() != "attribute_item" {
            node = node.parent()?;
        }
        node
    };
    let item = attributed(attribute).filter(|item| item.kind() == "mod_item")?;
    Some((item.start_byte(), item.end_byte()))
}

/// The site of a `#[path = "..."]` attribute on a `mod` item, read relative to the directory
/// of the file that holds it. Any other attribute, or a `path` attribute on another item, is
/// no site.
pub(super) fn path_attribute(doc: &DocumentInput, node: Node<'_>) -> Option<RawSite> {
    let mut cursor = node.walk();
    let attribute = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "attribute")?;
    let mut cursor = attribute.walk();
    let name = attribute.named_children(&mut cursor).next()?;
    if name.kind() != "identifier" || text(doc, name) != "path" {
        return None;
    }
    let item = attributed(node).filter(|item| item.kind() == "mod_item")?;
    let destination = if item.child_by_field_name("body").is_some()
        || item
            .parent()
            .is_none_or(|parent| parent.kind() != "source_file")
    {
        Err(BASE_UNPROVED)
    } else {
        match attribute
            .child_by_field_name("value")
            .and_then(|value| literal(doc, value))
        {
            Some(path) => normalize(directory(&doc.key.path), &path).map(|path| vec![path]),
            None => Err(UNNORMALIZED),
        }
    };
    Some(super::super::raw(doc, node, PATH_ATTRIBUTE, destination))
}

/// The path an `include!` call names its macro by, whitespace removed, when it is one of the
/// standard library's spellings: `include`, or `include` under `std` or `core`, with or
/// without a leading `::`, and whether it has that `::`.
fn include_path(spelled: &str) -> Option<(Vec<String>, bool)> {
    let spelled: String = spelled.chars().filter(|c| !c.is_whitespace()).collect();
    let global = spelled.starts_with("::");
    let path = parts(spelled.strip_prefix("::").unwrap_or(&spelled))?;
    let accepted = match path.as_slice() {
        [name] => name == "include" && !global,
        [first, name] => name == "include" && matches!(first.as_str(), "std" | "core"),
        _ => false,
    };
    accepted.then_some((path, global))
}

/// The site of an `include!("...")` call, read relative to the directory of the file that
/// holds it. Whether the call reaches the standard library's macro is proved when it is
/// resolved. A call of any other macro is no site.
pub(super) fn include(doc: &DocumentInput, node: Node<'_>) -> Option<RawSite> {
    include_path(text(doc, node.child_by_field_name("macro")?))?;
    let mut cursor = node.walk();
    let arguments = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "token_tree");
    let destination = arguments
        .and_then(|arguments| {
            let mut cursor = arguments.walk();
            let mut values = arguments.named_children(&mut cursor);
            let value = values.next()?;
            values.next().is_none().then_some(value)
        })
        .and_then(|value| literal(doc, value))
        .map_or(Err(UNNORMALIZED), |path| {
            normalize(directory(&doc.key.path), &path).map(|path| vec![path])
        });
    Some(super::super::raw(doc, node, INCLUDE, destination))
}

impl RustResolver<'_> {
    /// A path reach site (#1271): its destination is the captured Rust module at its
    /// normalized path, in its own source set. An `include!` must first be proved to reach
    /// the standard library's macro, as a statement macro is (#1210).
    pub(in crate::references) fn resolve_reach(
        &mut self,
        document: usize,
        site: &RawSite,
        docs: &[&DocumentInput],
        document_map: &BTreeMap<DocumentKey, usize>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<SiteResolution> {
        self.execution.glob = None;
        self.step(check)?;
        if site.kind == INCLUDE {
            let Some(scope) = self.scope_at(document, site.start, site.end, check)? else {
                return Ok(SiteResolution::unknown("rust_scope_unproved"));
            };
            // A path spelling (`std::include!`) would be proved from the call's own scope,
            // which the call makes opaque, as it makes any `include!`'s: it stays unproved.
            let spelled = site.spelling.split('!').next().unwrap_or_default();
            let proved = match include_path(spelled) {
                Some((path, _)) if path.len() == 1 => {
                    self.proves_bare_statement_macro(scope, "include", check)?
                }
                _ => false,
            };
            if !proved {
                return Ok(SiteResolution::unknown("rust_name_unproved"));
            }
        }
        let path = match &site.destination {
            Ok(path) => match path.as_slice() {
                [path] => path,
                _ => return Ok(SiteResolution::unknown(UNNORMALIZED)),
            },
            Err(reason) => return Ok(SiteResolution::unknown(reason)),
        };
        let key = DocumentKey {
            source_set_id: docs[document].key.source_set_id.clone(),
            language: "rust".into(),
            path: path.clone(),
        };
        Ok(match document_map.get(&key) {
            Some(&target) => SiteResolution {
                targets: BTreeSet::from([Target::Native(target)]),
                ..SiteResolution::default()
            },
            None => SiteResolution::unknown(UNCAPTURED),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_normalize_inside_the_checkout_or_name_why_not() {
        assert_eq!(
            normalize("crates/a/src", "x.rs"),
            Ok("crates/a/src/x.rs".into())
        );
        assert_eq!(
            normalize("crates/a/src", "./y/../x.rs"),
            Ok("crates/a/src/x.rs".into())
        );
        assert_eq!(
            normalize("crates/a/src", "../../../spike/x.rs"),
            Ok("spike/x.rs".into())
        );
        assert_eq!(normalize("", "x.rs"), Ok("x.rs".into()));
        assert_eq!(normalize("src", "../../x.rs"), Err(OUTSIDE_CHECKOUT));
        assert_eq!(normalize("src", "/etc/x.rs"), Err(OUTSIDE_CHECKOUT));
        assert_eq!(normalize("src", ""), Err(UNNORMALIZED));
        assert_eq!(normalize("src", "a\\x.rs"), Err(UNNORMALIZED));
        assert_eq!(normalize("src", "a\0x.rs"), Err(UNNORMALIZED));
    }

    #[test]
    fn only_the_standard_library_spellings_of_include_are_sites() {
        assert_eq!(
            include_path("include"),
            Some((vec!["include".into()], false))
        );
        assert_eq!(
            include_path(":: std :: include"),
            Some((vec!["std".into(), "include".into()], true))
        );
        assert!(include_path("core::include").is_some());
        assert!(include_path("::include").is_none());
        assert!(include_path("alloc::include").is_none());
        assert!(include_path("include_str").is_none());
        assert!(include_path("my::include").is_none());
    }
}
