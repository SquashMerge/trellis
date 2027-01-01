# Amendment (#2154): when a text search finds no further call

- **Issue:** [#2154](https://github.com/SquashMerge/trellis/issues/2154)
- **Owner ruling:** "Yes", for this text (owner, 2027-01-01)
- **Date:** 2027-01-01
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1972 the reasons](1972-call-list-status.md#the-reasons), [#1795 one cause per file](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls), [#1852 metadata](1852-short-compact-answers.md#metadata), [#2104 what](2104-callers-in-search.md#what), [#2172 the installed block](2172-references-of-a-symbol.md#texts-that-change-with-it)

Three things change for callers in Rust:

1. **`callsInText: "accounted"`** is a new field for functions and methods. With it, a text search of the searched files finds no further direct call by this name. Each one is in the list or in its omitted counts. The status stays as it is.
2. **`unreadPlaces`** is a new field that any compact list of Rust callers can have, also of types and constants. It names up to 8 files that Trellis couldn't read or follow.
3. **`(target)()`** and similar calls no longer leave a list `complete`. Trellis doesn't list them yet, so the list says `gaps`.

**The installed guide:** the end of the second bullet, from "With all pages of a `complete` list" on, becomes

> With all pages at one basis, skip grep for calls by that name in the searched files if the list is `complete` (covers measured calls) or has `callsInText` (every direct call as written). Search for calls by another name, from macros or in unread files, and for other uses.

The installed block may then have 1,200 bytes instead of 1,100. `toolVersion` is **104** (previously 103).

## Exact rules

If in doubt, `callsInText` is absent. An absent field says nothing.

**Same name.** All checks compare names as the search for callers does: without `r#`, in NFC. A place that may be another spelling of the name counts as the name.

**Calls without a name key.** In a Rust call such as `(target)()`, the callee is an expression without a name key. If it has the name outside comments and strings, its file, if searched, counts in `unprovenMentions`. Each place counts by itself. The only exception is a place that is itself the callee of a call with a name key.

**`callsInText` is there exactly if**

- the target is a Rust function or method with a name, and `scope` is `nativeCalls`;
- there is no `basisNotPinned` and no `noFileSelected`;
- every searched file was read;
- no searched file has the name in unmeasured source outside comments and strings, in a string that #1795 would count as `literal`, or at a place in the callee of a call without a name key, as defined above and with the same exception;
- each of these checks ran to its end. Any limit that stops one removes the field. That includes a limit while following an `include!` of a searched file, even if its target is outside `paths`.

Each check covers every searched file, whatever its cause, before rows are chosen for display. That there are files outside the searched ones, or that a list of examples is shortened, doesn't remove the field.

The field says nothing about comments, doc tests and strings, macro calls such as `name!()`, code that a macro builds, or calls through another name or a value.

**Counts.** A searched file whose code has the name in unmeasured source, or in the callee of a call without a name key as defined above, counts once in `unprovenMentions`.

- It counts once in `gapDocuments` and once in `causes`, under its strongest cause as before. Such a callee has the cause `name`.
- With the cause `include` it therefore counts in `unreadSource` and in `unprovenMentions`. `gapCandidates` and `gapCandidateCount` keep to the same kinds of causes as today.
- A file that wasn't read counts only in `unreadSource`.

**Where the fields are.** Both are in `completeness`: in compact answers `meta.completeness`, and so also in the `callers` of `trellis_search`. Full answers get only `callsInText`. They keep their `gaps` rows and all limits.

**`unreadPlaces`** is there for all Rust callers lists and has at most one row `{path, line, kind}` per file:

| `kind` | Meaning |
|---|---|
| `unread` | the file's text couldn't be read |
| `include` | an `include!` that the search didn't follow, or a construct that may act as one |
| `module` | an unclear `mod name;` |
| `outDir` | an `include!` of a file in `OUT_DIR` |

- **Which files:** all that count in `unreadSource` or `unverifiedIncludes`, also those outside `paths`.
- **Which row:** the first kind in the table that applies, with the line of its first place.
- **Order:** by path, those of `outDir` last. At most 8 rows, and at most 1,024 bytes of JSON for the whole array; the first row that doesn't fit ends it.
- **`unreadPlacesMore`** counts the files without a row. It is absent if there are none. If not even the first row fits, only this field is there.
