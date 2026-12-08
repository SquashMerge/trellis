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
| rebound | `first` | The module's last line rebinds `later` to `first`, and nothing calls `rebound_site` before it runs, so the call reaches `first`, never the `def later`. |
| edited, before | `first` | An unconditional assignment. |
| edited, after | `first`, `second` | The test's edit makes it a Boolean conditional (the delta). |

The test names each target by its exact native declaration, `kind Owner.name@line`:
`function first@26`, `function Left.method@5`, `variable dynamic_site.target@53`. It derives
these from `calls.py`, so the identities follow the fixture.

Every site may have no admitted binding or an `unresolved` one. A site with one possible target
may be `resolved` to exactly that declaration: `direct` for a function, `dynamic` for a method.
A site with more than one may instead be `ambiguous` with every possible target as a candidate
and no other. It must never be `resolved` to one of them, except at a known-limit site below.
A call made through a local (`target()`) may be bound, `unknown`, to that local's declaration
at its first assignment in the site's own function, and to nothing else: a boundary that names
the variable and claims no function (owner ruling 2026-11-13, #977).

## Known limit

`union`, `inferred` and `rebound` are the test's `KNOWN_LIMIT` list (owner ruling 2026-12-08:
a documented limit, reported upstream as
[pyrefly-org/pyrefly#5925](https://github.com/pyrefly-org/pyrefly/issues/5925); see
[known limitations](../../../../docs/known-limitations.md#python-calls-with-more-than-one-target)).
Pyrefly's SCIP index gives each of these callee occurrences exactly one symbol:
`Left#method().` for `union` and `inferred`, and `later().` (the `def later`) for `rebound`.
Trellis drops nothing; there is no second symbol to import. So each is admitted as a single
`resolved` binding: `function Left.method@5` (`dynamic`) and `function later@62` (`direct`).

At a known-limit site the test accepts exactly one `resolved` binding to the limit's targets:
`Left.method` or `Right.method`, `dynamic`, for the union sites, and the `def later`, `direct`,
for `rebound`. Anything else must pass the rule above, and every other site keeps that rule, so
a newly wrongly resolved site fails the test.

A known-limit site is correct when it has bindings, all of them pass the rule above, and none is
`unresolved` or an `unknown` boundary: `ambiguous` over `Left.method` and `Right.method` for the
union sites, and resolved to `first`, `direct`, for `rebound`. The list is shared by batch and
delta mode, so after every assertion has passed the test prints
`KNOWN-LIMIT-CORRECT <site>: correct in batch and delta; trim it from KNOWN_LIMIT` only when
the site is correct in both; remove it from the list then. When it is correct in one mode only,
it prints `KNOWN-LIMIT-SPLIT <site>: <batch state> in batch, <delta state> in delta; keep it in
KNOWN_LIMIT`, with no trim advice.

The oracle has its own tests over JSON, with no producer: the observed bindings, and mutations
of them that must fail (a local of another function, an `unknown` binding to the `def later`, a
wrong dispatch, a second binding) or retire a site (`first` for `rebound`, both methods for a
union site), and the notices: a split one when one mode alone is correct, the trim one when
both are.

The test adds an unrelated `other.py`, so that the edit to `calls.py` alone is a resident delta
rather than a full emission of every document.
