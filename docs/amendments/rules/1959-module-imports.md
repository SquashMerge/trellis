# Amendment (#1959): imports of a Rust module lead to the module's file

- **Issue:** [#1959](https://github.com/SquashMerge/trellis/issues/1959)
- **Owner ruling:** pending; the text below is proposed to the owner
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Semantic bindings (#523)](../../rules.md#semantic-bindings-523)

A `use` that names a module declared as `mod name;` leads to the module's own file, not to the file that declares it. If the same path also names a function, constant or static, the import leads to that item's file too. `{self}` imports only the module, and doesn't hide a function, constant or static that a glob imports. The import is unproven when the module's file isn't found or isn't the only candidate. It is also unproven, and keeps its targets, when something Trellis can't read could define the same name, or when a macro of the checkout can have that name.

A current semantic binding, fresh or possibly stale, doesn't change the result of such an import. Only when Trellis can't prove the module itself and nothing else can have the name does the binding count, as for any other import. Older-basis sites are unchanged. Globs still lead to the files that declare the names they import. The paths in `pub(in …)` are unchanged. Not detected: a macro defined by another macro, with the `macro` keyword, or in a file that wasn't read.

## Details

- **Which macros can have the name.** Every name that follows `macro_rules!` in the text of a Rust file of the checkout, and every name that a `use … as name` gives such a macro, also in several steps. The crate and the module of the macro don't matter. A definition with more than 128 bytes of blanks and comments before its name isn't detected, nor are those after very many such places in one file.
- **Reasons.** `rust_name_unproved` when no captured file, or more than one, can be the module. `rust_name_ambiguous` for the other cases.
- **As before.** A module written in its file (`mod name { … }`) leads to that file. A module under `cfg` or `#[path]` is structurally unproven, so a binding can still count for it.

Nothing is stored, so there is no reindex, and `toolVersion` doesn't change.
