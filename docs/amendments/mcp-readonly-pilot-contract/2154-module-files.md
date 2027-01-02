# Amendment (#2154): a module's file must be indexed

- **Issue:** [#2154](https://github.com/SquashMerge/trellis/issues/2154)
- **Owner ruling:** "Yes", for this text (owner, 2027-01-01)
- **Date:** 2027-01-01
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1795 `unread` and `include`](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls), [#1802 include-capable gaps](1802-include-signals.md#include-capable-gaps), [#1972 the reasons](1972-call-list-status.md#the-reasons)

If Rust code has a `mod name;` and Trellis can't tell that the module's file is indexed, caller lists say `gaps`. Until now they could say `complete` although that file calls the function.

Trellis looks for the file when it publishes an index, and stores the result with it. So all answers at one basis use the same result; `paths` and pages work as before. A file that Git ignores and that appears or goes away later counts from the next publication on.

`toolVersion` is **104** (previously 103).

## Exact rules

If in doubt, a `mod name;` is unclear.

**Where the file can be.** A `mod name;` in the indexed file `D/s.rs` leads into the folder `D/` or `D/s/`. Inline modules around it add their folders. The candidates are `name.rs` and `name/mod.rs` in both folders. With `#[path]` they are the paths it can mean: from `D/`, or in an inline module from both folders. This holds if `D/s.rs` is loaded under its own path, not through a link.

**Clear** is a `mod name;` if every candidate is either an indexed Rust file or absent, and at least one is indexed. That doesn't prove that the program compiles, or that an indexed candidate is the one rustc picks.

**Two looks.** Trellis looks at all candidates, and once more while it verifies the capture before publication. If the results differ, or a folder on the way has another identity or change time than before, or Trellis can't read these, it may look again a few times; if that doesn't settle it, the `mod name;` is unclear.

**Looking for a candidate** goes folder by folder from the root of the checkout. It never follows a link and never leaves the checkout.

- **Absent** means: the system reports that the entry, or a folder on the way, doesn't exist.
- Everything else that isn't an indexed regular Rust file under exactly this path makes the `mod name;` unclear: a file that isn't indexed or is indexed as another language, a folder, a link (also a dead one), a name that differs only in upper and lower case or in its Unicode form, an error, or a limit that was reached.
- `..` is allowed as long as every folder on the way is a real folder inside the checkout.

**Always unclear** is a `mod name;`

- with any other path attribute than one plain `#[path = "…"]`: an absolute path, an escape, `cfg_attr`, `r#path`, or two of them;
- in an inline module or a file that has a path attribute of its own;
- anywhere but directly in a file or in an inline module, for example in the block of a function or a `const`;
- in a file that the parser couldn't read whole, because of a syntax error or a parser limit, or in a form that Trellis doesn't recognise.

Module names, also those of inline modules, count without `r#` and in NFC. A `mod` in a macro keeps its present rules.

**Effect.** A file with an unclear `mod name;` has the cause `include`. It counts in `unreadSource` in every answer that lists callers of a Rust name, also if `paths` leaves it out. An indexed module file is still searched only if `paths` includes it.

**Limit.** Trellis doesn't see files that are loaded only through a link, or by a file that isn't indexed, if no indexed source names them. A crate root that is a link is an example.
