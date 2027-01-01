# Amendment (#2103): an exact name answers with exact matches only

- **Issue:** [#2103](https://github.com/SquashMerge/trellis/issues/2103)
- **Owner ruling:** "Yes" to this text (owner, 2026-12-31)
- **Date:** 2026-12-31
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1744 modes](1744-trellis-search.md#modes), [#1744 data](1744-trellis-search.md#data), [#1744 envelope and bounds](1744-trellis-search.md#envelope-and-bounds), [#1935 the note](1935-search-answer-note.md#amendment-1935-a-note-in-every-search-answer), [#1702 candidate labels](1702-labelled-lookup-candidates.md#candidate-labels), [#1744 usage text](1744-usage-text.md#amendment-1744-usage-text-for-explore-search-and-show)

## Which hits `auto` lists

When an `auto` query is one name and at least one declaration has exactly that name, the answer lists only those declarations. Hits by meaning no longer fill the page. When no declaration has that name, `auto` ranks by meaning as before.

What counts as one name, and as exactly that name, stays as in #1744: 1 to 256 bytes without whitespace, equal except for upper and lower case in ASCII, after the `app` and `role` filters.

**This also changes one-word questions.** Asked for `authentication`, `auto` lists only the declarations named `authentication`, if there are any, and no longer code about it. The note of such an answer says so and names `match:"meaning"`, which ranks by meaning whether or not the name exists. `match:"name"` lists names that contain the query. Both are unchanged.

An answer with exact matches isn't ranked, so it has no `searchIndex`. Trellis can still prepare the query for the search model first, so an error there can fail the call as before.

**`exactName`** has only `status`; its sentence about `match:"name"` is gone. It is still there exactly when the `auto` query is one name. A fourth status is new:

| `status` | Meaning |
|---|---|
| `none` | No indexed declaration in the selection has this name. The hits are ranked by meaning. |

`unknown` still means that the app scan stopped at 500 names, and wins over the others. If that scan found no exact match, the hits are ranked by meaning.

`truncated`, `truncationReason` and `partial` keep their rules. For an answer with exact matches, they no longer depend on hits by meaning that were left out.

## Rows

For the hits of every `match`:

- **`target`** is the declaration's lookup key, such as `src/store.rs::Store::read`, if `trellis_explore` with `kind:"symbol"` resolves that key to this declaration alone at the answer's basis. Otherwise it is the syntax ID, and `label` has the key when there is one.
- **`path` and `name`** are left out of a row whose `target` is a key, each only if the key gives exactly its value: `path` is the part before the first `::`, `name` the part after the last. Otherwise the row has the field. This matters when a path or a name contains `::` itself. A row whose `target` is a syntax ID always has both.
- **`kind`** is gone, because every hit is a `symbol`. Pass `kind:"symbol"` with the `target`. Without it, a key can also mean an app or a layer that the rules file names.
- **`rank`** is gone. The hits are in order.
- **`matchedBy`** is only in answers ranked by meaning, and each row has its own.
- **`defaults`** holds only `symbolKind` and `role`. Only these two can have their value there. Any other field that a hit leaves out has no default.

## The note

The note of an answer with exact matches is:

> Only exact matches. For similar code, use `match:"meaning"`. For callers, pass `target` to trellis_explore with `kind:"symbol"`, `aspects:["callers"]`.

All other answers keep the note of #1935.

*Amended by [#2104: a single exact match also lists its first callers](2104-callers-in-search.md).*

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*

## Texts that change with it

The description of `trellis_search` becomes:

> Find declarations. `auto`: an exact name, else by meaning. `name`: name/ID substring, no `role`. Pass `target` to trellis_explore as `kind:"symbol"`.

The output schema follows the rows above. `searchIndex` is required only in answers ranked by meaning.

In the skill `explore-checkout`:

- "puts exact names first, then ranks by meaning. Use it for a name you know or a question in plain words." becomes "for one word, lists the declarations with that exact name. Without one, or for several words, it ranks by meaning. For a one-word topic, use `meaning`."
- "Each hit has a `kind` and a `target`: pass both to `trellis_explore`. A field a hit leaves out is in `defaults`." becomes "Pass a hit's `target` to `trellis_explore` with `kind:"symbol"`. A lookup key as `target` starts with the file's path and ends with the name. A `symbolKind` or `role` that a hit leaves out is in `defaults`."

In the skill `impact-analysis`, "pass the `kind` and `target` of the hit you mean" becomes "pass the `target` of the hit you mean, with `kind:"symbol"`".

The installed block says the same (see the amendment on the shorter guide). The reference `docs/mcp-tools.md` and `docs/quickstart.md` follow.

`toolVersion` is **101** (previously 100).
