# Amendment (#1270): module and item paths in access rules

- **Issue:** [#1270](https://github.com/SquashMerge/trellis/issues/1270)
- **Owner ruling:** an optional `path` on Rust package selectors in `[[access_rules]]` only, matched per site in the reference projection before sampling, by segment prefix with raw identifiers normalized; the resolver follows leading `::` paths, uses through imported paths (`use … as` included) and explicit aliases of a crate root, up to the existing four alias edges; glob imports of a parent, re-exports and macro expansion stay `unknown` with a named reason; evidence shows the site's own spelling (owner ruling 2026-11-20 on the Combine rules-language request; recorded in [#1270](https://github.com/SquashMerge/trellis/issues/1270))
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-20 ruling (item 4 of the Combine rules-language request, recorded in #1270), with the documented `use ::path` (#1513) and NFC limits, as confirmed in review.
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [External package policy](../../rules.md#external-package-policy), [Access rules](1266-access-rules.md#amendment-1266-access-rules)

An external identity is a whole package, so "core does no filesystem, process or network
I/O" could not be written: banning `std` bans everything, and `tokio::fs` was
indistinguishable from `tokio::sync`. A Rust package selector of an access rule may now name
a module or item inside the package.

```toml
[[access_rules]]
id = "core-does-no-io"
select = [
  { language = "rust", package = "std",   stdlib = true,  path = ["fs"] },
  { language = "rust", package = "std",   stdlib = true,  path = ["process"] },
  { language = "rust", package = "std",   stdlib = true,  path = ["net"] },
  { language = "rust", package = "tokio", stdlib = false, path = ["net"] },
]
forbid_from = ["core", "ports", "model"]
```

**The key.** `path` is optional on a `{language,package,stdlib}` selector of
`[[access_rules]]` `select`, and only there. Each of these is a located `invalid_rules`
error:

| Condition | `kind` | Location |
| --- | --- | --- |
| `path = []` | `selector` | the list |
| A segment that is not a Rust identifier (an `XID_Start` character or `_`, then `XID_Continue` characters, as rustc reads one): a raw one (`r#fs`) is read as the plain one; `_` alone, `crate`, `self`, `super` and `Self` name no item of a package | `selector` | the segment |
| `path` with a `language` other than `rust`, or on an `npm_scope`, `layer` or endpoint (#1273) selector | `selector` | the list |
| `path` in a rule with `declare_only_in` | `selector` | the list |
| `path` in `[external_policy] deny` or a layer's `external` | `schema` | the key (an unknown field) |
| `path` that is not a list of strings | `schema` | the value |

`trellis_rules_for` lists such a selector with its `path`
([MCP amendment](../mcp-readonly-pilot-contract/1270-rules-for-path-selectors.md)).

Identifiers are not NFC-normalized, unlike rustc's: a composed and a decomposed spelling of
one name (`é` as U+00E9, and `e` followed by U+0301) are different segments, in a selected
path and in a site's path alike.

A rule that selects a package both whole and by path selects it whole. Its paths in one
package are read together: a path another of them starts with adds nothing.

**Matching.** A site of an edge into the package matches when the path it names below the
package root starts with a selected path, segment by segment: `std::net::TcpListener::bind`
lies under `["net"]` and `["net", "TcpListener"]`, `std::net::UdpSocket` does not lie under
`["net", "TcpListener"]`, and `std::network` does not lie under `["net"]`. Matching happens
for every site where the reference projection projects it, before sampling, so an instance's
`referenceCount` and `kindCounts` count exactly its matched sites, and its evidence is the
first matched sites in the edge's own order (calls first, then the rest, each in site
order). Past an edge's sample, a revision's core keeps the first calls and the first other
sites of each path it sees, up to the largest sample limit, so this evidence is always there.
Evidence shows the site's own spelling, which may be a use-list leaf (`fs` in
`use std::{io, fs};`) or an alias (`Cmd::new`), not the matched path.

This is name-path evidence, not an API inventory: a match says the site spells a path under
the selected one. It does not claim the item exists in a given toolchain or version, and a
package's own re-exports (`tokio::fs` built on `std::fs`) are not followed.

**Instances.** An edge into a package a rule selects by path is an instance of the rule only
through its sites under the paths, which supersedes "each observed reference edge whose
destination a rule selects … is one instance" of [#1266](1266-access-rules.md) for such a
package. With a matched site it `deviates` or `conforms` by the rule's mode, as before. A site
whose path may or may not lie under a selected path (a glob import of a parent, below) is
never assumed to match or not: a proved match wins over it, and it stays in the instance's
`unresolved` reasons; an edge with only such sites is an `unknown` instance, counting them as
its references and showing them as its evidence. An edge with neither emits nothing, as
`$external` emits nothing for a package it does not deny. The `rules:v2` shape is unchanged.

**Resolution.** These Rust sites now resolve to their package, with the path they name:

- an absolute path with a leading `::` (`::std::fs::read_to_string(..)`): its first segment is
  read in the extern prelude alone. A crate not proved to be of edition 2018 or later reads
  such a path from its crate root, so its root must bind the name by nothing but an `extern
  crate` of that name, and be read whole;
- a use through an imported path (`use std::fs; fs::read(..)`), a renamed import
  (`use std::process::Command as Cmd; Cmd::new(..)`) and an explicit alias of a crate root
  (`use std as s; s::net::TcpListener::bind(..)`, and `use s::net;` after it): the first
  segment is bound by the one named import that binds it in the nearest scope, from the site's
  up to its module, that binds it by an item or a named import, and that import's path is read
  the same way. At most four imports are followed, as for item aliases; past that the site stays
  unknown as before.

A glob over a crate-root alias of a dependency (`use std as s; pub use s::*;`) is read as a
glob over that dependency where a first segment's package is attributed: like the glob it
aliases, it does not keep another path's first segment from the extern prelude. Only that one
named import is read.

<a id="absolute-use-declarations"></a>

`use ::std::fs;` is still not read: such an import is skipped and its scope cut, as before.

*Amended by [#1513: absolute Rust use declarations](1513-absolute-rust-use.md).*

**Named reasons.** A path that may reach a package but is not proved to stays unknown with
one of these reasons, in the references read's `unresolved` rows and the `$layers` unknown
instance, never assumed to match a selected path or not:

| Reason | When |
| --- | --- |
| `rust_path_through_glob` | A glob over a path into a package, in a scope of the lookup that binds the first segment by no item or named import, could bring it in (`use std::*; fs::read(..)`). The glob import site itself, mapped to its package, is unknown for a selected path below the glob's. |
| `rust_path_through_reexport` | A prefix of the path names a module of the checkout that binds the next segment by an import of a package's path, through a `pub` glob over one, or by an import whose own path does so, aliases included: a re-export (`crate::platform::fs::read(..)` after `pub use std::fs;`, `crate::platform::io::read(..)` after `use std::fs as disk; pub use disk as io;`, `crate::platform::read(..)` after `use std as s; pub use s::fs::*;`), or a `crate::`, `self::` or `super::` path to a private import. |
| `rust_path_through_macro` | The lookup of the first segment passes a scope a macro's expansion could bind it in: a macro call, or an attribute the catalog does not read. |

A site that resolved before resolves as before; only its reason changes when it stays
unknown for one of these. An attribute's own path and code a macro expands to are no sites,
as before.
