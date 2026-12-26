# Amendment (#1959): imports of a Rust module lead to the module's file

- **Issue:** [#1959](https://github.com/SquashMerge/trellis/issues/1959)
- **Owner ruling:** the change goes into 0.3, and the text below is approved (owner, 2026-12-26)
- **Date:** 2026-12-26
- **Ratification:** ratified by the owner, 2026-12-26
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Semantic bindings (#523)](../../rules.md#semantic-bindings-523)

A `use` that names a module declared as `mod name;` leads to the module's own file, not to the file that declares it. If the same path also names a function, constant or static, the import leads to that item's file too. `{self}` imports only the module, and doesn't hide a function, constant or static that a glob imports. The import is unproven when the module's file isn't found or isn't the only candidate. It is also unproven, and keeps its targets, when something Trellis can't read could define the same name, or when a macro of the checkout can have that name.

A current semantic binding, fresh or possibly stale, doesn't change the result of such an import. Only when Trellis can't prove the module itself and nothing else can have the name does the binding count, as for any other import. Older-basis sites are unchanged. Globs still lead to the files that declare the names they import. The paths in `pub(in …)` are unchanged. Not detected: a macro defined by another macro, with the `macro` keyword, or in a file that wasn't read, and in rare cases one near or after a long comment (see Details).

## Details

- **Which macros can have the name.** Every name that follows `macro_rules!` in the text of a Rust file of the checkout, and every new name that a `use … as name` gives to a name on this list, also in several steps. Trellis compares only the spelling: the crate and the module don't matter, and it doesn't check what the `use` leads to.
- **Long comments.** A definition isn't detected when there are more than 128 bytes of blanks and comments between `macro_rules` and the macro's name. Such a place can also end the search in that file, so later definitions aren't detected either. That happens once the work spent on all places with `macro_rules` in the file, including those in comments, exceeds the file's length plus 8 KiB.
- **Reasons.** `rust_name_unproved` when no captured file, or more than one, can be the module. `rust_name_ambiguous` for the other cases.
- **As before.** A module written in its file (`mod name { … }`) leads to that file. A module under `cfg` or `#[path]` is structurally unproven, so a binding can still count for it.

Nothing is stored, so there is no reindex, and `toolVersion` doesn't change.
