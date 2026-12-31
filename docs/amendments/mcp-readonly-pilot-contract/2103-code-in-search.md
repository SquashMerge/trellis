# Amendment (#2103): up to three exact matches show their first lines

- **Issue:** [#2103](https://github.com/SquashMerge/trellis/issues/2103)
- **Owner ruling:** "Yes" to this text (owner, 2026-12-31)
- **Date:** 2026-12-31
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1744 data](1744-trellis-search.md#data)

When an `auto` answer [has exact matches](2103-exact-name-answers.md#which-hits-auto-lists) and its page has one to three hits, each hit also has the fields below. What counts is the page before it is fitted to the 65,536 bytes of an answer. Hits that remain after that keep their fields.

| Field | Meaning |
|---|---|
| `code` | The declaration's text from its first line, as indexed at the answer's basis. |
| `endLine` | The declaration's last line, beside `line`. Absent when `line` is null. |
| `codeCut` | `true` when `code` doesn't show the whole declaration, or none of it. Absent otherwise. |

- **Whole lines:** `code` holds whole lines from `line` on, each with its line feed if it has one. So the first line can begin, and the last can end, with other code. Comments above the declaration aren't included.
- **Size:** with one hit in the page, `code` takes at most 600 bytes, with two or three at most 200 bytes each. The number is that of the text as written in the JSON answer, with its quotes and escapes.
- **Where it stops:** `code` stops before the first line that no longer fits or isn't valid UTF-8, with `codeCut:true`. If that is the declaration's first line, or if the declaration has no lines, the hit has `codeCut:true` and no `code`. None of this fails the search.
- **Other answers** have none of these fields: more than three exact matches in the page, `match:"name"`, and hits by meaning.
- `codeCut` changes neither `partial` nor `truncated`. The three fields count toward the 65,536 bytes like all others.
- Damaged index data still fails the search with its typed error. So does a file whose lookup keys can't be derived.

The output schema of `trellis_search` gets the three optional fields. `toolVersion` goes up once for this change and the one on exact names.

The code is untrusted repository content. It shows what is indexed, not what is on disk now. Open the file before you change it.
