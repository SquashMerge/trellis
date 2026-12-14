//! Module and item paths inside an external Rust package (#1270): what a reference site names
//! below its package's root, and whether that lies under a path an access rule selects. This
//! is name-path evidence, not an API inventory: nothing here claims the item exists.
use super::KindCounts;
use super::declaration_owners::OwnerCounts;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

/// The segments a site names below its package's root, each a plain identifier (`r#fs` is
/// `fs`), and whether the site is a glob import of that path (`use std::io::*;`). The package
/// root itself is no segments.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ItemPath {
    pub(crate) segments: Vec<String>,
    pub(crate) star: bool,
}

/// The reasons a site stays unknown for a path it may name (#1270). A glob import of a parent
/// of the path, and a name a glob may bring in: [`THROUGH_GLOB`].
pub(crate) const THROUGH_GLOB: &str = "rust_path_through_glob";
/// A path that reaches its package only through another module's import: a re-export, or a
/// `crate::`, `self::` or `super::` path to an import.
pub(crate) const THROUGH_REEXPORT: &str = "rust_path_through_reexport";
/// A path whose first segment a macro's expansion (a macro call or an attribute the catalog
/// does not read) could bind in a scope of its lookup.
pub(crate) const THROUGH_MACRO: &str = "rust_path_through_macro";

/// How a site's path relates to a selected path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathMatch {
    /// The site's path starts with the selected path, segment by segment.
    Match,
    /// The site is a glob import of a proper parent of the selected path: the glob brings the
    /// selected path in with everything else, so it neither matches nor fails to.
    Unknown,
    /// The site names something else.
    None,
}

/// A selected path's segment, or a site's: a Rust identifier, a raw one without its `r#`.
/// `None` for anything else, including `_` alone and the path keywords `crate`, `self`,
/// `super` and `Self`, which name no item of a package.
pub(crate) fn segment(text: &str) -> Option<String> {
    let name = text.strip_prefix("r#").unwrap_or(text);
    (identifier(name) && !matches!(name, "_" | "crate" | "self" | "super" | "Self"))
        .then(|| name.to_owned())
}

/// Whether `name` has the shape of a Rust identifier, as rustc reads one: an `XID_Start`
/// character or `_`, then `XID_Continue` characters. `_` alone has the shape.
pub(crate) fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || unicode_ident::is_xid_start(first))
        && chars.all(unicode_ident::is_xid_continue)
}

/// Whether `site` lies under `selected`. Both are already normalized, so the comparison is
/// segment by segment.
pub(crate) fn path_match(selected: &[String], site: &ItemPath) -> PathMatch {
    if site.segments.starts_with(selected) {
        PathMatch::Match
    } else if site.star && selected.starts_with(&site.segments) {
        PathMatch::Unknown
    } else {
        PathMatch::None
    }
}

/// The paths one access rule selects in one Rust package (#1270), sorted, with every path
/// that another selected path is a prefix of dropped: a site then matches at most one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PathSelection {
    pub(crate) language: String,
    pub(crate) package: String,
    pub(crate) standard_library: bool,
    pub(crate) paths: Vec<Vec<String>>,
}

impl PathSelection {
    pub(crate) fn new(
        language: String,
        package: String,
        standard_library: bool,
        paths: BTreeSet<Vec<String>>,
    ) -> Self {
        // Sorted, a prefix comes right before the paths it covers.
        let mut kept: Vec<Vec<String>> = Vec::new();
        for path in paths {
            if !kept.last().is_some_and(|last| path.starts_with(last)) {
                kept.push(path);
            }
        }
        Self {
            language,
            package,
            standard_library,
            paths: kept,
        }
    }

    /// How a site's path relates to the selection: a match of any selected path wins, then a
    /// glob of a parent of any.
    pub(crate) fn classify(&self, site: &ItemPath) -> PathMatch {
        let mut found = PathMatch::None;
        for path in &self.paths {
            match path_match(path, site) {
                PathMatch::Match => return PathMatch::Match,
                PathMatch::Unknown => found = PathMatch::Unknown,
                PathMatch::None => {}
            }
        }
        found
    }

    /// Whether this selection is of the package `identity` names.
    pub(crate) fn selects(&self, identity: &super::external::ExternalIdentity) -> bool {
        identity.language == self.language
            && identity.package == self.package
            && identity.standard_library == self.standard_library
    }
}

/// How many sites of one edge have one path, by relation kind (#1270).
#[derive(Clone, Default)]
pub(crate) struct PathTally {
    pub(crate) count: usize,
    pub(crate) kinds: KindCounts,
    pub(crate) owners: OwnerCounts,
}

/// The sites of one edge to a Rust package under one [`PathSelection`] (#1270): exact counts,
/// and samples in the edge's own order (calls first, then the rest, each in site order).
#[derive(Debug, Default)]
pub(crate) struct EdgePaths {
    /// Sites whose path lies under a selected path.
    pub(crate) matched: usize,
    pub(crate) matched_kinds: Value,
    pub(crate) matched_sites: Vec<Value>,
    /// Sites that may or may not name a selected path, and why.
    pub(crate) unknown: usize,
    pub(crate) unknown_kinds: Value,
    pub(crate) unknown_sites: Vec<Value>,
    pub(crate) reasons: BTreeSet<&'static str>,
    /// Counts for the row's winning class: matched when any match, otherwise unknown.
    pub(crate) owners: OwnerCounts,
}

/// One edge's path tallies keyed by a shared path, as the edge keeps them.
pub(crate) type PathTallies = std::collections::BTreeMap<Arc<ItemPath>, PathTally>;

#[cfg(test)]
mod tests {
    use super::*;

    fn site(segments: &[&str], star: bool) -> ItemPath {
        ItemPath {
            segments: segments.iter().map(|s| (*s).to_owned()).collect(),
            star,
        }
    }
    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_site_matches_a_selected_path_segment_by_segment() {
        let net = path(&["net"]);
        assert_eq!(
            path_match(&net, &site(&["net", "TcpListener", "bind"], false)),
            PathMatch::Match
        );
        assert_eq!(path_match(&net, &site(&["net"], false)), PathMatch::Match);
        // A shared spelling prefix is not a shared segment.
        assert_eq!(
            path_match(&net, &site(&["network"], false)),
            PathMatch::None
        );
        assert_eq!(
            path_match(&net, &site(&["sync", "Mutex"], false)),
            PathMatch::None
        );
        let listener = path(&["net", "TcpListener"]);
        assert_eq!(
            path_match(&listener, &site(&["net", "UnixListener"], false)),
            PathMatch::None
        );
        // A parent import is not a use of the item; a glob of the parent may be.
        assert_eq!(
            path_match(&listener, &site(&["net"], false)),
            PathMatch::None
        );
        assert_eq!(
            path_match(&listener, &site(&["net"], true)),
            PathMatch::Unknown
        );
        assert_eq!(path_match(&listener, &site(&[], true)), PathMatch::Unknown);
        assert_eq!(
            path_match(&listener, &site(&["net", "TcpListener"], true)),
            PathMatch::Match
        );
        assert_eq!(path_match(&listener, &site(&["fs"], true)), PathMatch::None);
    }

    #[test]
    fn segments_are_identifiers_with_raw_ones_normalized() {
        assert_eq!(segment("fs").as_deref(), Some("fs"));
        assert_eq!(segment("r#fs").as_deref(), Some("fs"));
        assert_eq!(segment("r#type").as_deref(), Some("type"));
        assert_eq!(segment("_private").as_deref(), Some("_private"));
        assert_eq!(segment("TcpListener").as_deref(), Some("TcpListener"));
        // Unicode identifiers are XID ones, combining marks included.
        assert_eq!(segment("x\u{301}").as_deref(), Some("x\u{301}"));
        assert_eq!(segment("r#\u{e9}t\u{e9}").as_deref(), Some("\u{e9}t\u{e9}"));
        for bad in [
            "", "_", "r#", "1fs", "fs::read", "f s", "self", "crate", "super", "Self", "*",
            "\u{301}x", "x-y",
        ] {
            assert_eq!(segment(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_selection_drops_paths_another_covers() {
        let selection = PathSelection::new(
            "rust".into(),
            "std".into(),
            true,
            BTreeSet::from([path(&["net", "TcpListener"]), path(&["net"]), path(&["fs"])]),
        );
        assert_eq!(selection.paths, vec![path(&["fs"]), path(&["net"])]);
        assert_eq!(
            selection.classify(&site(&["net", "TcpListener"], false)),
            PathMatch::Match
        );
        assert_eq!(selection.classify(&site(&[], true)), PathMatch::Unknown);
        assert_eq!(selection.classify(&site(&["io"], false)), PathMatch::None);
    }
}
