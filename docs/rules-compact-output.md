# Compact rules evidence

Full JSON evidence remains the default. To omit per-entry proofs:

- MCP: pass `"compact": true` to `trellis_rules_check` or `trellis_rules_explain`.
  Omitting it or passing `false` keeps full evidence.
- CLI: use `trellis rules check --format compact` or
  `trellis rules explain --rule RULE --target 'IDENTITY_JSON' --format compact`.
  Copy the target identity and, when present, `--destination 'DESTINATION_JSON'`
  from a check instance. Explain accepts `--limit 1..50` (default 5) and `--pin`.
  `--format json` is the default full output for both commands.

Compact evidence retains document identity, byte ranges, available source line
spans, caller names and stable lookup keys, spelling, relation kind, target
display keys and locations, requests, and freshness indicators. Optional fields
remain absent or null as in full output; declarations need not have line spans.
Manifest evidence retains its path, section and dependency key.

Revision IDs, provenance IDs, semantic bases/references, fact digests, hashes,
binding projections and syntax/call IDs are omitted from individual entries.
The result's non-evidence metadata (including its pin and shared semantic basis
table) stays unchanged. Constraint and test-only evidence use the same projection.

This is presentation only: evaluation, persisted evidence, ordering, sampling,
omission counts and tool pagination remain unchanged. Pages are selected using
full evidence sizes; compact output does not promise a fixed number of entries
per page.
