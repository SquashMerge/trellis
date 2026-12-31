# Amendment (#1966): `callers` also lists a function's other uses

- **Issue:** [#1966](https://github.com/SquashMerge/trellis/issues/1966)
- **Owner ruling:** "We should definitely include the extra uses in the caller list" (owner, 2026-12-26). On the text below: "If you, opencode, and agy approve the contract text you can merge it" (owner, 2026-12-26).
- **Date:** 2026-12-26
- **Ratification:** ratified under the owner's ruling above, after the supervisor and both reviewers approved this text
- **Amends:** [#1690 Explore and the graph](1690-producer-call-rows.md#explore-and-the-graph), [#1852 written once](1852-short-compact-answers.md#written-once), [#1852 rows](1852-short-compact-answers.md#rows), [#1744 callers and callees](1744-explore-parity.md#callers-and-callees), [contract-v1 lookup and reference roles](../../semantic-evidence/contract-v1.md#lookup-and-reference-roles)

`callers` finds calls by name. So it can miss a function that is passed on as a value, imported,
re-exported, or called by another name (`import f as g`, then `g()`). `callers` now lists such a
place too, as a `use` row, when all of this holds: the evidence of the selected type checker is
current, it says that the place means exactly this function, Trellis can match it to a place in
the source, and the place isn't already in the list. When there are too many uses, none is
listed (see [The header](#the-header)).

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

## Rows

For a function, method or constructor, the list ends with rows of type `use`, after the calls
and the producer rows.

| Field | Meaning |
|---|---|
| `use` | `call`: a call that the calls above leave out, such as one by an import's other name, or one in another language. `import`: the name in an import statement, including a re-export with Rust's `pub use`. `reference`: any other place. It doesn't say the function is read there: an assignment to it, a JavaScript or TypeScript re-export with `export`, and TypeScript's `typeof f` are references too. |
| `maybeCall: true` | On a `reference` only. A hint: the code at this place has one of the forms [listed below](#where-maybecall-is-set). It doesn't prove a direct call, or say which function runs or when. A place without the mark can still be a call. |
| `bindingMatch` | Both values say that the name means this function. `boundHere`: Trellis knows that the function has one fixed body. `pointsHere`: Trellis doesn't know that, for example because an override could run instead. Neither says that the function runs at this place. |
| Place | A full row has `document`, `range` and `lines`. A compact row has `line`, and `path` unless `callerLookupKey` already names the file. |
| `callerLookupKey`, `callerRole`, `inClosure` | As for a call. A use at the top level of a file has no `callerLookupKey` (null in a full row). |

*Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](2005-callers-js-ts.md).*

*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

*Amended by [#2059: `callers` of a JavaScript or TypeScript variable](2059-variable-uses.md).*

*Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*

- **Order:** calls and other references first, imports last. Within each group, production code
  comes before tests, then the order is path and position. It is the same on every page.
- Only evidence that is `fresh` gives `use` rows. A native call listed above isn't repeated as a
  use. A call that is left out above because fresh evidence proves another target stays left out,
  even if a reference at the same place names this function. Where the rules for producer rows (#1684) drop one because an equal resolved reference
  exists, that place can be listed as a `use` instead.
  *Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*
- Producer references in Rust macros that Trellis didn't measure keep their `references` rows,
  as far as those rules still allow them.

### Where `maybeCall` is set

The mark is a hint from the form of the code, not a proof: the code can still do something else
at that place. For example, `stringify!(f())` only makes text out of `f()`, and `f.call(x)` runs
something else if the program has replaced `f.call`. The list is closed: a form that isn't on it
gets no mark, even though the place can still be a call.

| Language | The function `f` is |
|---|---|
| All | the name that is called: `f(1)`, `m.f(1)`, and `new f()` in Java, JavaScript and TypeScript |
| JavaScript, TypeScript, Python, Rust | in parentheses that are called: `(f)(1)`. The forms below can stand inside them or be called directly, and can hold each other. |
| JavaScript, TypeScript | either side of `\|\|` or `??`, the right side of `&&`, a branch of `a ? b : c`, or the last part of `(0, f)`; `f.call(x)` and `f.apply(x)`; a tagged template; a JSX element `<F />`, which passes `F` on to be rendered |
| TypeScript | the value beside a type: `f as T`, `f satisfies T`, `<T>f`, `f!`, `f<T>` |
| Python | either side of `or`, the right side of `and`, a branch of `a if b else c`; `f.__call__(x)` |
| JavaScript, TypeScript, Python | the name of a decorator: `@f` |
| Rust | `f as fn()`, `&f`, `&mut f`, `f::<T>` |
| All | a name directly before a `(` inside a Rust macro or a syntax error |

These forms aren't on the list: `(!f)()`, `(g as typeof f)()`, `f.name.trim()`, a function passed
as an ordinary argument, and Java's `((Runnable) A::f).run()`. Only the form of the code decides.
Trellis doesn't follow what a member, a macro or a framework does when the program runs.

## The header

`meta.uses` in a compact answer, and `meta.native.incoming.uses` in a full one:

| Field | Meaning |
|---|---|
| `total` | the number of `use` rows in the whole list for the selected files, on every page. Left out with `notListed`. |
| `notListed` | `"tooMany"`: there are too many uses, so no `use` rows and no counts of uses are given. It doesn't mean that there are none. Left out otherwise. |
| `notFresh` | matching uses whose evidence isn't `fresh`. They are counted, not listed. Left out at 0 or with `notListed`. |
| `filesNotChecked` | files searched, in a language that can use the function, that have no type checker evidence for their current text or whose evidence was cut short. Left out at 0. |
| `limits` | always `["unresolvedUses"]`: a use that the type checker couldn't resolve isn't listed. So the list of uses is never said to be complete, even without `filesNotChecked`. |
| `note` | in a full answer only: what a `use` row and `maybeCall` mean, and with `notListed` that there are too many uses to list |

*Amended by [#1979: names that scip-typescript makes up](../producer-provisioning/1979-numbered-names.md): `filesNotChecked` also counts a JavaScript or TypeScript file whose selected evidence has a use that Trellis didn't measure, at a place where scip-typescript uses a made-up name.*

*Amended by [#1995: names in several files](../producer-provisioning/1995-names-in-several-files.md): the same holds for the names it covers.*

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

*Amended by [#2088: uses it can't list after an edit](2088-uses-left-out-after-an-edit.md).*

## What stays the same

- A `use` row is never counted in `boundSites`, `unprovenSites` or the graph, and never closes a
  gap. `completeness` still describes the native calls only, and `functionValues` stays in its
  `limits`.
  *Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*
- **Last page of the calls:** once a page leaves only `use` rows for later pages, the calls'
  `status` follows the rules for a last page. So it can be `complete` while `page.nextOffset`
  still leads to more uses. This changes #1744's rule that a page with a `nextOffset` is never
  `complete`.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#every-page-counts-the-whole-list).*
- `paths` applies to the rows and the counts.
- **Too many uses:** if the selected files have more matching uses than one read may count (the
  reference site limit), no page has `use` rows or counts of them, and the header says
  `notListed: "tooMany"`. The native and producer rows still page as usual, so the number of
  uses never turns the answer into a `bounded_work` error. Fresh and older uses both count toward
  the limit. Places that the native callers already list, or leave out because fresh evidence
  proves another target, don't count. Narrower `paths` can bring the `use` rows back. Trellis
  checks the limit first, before it reads the details of the uses or sorts them. The usual time
  limit of a read still applies.
  *Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*
- Reading a property that a type checker resolved to its getter can be listed as a `reference`
  without `maybeCall`. The code there has no call of its own, even though the getter runs.

`meta.defaults` takes `bindingMatch`, `callerRole` and `evidenceTier` for `use` rows, and `path`
is left out as for calls.

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

## The stored field

A semantic `Reference` gains the optional field `syntax`: `import`, `maybeCall` or `other`. Trellis
reads it from the source while it imports the evidence. It is separate from the producer's own
role `import`, which none of the four pinned producers sets. Only `syntax: maybeCall` can mark a
`reference`: without the field there is no mark. Rows labelled `call` or `import` never have it.
The index schema is **65**; an older index is rebuilt.

## Checked with real producers

Pyrefly, scip-typescript (TypeScript and JavaScript), rust-analyzer and scip-java, each from its
real output for an invented project to the answer (`tests/fixtures/uses`). scip-java reports no
name in an `import static`, so such an import isn't listed. For `Rates::new` it reports the whole
expression, which Trellis can't match to a name, so that use isn't listed either.

`toolVersion` is **91** (previously 90).
