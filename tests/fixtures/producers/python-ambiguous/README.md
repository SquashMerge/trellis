# Python call-target regression

`calls.py` is copied into an isolated checkout by
`producer_e2e_resident_pyrefly::pyrefly_ambiguous_calls_are_admitted_in_batch_and_delta`.
The strict variant requires the pinned Pyrefly CLI and resident driver; it must
not be counted as successful producer validation if it skips.

Source expectations (semantic declarations, not exhaustive runtime dispatch):

| Site | Source-proven target(s) | Reason |
| --- | --- | --- |
| union | `Left.method`, `Right.method` | Neither disjoint receiver type is narrowed. |
| overload | `overloaded` | One callable identity; overload signatures are not distinct runtime callables. The integer signature applies. |
| protocol | `Runner.method` | The protocol declares the statically selected member. Its implementations are runtime dispatch, not competing declaration bindings. |
| reassigned | `second` | The unconditional second assignment replaces `first` before the call. |
| dynamic | `first`, `second` | An unconstrained Boolean selects either callable. |
| edited, original | `first` | Unconditional assignment. |
| edited, changed | `first`, `second` | The test replaces the assignment with a Boolean conditional. |

Under the call-binding contract, genuinely ambiguous sites may have no admitted
binding, an unresolved binding with no declared target/candidates, or an
ambiguous binding retaining both targets. They must never resolve to one
alternative. A uniquely justified declaration target is not a claim about an
exhaustive runtime implementation set.

The regression reads the current revision's selected `semantic_coverage`
payload and its `semantic_call_bindings`/`semantic_call_candidates`, identifying
each site by its exact callee byte range. The overload is also a positive
control that the admitted-binding query finds evidence. The test checks
candidate completeness and excludes unsupported candidates. It runs a real
batch import, warms a resident full emission, changes the edited site's target
ambiguity, requires a resident delta import, and compares the admitted bindings
with a fresh CLI batch import of those same changed bytes.
