# Amendment (#1959): imports of a Rust module lead to the module's file

- **Issue:** [#1959](https://github.com/SquashMerge/trellis/issues/1959)
- **Owner ruling:** pending; the text below is proposed to the owner
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Semantic bindings (#523)](../../rules.md#semantic-bindings-523)

A `use` that names a module declared as `mod name;` leads to the module's own file, not to the file that declares it. If the same path also names a function, constant or static, it leads to that file too; `{self}` names only the module. The import is unproven when the module's file isn't found or isn't the only candidate. It is also unproven, and keeps its targets, when something Trellis can't read could define the same name, or when a macro of the checkout can have that name.

A fresh semantic binding doesn't change the result of such an import. Only when the module itself is unproven and nothing else can have the name does the binding count, as for any other import. Older-basis sites are unchanged. Globs and the paths in `pub(in …)` are unchanged too. Not detected: a macro defined by another macro, with the `macro` keyword, or in a file that wasn't read.

## Details

- **Which macros can have the name.** Every name that follows `macro_rules!` in the text of a Rust file of the checkout, and every name that a `use … as name` gives such a macro, also in several steps. The crate and the module of the macro don't matter.
- **Reasons.** `rust_name_unproved` when no captured file, or more than one, can be the module. `rust_name_ambiguous` for the other cases.
- **As before.** A module written in its file (`mod name { … }`) leads to that file. A module under `cfg` or `#[path]` is unproven.

Nothing is stored, so there is no reindex, and `toolVersion` doesn't change.
