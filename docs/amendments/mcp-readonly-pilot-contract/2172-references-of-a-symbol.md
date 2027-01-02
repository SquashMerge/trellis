# Amendment (#2172): `references` of a symbol answers with its `callers` list

- **Issue:** [#2172](https://github.com/SquashMerge/trellis/issues/2172)
- **Owner ruling:** "Yes", for this text (owner, 2027-01-01)
- **Date:** 2027-01-01
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1584 applicability and defaults](1584-explore.md#applicability-and-defaults), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows), [#1584 source scope](1584-explore.md#source-scope), [#1584 admission, hints and fit](1584-explore.md#admission-hints-and-fit), [#1744 usage text](1744-usage-text.md#amendment-1744-usage-text-for-explore-search-and-show), [#1852 metadata](1852-short-compact-answers.md#metadata), [#1935 the note](1935-search-answer-note.md#amendment-1935-a-note-in-every-search-answer), [#2103 the note](2103-exact-name-answers.md#the-note), [#2104 texts](2104-callers-in-search.md#texts-that-change-with-it)

## `references` of a symbol

If the target resolves to one symbol, `references` in `aspects` gives the symbol's `callers` section: the same rows in the same order, with the same rules for `meta`, filters, `limit` (default 6) and offsets. The section is called `callers` and stands where `callers` stands, before `callees`. If a request names both aspects, the section is there once.

`omitted` then has this entry, on every page and with both values of `detail`:

```json
{"aspect": "references", "reason": "in_callers", "note": "The calls and uses that Trellis lists are in `callers`. More can be on the next page or missing, even with status `complete`."}
```

- **Every symbol:** types, fields, constants and modules as well as functions. What the list has, and when it can be `complete`, doesn't change ([#1966](1966-uses-in-callers.md), [#2116](2116-uses-of-every-declaration.md)). A closure keeps what `callers` gives it, and gets no `use` rows.
- **Size:** the entry counts toward the size of the answer. So if the size limits a page, it can end earlier than the same page asked for with `callers`.
- **Next page:** ask with either name, the section's `page.nextOffset` as `offset` and the answer's `basis` as `expectedBasis`. A request with an `offset` still names exactly one aspect.
- **`omitted`:** neither aspect is also listed as `not_requested` or `not_applicable`. If rows are left out for size, the `over_budget` entry names `callers`.
- **Everything else is as for `callers`:** the lookup, with candidates and no section if several targets match, the waiting for the architecture, and the errors. If a question without `paths` runs out of time, its error also suggests `paths`, but only with `kind:"symbol"`: without `kind`, the target can be a file.

Other kinds don't change: `references` of an indexed file, a directory, a layer or an app is still about files. For a file that isn't indexed, an endpoint, a rule or the workspace, it is still `not_applicable`. The default aspects don't change either.

## Texts that change with it

- **Notes of `trellis_search`:** in the notes of #1935 and #2103, "For callers, pass" becomes "For callers and other uses, pass". The notes of #2104 stay.
- **Installed block:** the second bullet becomes:

  > - For callers and uses of any declaration, pass `target` to `trellis_explore` with `kind:"symbol"`, `aspects:["callers"]`, `limit:50`. Next page: `nextOffset` as `offset`, the basis as `expectedBasis`. With all pages of a `complete` list, skip grep for the measured calls by that name in the searched files. Other calls and uses can be missing: search for them.

  *Amended by [#2154: when a text search finds no further call](2154-calls-in-text.md).*

- **Skill `explore-checkout`:** the section "Follow the calls" gets one more item:

  > - For the uses of a type, a field, a constant or a module, ask for `aspects:["callers"]` too. It isn't a default section for them, and the list is never `complete`, except for a JavaScript or TypeScript `const` that holds a function.

The descriptions and schemas of the tools stay. `docs/mcp-tools.md` follows.

`toolVersion` is **103** (previously 102).
