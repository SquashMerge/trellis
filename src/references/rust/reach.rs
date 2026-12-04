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

/// The item each run of sibling outer attributes applies to: the next sibling past the run's
/// attributes and comments. The run is walked once, from the first of its attributes asked
/// about, so N adjacent attributes cost N sibling visits, each charged as work.
#[derive(Default)]
pub(super) struct Attributed<'t> {
    /// The bytes from the last walked run's first attribute to its item (or to the end of its
    /// last sibling), and that item.
    run: Option<(std::ops::Range<usize>, Option<Node<'t>>)>,
}

impl<'t> Attributed<'t> {
    /// The item `attribute` applies to.
    fn item(
        &mut self,
        attribute: Node<'t>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<Node<'t>>> {
        // An attribute item holds no attribute item, so one that starts inside the run's
        // bytes is one of its siblings.
        if let Some((bytes, item)) = &self.run
            && bytes.contains(&attribute.start_byte())
        {
            return Ok(*item);
        }
        let mut end = attribute.end_byte();
        let mut next = attribute.next_sibling();
        let item = loop {
            let Some(node) = next else { break None };
            super::super::owner_step(work, check)?;
            match node.kind() {
                "attribute_item" | "line_comment" | "block_comment" => {
                    end = node.end_byte();
                    next = node.next_sibling();
                }
                _ => break Some(node),
            }
        };
        let end = item.map_or(end, |item| item.start_byte());
        self.run = Some((attribute.start_byte()..end, item));
        Ok(item)
    }
}

/// The site of a `#[path = "..."]` attribute on a `mod` item, read relative to the directory
/// of the file that holds it. Any other attribute, or a `path` attribute on another item, is
/// no site. The site carries the `mod` item's range: it takes that item's role.
pub(super) fn path_attribute<'t>(
    doc: &DocumentInput,
    node: Node<'t>,
    attributed: &mut Attributed<'t>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<RawSite>> {
    let mut cursor = node.walk();
    let Some(attribute) = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "attribute")
    else {
        return Ok(None);
    };
    let mut cursor = attribute.walk();
    let Some(name) = attribute.named_children(&mut cursor).next() else {
        return Ok(None);
    };
    if name.kind() != "identifier" || text(doc, name) != "path" {
        return Ok(None);
    }
    let Some(item) = attributed
        .item(node, work, check)?
        .filter(|item| item.kind() == "mod_item")
    else {
        return Ok(None);
    };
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
    let mut site = super::super::raw(doc, node, PATH_ATTRIBUTE, destination);
    site.attributed = Some((item.start_byte(), item.end_byte()));
    Ok(Some(site))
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

/// Whether `node` is a comment that is no token. A doc comment is one: it is a `#[doc]`
/// attribute to the macro, so rustc rejects it in an `include!`'s arguments.
fn plain_comment(node: Node<'_>) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment")
        && node.child_by_field_name("outer").is_none()
        && node.child_by_field_name("inner").is_none()
}

/// The site of an `include!("...")` call, read relative to the directory of the file that
/// holds it; a comment among its arguments is no argument. Whether the call reaches the
/// standard library's macro is proved when it is resolved. A call of any other macro is no
/// site.
pub(super) fn include(doc: &DocumentInput, node: Node<'_>) -> Option<RawSite> {
    include_path(text(doc, node.child_by_field_name("macro")?))?;
    let mut cursor = node.walk();
    let arguments = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "token_tree");
    let destination = arguments
        .and_then(|arguments| {
            let mut cursor = arguments.walk();
            let mut values = arguments
                .named_children(&mut cursor)
                .filter(|child| !plain_comment(*child));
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

    /// The raw sites of a Rust library root of `text`, and the work extracting them used
    /// under the normal reference limit.
    fn extracted(text: &str) -> (Vec<RawSite>, usize) {
        let snapshot = crate::references::parallel_tests::snapshot_of(&[("src/lib.rs", text)]);
        let doc = snapshot
            .documents
            .iter()
            .find(|doc| doc.key.path == "src/lib.rs")
            .unwrap();
        let mut parser = crate::measured_parse::parser();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(&doc.file.text, None).unwrap();
        let mut work = Work::new(crate::references::work::reference_limit(1, text.len()));
        let sites = super::super::extract(doc, &tree, &mut work, &mut || Ok(())).unwrap();
        (sites, work.used)
    }

    /// A `#[path]` site's spelling, destination and the range of the item it applies to.
    type PathSite = (
        String,
        std::result::Result<Vec<String>, &'static str>,
        Option<(usize, usize)>,
    );

    fn path_sites(sites: &[RawSite]) -> Vec<PathSite> {
        sites
            .iter()
            .filter(|site| site.kind == PATH_ATTRIBUTE)
            .map(|site| {
                (
                    site.spelling.clone(),
                    site.destination.clone(),
                    site.attributed,
                )
            })
            .collect()
    }

    #[test]
    fn a_path_attribute_applies_to_the_mod_item_past_its_attributes_and_comments() {
        let text = concat!(
            "#[path = \"a.rs\"]\n// c\n#[cfg(test)]\n/* d */\n#[path = \"b.rs\"]\nmod m;\n",
            "#[path = \"c.rs\"]\nfn f() {}\n",
            "#[path = \"d.rs\"] mod n;\n",
            "#[path = \"e.rs\"]\n",
        );
        let m = text.find("mod m;").unwrap();
        let n = text.find("mod n;").unwrap();
        let ok = |path: &str| Ok(vec![path.to_owned()]);
        assert_eq!(
            path_sites(&extracted(text).0),
            [
                (
                    "#[path = \"a.rs\"]".into(),
                    ok("src/a.rs"),
                    Some((m, m + 6))
                ),
                (
                    "#[path = \"b.rs\"]".into(),
                    ok("src/b.rs"),
                    Some((m, m + 6))
                ),
                (
                    "#[path = \"d.rs\"]".into(),
                    ok("src/d.rs"),
                    Some((n, n + 6))
                ),
            ]
        );
    }

    #[test]
    fn a_run_of_path_attributes_is_walked_once() {
        const N: usize = 2_000;
        let mut text: String = (0..N).map(|i| format!("#[path = \"m{i}.rs\"]\n")).collect();
        let item = text.len();
        text.push_str("mod m;\n");
        let (sites, used) = extracted(&text);
        let sites = path_sites(&sites);
        assert_eq!(sites.len(), N);
        assert!(
            sites
                .iter()
                .all(|(_, _, attributed)| *attributed == Some((item, item + 6)))
        );
        // One charged visit per sibling of the run, not one per attribute and sibling after it.
        assert!(used <= 2 * N, "{used} work for {N} attributes");
    }
}
