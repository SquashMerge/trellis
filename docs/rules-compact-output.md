# Compact rules evidence

Full JSON remains the default. Pass `compact:true` to MCP `trellis_rules_check`
or `trellis_rules_explain`, or use CLI `trellis rules check --format compact`.
Omitted and false compact inputs preserve full output and share its cached evaluation.
CLI explain is not introduced here. Rules diff and rules_for are unchanged because
neither carries RuleEvidence.

Compact entries retain document, range, kind, caller name and stableLookupKey,
callerReason, lines, relationKind, spelling, target navigation, targetReason,
request, freshness, historicalFreshness and semanticBoundary. Manifest evidence
retains sourceSetId, language, path, importRoot, section, key, versionConstraint,
catalog and entry. Fields absent or null remain so, except owner is omitted when
caller is non-null, and caller.document is omitted when equal to entry.document.
Nested navigation syntaxId and all proof fields (revision/provenance IDs, basis,
basisRef, derivedFrom, projection, hashes and call IDs) are dropped.

MCP projects before basis interning and byte fitting: compact pages can fit more
instances and have different offsets. Membership, ordering, status filtering,
counts and omittedEvidence are unchanged across concatenated pages. semanticBases
is empty because no compact entry refers to it. Copy compact nextCall hints to
retain compact mode. Re-fetch without compact at the same pin to recover proofs;
page boundaries may differ. No fixed entries-per-page guarantee is made.

See [proposed contract amendment](amendments/mcp-readonly-pilot-contract/991-compact-rules-evidence.md).
