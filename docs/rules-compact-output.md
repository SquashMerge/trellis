# Compact rules evidence

`trellis rules check --format compact` prints each rule's evidence in short form. Full JSON
(`--format json`) keeps every field. Membership, order and counts are the same in both.
`trellis rules diff` and `trellis rules for` have no compact format, because they carry no such
evidence.

Over MCP, `trellis_explore` gives compact answers by default; ask for the rest with
`detail:"full"`. Its rows have their own short form
([Explore's compact answers](amendments/mcp-readonly-pilot-contract/1852-short-compact-answers.md)).

Compact entries retain document, range, kind, caller name and stableLookupKey,
callerReason, lines, relationKind, spelling, target navigation, targetReason,
request, freshness, historicalFreshness and semanticBoundary. Manifest evidence
retains sourceSetId, language, path, importRoot, section, key, versionConstraint,
catalog and entry. Fields absent or null remain so, except owner is omitted when
caller is non-null, and caller.document is omitted when equal to entry.document.
Nested navigation syntaxId and all proof fields (revision/provenance IDs, basis,
basisRef, derivedFrom, projection, hashes and call IDs) are dropped.

The contract: [#991](amendments/mcp-readonly-pilot-contract/991-compact-rules-evidence.md).
