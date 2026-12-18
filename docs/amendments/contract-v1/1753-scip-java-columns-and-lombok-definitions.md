# Amendment (#1753): scip-java's tab columns and Lombok's synthesized definitions

- **Issue:** [#1753](https://github.com/SquashMerge/trellis/issues/1753), [#1754](https://github.com/SquashMerge/trellis/issues/1754)
- **Owner ruling:** none yet. The supervisor directed the fix for #1753 and #1754 (2026-12-17): decode scip-java's columns correctly instead of loosening validation, and make a Lombok-generated definition whose range cannot be mapped a per-occurrence typed skip, reported like the per-document caps (#634), while every other malformed range stays artifact-fatal (#652). This changes a ratified contract-v1 rule, so it needs ratification.
- **Date:** 2026-12-17
- **Ratification:** proposed, for ratification under the supervisor's delegation or by the owner
- **Amends:** [Per-document invalid ranges (#652)](../../semantic-evidence/contract-v1.md#per-document-invalid-range-652), [Coverage reasons (#520)](../../semantic-evidence/contract-v1.md#coverage-reasons-520)

## scip-java's columns

scip-java 0.14.2 computes each range endpoint's column in `ScipVisitor.lineMapRange` from
javac's `LineMap`, which counts a tab as reaching the next multiple of 8 columns. It then
subtracts 7 for each leading tab of the range's **start** line, from both endpoints. A
scip-java column is therefore:

> javac column of the endpoint − 7 × (leading tabs of the range's start line)

in UTF-16 code units otherwise. That equals the UTF-16 column only while every tab before
an endpoint is a leading tab of a line indented like the start line. An endpoint on a
more deeply indented continuation line lands 7 columns per extra tab past its true place,
usually past the end of its line. One on a shallower line lands short of it, and its encoded
column can be negative: a method indented two tabs and closed at the start of an unindented
line ends at encoded column −13. A tab after a line's indentation shifts every later column.

The decoder reads every primary and enclosing range of a `scip-java` artifact (declared
UTF-16) in these columns, and converts each endpoint to its UTF-16 column on that line
before any other check. The conversion is exact. It reads the encoded column as signed: it
adds the start line's compensation first, then maps the javac column on the endpoint's own
line. It is the identity only when the start line has no leading tab and the endpoint's line
has no tab before the endpoint; a tabless end line still receives the start line's
compensation. A column that falls inside a tab's expansion names no source position and
rejects the artifact (`range column inside a tab`). Every recovered position is then
checked exactly as before, so a column still negative once decoded, or out of its line,
rejects the artifact. A line past the source is left unconverted and rejected as before.
Other producers' columns are not affected, and a negative column of theirs still rejects.

The conversion is monotonic along a line, so the reversed and empty checks of #652 give the
same answer on raw and converted coordinates.

## Lombok's synthesized definitions

scip-java gives each member that Lombok generates a definition occurrence. The member's
name doesn't appear in the source, so scip-java's text search fails. scip-java then falls
back to Lombok's position for the member (the end of its field or generating annotation)
and spans the name's length from there, across line ends. When that span runs past the end
of the source (for example, a getter of the last field of a class), its end column is
outside its line.

A `scip-java` definition occurrence is **skipped on its own** when all of these hold:

- its symbol is described in the same document by symbol information whose signature has
  a line that is exactly `@SuppressWarnings("all")` (the annotation Lombok puts on every
  member it generates);
- that symbol is a member of a type that the same document defines;
- its converted primary range starts inside the source and ends past it: beyond the end of
  its line, or beyond the last line.

A skipped occurrence is still fully validated: structure, roles, its start and its
enclosing range. Only its primary range's end is not checked against the source. It
authors no claim. The member's symbol information and relationships, and every other
occurrence of the document, are admitted as without it. Every other out-of-bounds,
negative or non-boundary position still rejects the artifact typed and atomically, as #652
requires. That includes an overrunning range without the marker, a reference, a member of
a type the document doesn't define, a range that starts outside the source, and any range
of another producer.

A synthesized range that ends inside the source is not detected here. It is admitted as
captured, like any other range. Anchoring Lombok members is [#1749](https://github.com/SquashMerge/trellis/issues/1749)'s scope.

## Reporting

A document with at least one skipped occurrence is admitted under a fourth per-document
cap. Its coverage diagnostic is `synthesized_range_skipped`, its stored `capped` code is 4,
and it is not excluded: it keeps all its other claims. Its coverage tuple is `partial` with
`reasons.capped = true` and the observed roles its kept facts author. The coverage-reasons
rule that `occurrence_cap_exceeded`, `document_cap_exceeded` and `invalid_range` need
`capped` and no gap count applies to it too.

Among the caps it has the lowest precedence. A document also over the occurrence cap, or
excluded under `document_cap_exceeded` or `invalid_range`, reports that cap instead, and
the occurrence is still skipped rather than rejecting the artifact. The diagnostic
precedence of `.diagnostic` becomes: `unsupported_native_gap`, then `occurrence_cap_exceeded`,
`document_cap_exceeded`, `invalid_range` or `synthesized_range_skipped`, then
`unmeasurable_internal_target`.

Which occurrences are skipped is a function of the authenticated artifact bytes and source
alone, so staging, the in-memory join and stored-original rejoin agree. In a document over
a per-document cap, the decoder finds the Lombok candidates in one more walk of the wire
document. That walk keeps only the type definitions and the marked symbols. For a unit that
holds Lombok's marker, everything held at once is charged to the batch live budget
(`unit_expansion_bytes`) from the capped walks' first parse on, the invalid-range prepass
included: the unit's bytes, the strings kept so far, and each entry's generated parse, which
must fit what remains before it is parsed. The candidates stay charged, with the unit,
through the document's validation walk. A unit without the marker keeps the per-entry bound
alone. Over the budget, the batch fails typed (`limit_exceeded: unit expansion`),
like the other unit-expansion bounds.
The opt-in `TRELLIS_INDEX_DIAGNOSTICS=1` stderr names each such document, its number of
skipped occurrences and the first one's ordinal among the document's occurrences in the
artifact. For a capped document it reports them as the decoder walks the uncut document. The request row and its closed-set reason (#445)
are unchanged. The index schema goes to version 57, because `semantic_raw_documents.capped`
now admits 4. As derived state, an older index is recreated.
