# Python calls with more than one possible target (#1559)

`calls.py` is the fixture of
`producer_e2e_resident_pyrefly::pyrefly_admits_no_ambiguous_call_as_resolved_beyond_the_known_limit`.
The test copies it into an isolated checkout, imports it with the pinned Pyrefly CLI (batch),
then with the resident driver (a full emission, then a delta after an edit), and reads the
admitted call bindings of each `# site:` call. It skips with `SKIP producer_unavailable` when
the driver (`TRELLIS_PYREFLY_DRIVER_BIN`) or `pyrefly` is missing; its strict `#[ignore]`
variant fails instead, and a skip is not producer validation.

What each site's source proves (declarations, not an exhaustive set of runtime bodies):

| Site | Possible target(s) | Why |
| --- | --- | --- |
| direct | `first` | The control: a plain call to a free function. It must resolve, `direct`. |
| union | `Left.method`, `Right.method` | The parameter's union type isn't narrowed. |
| inferred | `Left.method`, `Right.method` | The same union, inferred from a conditional. |
| narrowed | `Right.method` | `isinstance` narrows the union to `Right`. |
| overload | `overloaded` | One callable; its `@overload` signatures aren't separate runtime callables. |
| protocol | `Runner.method` | The protocol declares the member called. Its implementations are runtime dispatch (`dynamic`), not competing declarations. |
| reassigned | `second` | The local's second, unconditional assignment replaces `first`. |
| dynamic | `first`, `second` | A Boolean chooses the callable. |
| rebound | `first`, `later` | The module rebinds `later` to `first` after its `def`; which one the call reaches depends on when it runs. |
| edited, before | `first` | An unconditional assignment. |
| edited, after | `first`, `second` | The test's edit makes it a Boolean conditional (the delta). |

A site with more than one possible target may have no admitted binding, an `unresolved` one,
or an `ambiguous` one that carries every possible target as a candidate. It must never be
`resolved` to one of them, except at a known-limit site below. A resolved method target must
be `dynamic`, never `direct`. A call bound to the variable it calls (`target()` bound to its
`target` assignment) is allowed: its dispatch is `unknown`, a boundary that names the variable
and claims no function (owner ruling 2026-11-13, #977).

## Known limit

`union`, `inferred` and `rebound` are the test's `KNOWN_LIMIT` list (owner ruling 2026-12-08:
a documented limit, reported upstream; see
[known limitations](../../../../docs/known-limitations.md#python-calls-with-more-than-one-target)).
Pyrefly's SCIP index gives each of these callee occurrences exactly one symbol, one of the
possible targets: `Left#method().` for `union` and `inferred`, and `later().` for `rebound`.
Trellis drops nothing; there is no second symbol to import. So each is admitted as a single
`resolved` binding: `Left.method` (`dynamic`) and `later` (`direct`).

At a known-limit site the test accepts either a correct binding, as above, or exactly one
`resolved` binding to one of the site's possible targets, with a method still `dynamic`.
Anything else fails, and every other site keeps the strict rule, so a newly wrongly resolved
site fails the test. When a known-limit site becomes correct in batch or delta mode, the test
prints `KNOWN-LIMIT-CORRECT <mode>: <site> ...`; remove it from the list then.

The test adds an unrelated `other.py`, so that the edit to `calls.py` alone is a resident delta
rather than a full emission of every document.
