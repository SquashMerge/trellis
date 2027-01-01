# Amendment (#2104): a single exact match also lists its first callers

- **Issue:** [#2104](https://github.com/SquashMerge/trellis/issues/2104)
- **Owner ruling:** 2026-12-31: approved on the condition that Gemini, one of the OpenCode reviewers and the Claude reviewer approve the text; all three approved it the same day
- **Date:** 2026-12-31
- **Ratification:** ratified 2026-12-31
- **Amends:** [#1744 data](1744-trellis-search.md#data), [#1744 envelope and bounds](1744-trellis-search.md#envelope-and-bounds), [#2103 the note](2103-exact-name-answers.md#the-note), [#1852 the text-mode page](1852-short-compact-answers.md#the-text-mode-page), [#2103 the installed guide](2103-shorter-guide.md#amendment-2103-the-installed-guide-says-when-trellis-pays-off)

## When

An `auto` answer of `trellis_search` has `callers` in its hit when all of this is true:

- `exactName.status` is `all`, and exactly one declaration is listed.
- It is a function, a method or a constructor, but not a JavaScript or TypeScript getter or setter.
- Trellis has stored a name to search for its calls. This is the rule of [#2116](2116-uses-of-every-declaration.md#details).

Two cases follow from this rule:

- **Constructors whose creation calls Trellis can't search for** ([#2006](2006-callers-of-a-constructor.md#amendment-2006-callers-of-a-constructor)) have the field too. Their list is `gaps`, with `constructorCalls` in `completeness.reasons`.
- **Methods that are used without a call,** such as Python's `@property`, count as methods here as in #2116.

`app` and `role` help to choose the declaration. They don't limit its callers. No other answer has the field: not for several declarations with the name, not for types, constants or variables (also not for one that holds a function), and not with `match:"name"` or `match:"meaning"`. `trellis_explore` answers for those as before.

## What

`callers` is the page that this question would answer in the same read, for the same client:

```text
trellis_explore {target: <the declaration>, kind: "symbol", aspects: ["callers"], limit: 8, detail: "compact"}
```

It holds the section's `rows`, `meta` and `page` unchanged: the same rows in the same order, with the same proof labels, `completeness` and `uses`. It also holds that answer's `warnings` and `semanticStatus`, if it has them. The warnings have the compact form of #1852, only a `code` and sometimes a `count`. `editsNotIndexed` can be one of them. Trellis copies these warnings into `callers` only. The search answer keeps its own `warnings` unchanged.

*Amended by [#2154: when a text search finds no further call](2154-calls-in-text.md).*

- **At most 8 rows,** or fewer if Explore's page ends earlier because of its size. `page.total` is the number of rows in Explore's whole list, with the uses it lists. Uses that it can't list aren't counted. `meta.uses` reports limits, and `warnings` may flag stale evidence. `page.nextOffset` is `null` if every row is here. Otherwise it is the `offset` for the next page from `trellis_explore`, with the search answer's `evidenceBasis` as `expectedBasis`.
- **`completeness` is about the whole list, not about the rows shown.** `complete` means what it means in `trellis_explore`: the list has the measured calls by this name in the searched files at this basis, except those proved to go elsewhere, which `boundElsewhereOmitted` and `pointsElsewhereOmitted` count. It doesn't mean that every row is shown here, or that every other call or use was found.
- The field doesn't change `partial`, `truncated` or `truncationReason` of the search answer.

## When the callers are left out

The search still lists its hit. `callers` is then only `{"omitted": <reason>}`, never a part of the list:

| `omitted` | Meaning |
|---|---|
| `time` | Reading them took too long, or too little of the call's time was left. |
| `bounded_work`, `input_bounds_exceeded`, `unsupported_encoding` | `trellis_explore` would fail with this code. |
| `response_bytes` | The page doesn't fit, by itself or together with the search answer. Also when `trellis_explore` would fail with `range_too_large`. |

No hit is dropped, and Explore's page isn't shortened, to make both fit together. For a client with `--text-results`, the whole search answer has to stay within 9,728 bytes to have the callers, the same number as for a page in #1852. Without them, its limit stays as it is.

Only the step that reads the callers can be left out like this. The same errors in the search itself keep their rules. Every other failure while the callers are read fails the search with its typed error, above all damaged evidence and the call's own deadline. `omitted` says nothing about evidence that wasn't read. A call that the client cancels gets no answer, as before.

**Time.** The callers are read last, when the rest of the answer is ready. From then on they have **2 seconds**, or until one second before the call's deadline if that is earlier. A retry of the read doesn't start this time again. Trellis checks the time before it starts, while it reads, and before it adds the page to the answer. A page that is late is left out. Between two checks it can run over a little, so the last second is a target, not a guarantee. The same question at the same basis can therefore have the callers one time and `omitted:"time"` another time, for example on a busy machine. Only `callers` and the note depend on it.

## The note

With `rows`, also with none, the note says how much of the list is shown and whether calls can be missing. For a list that is `complete` and all here:

> Only exact matches. For similar code, use `match:"meaning"`. `callers` shows 3 of 3 listed rows. Status of the whole list: `complete`. The list has the measured calls by this name that reach this declaration, in the searched files at this basis. Other calls and uses can be missing.

For any other status, the note names it, here for an empty list:

> Only exact matches. For similar code, use `match:"meaning"`. `callers` shows 0 of 0 listed rows. Status of the whole list: `gaps`. Calls and other uses can be missing.

If there are more rows, either note ends with one more sentence:

> For more in the same checkout, pass `target` to trellis_explore with `kind:"symbol"`, `aspects:["callers"]`, `offset:8` and this answer's `evidenceBasis` as `expectedBasis`.

The numbers are the number of `rows`, `page.total` and, as `offset`, `page.nextOffset`. The status is `completeness.status`. With `omitted`, and in all other answers, the note stays as it is.

## Texts that change with it

The first two bullets of the installed block become:

> - For a name in code, ask `trellis_search` before grep. It lists declarations with that name, and can show the first callers of a lone function, method or constructor. Several words search by meaning.
> - For callers, pass `target` to `trellis_explore` with `kind:"symbol"`, `aspects:["callers"]`, `limit:50`. Next page: `nextOffset` as `offset`, the basis as `expectedBasis`. With all pages of a `complete` list, skip grep for the measured calls by that name in the searched files. Search for other uses, such as callbacks or calls by another name or language.

The other bullets stay. The output schema of `trellis_search` gets the field. Its description and its input stay. The limits for the installed block, the tool catalog and an answer stay as they are. `docs/mcp-tools.md` follows.

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*

`toolVersion` is **102** (previously 101).
