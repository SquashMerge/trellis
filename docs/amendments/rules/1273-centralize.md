# Amendment (#1273): `[[centralize]]` and endpoint destinations

- **Issue:** [#1273](https://github.com/SquashMerge/trellis/issues/1273)
- **Owner ruling:** more than one source using the same resource is a deviation; `owner` is `file`, `module` or `layer` (default `layer`); `access` is `any` or `write` (default `any`); endpoints come first, tables and files in 0.4 (owner request 2026-11-20). On 2026-12-03 the owner approved all nine recommendations of the #1273 design: one instance per rule, source file and endpoint; a wrapper call with a literal path is a site in the caller's file; flagged test calls are kept only when a resource rule exists; no exceptions for centralize in v1; an unmatched readable path is `unknown`; `TRACE` is a read; `module` is the nearest directory; endpoint selectors match method and template exactly; an `owners` count (recorded on [#1273](https://github.com/SquashMerge/trellis/issues/1273))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1273 rulings (all nine design-note recommendations), with the review-driven scoped-diff guards, access-only endpoint coverage and TRACE handling confirmed by the reviewer.
- **Amends:** [Roles and constraints](../../rules.md#roles-and-constraints), [Production and test evidence](../../rules.md#production-and-test-evidence), [Reviewed exceptions, not count baselines](../../rules.md#reviewed-exceptions-not-count-baselines), [CLI JSON](../../rules.md#cli-json), [Work bounds and located failures](../../rules.md#work-bounds-and-located-failures), [Public JSON payloads](../../rules.md#public-json-payloads), [Check and explain data](../../rules.md#check-and-explain-data), [Amendment (#1266): access rules](1266-access-rules.md#amendment-1266-access-rules), [Ratchet](1266-access-rules.md#ratchet), [Identity](1373-rules-diff.md#identity), [Classification](1373-rules-diff.md#classification)

A resource, such as an API endpoint, should have one owner. `[[centralize]]` makes every
resource that two or more production owners use a deviation, and an access rule may select
a resource as its destination. The first resource kind is the **endpoint**.

## The key

`centralize` is a thirteenth optional top-level key: an array of at most 1,024 tables with
closed keys. It is parsed after `[[access_rules]]` and before `[[exceptions]]`.

```toml
[[centralize]]
id = "one-owner-per-endpoint"
resources = ["endpoint"]   # later: "table" (#1276), "file" (#1275)
owner = "layer"            # "file" | "module" | "layer"; default "layer"
access = "any"             # "any" | "write"; default "any"
reason = "..."             # optional, documentation only
```

Each failure is a located `invalid_rules` error:

| Failure | Kind |
| --- | --- |
| `id` blank, starting with `$`, or the ID of any `[[rules]]`, `[[access_rules]]` or `[[centralize]]` entry | `reference` |
| `resources` missing, not an array, empty, or holding a non-string | `schema` |
| A `resources` entry other than `"endpoint"`, `"table"` and `"file"` included | `selector` ("unknown resource kind") |
| `owner` or `access` not one of its listed values; a blank `reason`; an unknown key | `schema` |
| More than 1,024 tables | `too_large` |
| An `[[exceptions]]` entry that names a centralize rule | `reference` ("centralize rules take no exceptions") |

A repeated `resources` entry deduplicates. `owner = "layer"` with no layers is valid: every
production file is then its own owner.

**Endpoint access selector.** `[[access_rules]] select` takes a fourth form,
`{ resource = "endpoint", path_template = "/api/items/{id}", method = "GET" }`. `method`
is optional and one of `GET`, `POST`, `PUT`, `DELETE`, `PATCH`, `HEAD`, `OPTIONS` and
`ANY`. `path_template` is a rooted literal with no query or fragment. Both match the route
identity exactly, byte for byte, with no globs; a selector without `method` matches the
template under every route method. A bad shape, another kind, keys of another form, or
`within` beside it, is a `selector` error.

## Endpoints

- **Identity.** An endpoint is the matched server route's `(method, pathTemplate)`, exactly
  as a `trellis_endpoints` row has it: `GET /api/items/{id}`, or `ANY /x` for a route that
  answers every method. One route is one resource, whichever method a client calls it
  with. A call whose route is ambiguous is not matched, so two servers that declare the
  same route never merge.
- **Sites.** A site is a client call of any family (#788 JavaScript and TypeScript, #858
  Rust, #856 Python, #857 Java) whose route is matched (`exact`, `template` or
  `wrapperInferred`). Server routes are never sites.
- **Wrappers.** A built-in or configured wrapper call with a literal path is a site in the
  file where it is written. `wrapperInferred` means the path was joined with a prefix or base
  URL, never that the site moved to the wrapper's definition. A project centralizes an
  endpoint by keeping the literal path in one module; a wrapper's own `fetch` is not a call.
- **Unresolved calls.** A call whose method or path cannot be read, or whose readable path
  matches no route in the checkout, has no resource. It is `unknown` and never an owner.
  Matching is by name and path: an absolute URL maps by its path alone.

## Owners

Owners are counted per resource across the whole checkout: `paths`, MCP `paths` and `app`
narrow only the reported instances.

| `owner` | A production file's owner |
| --- | --- |
| `file` | The file. |
| `module` | The directory that holds the file. A Rust `x.rs` beside a directory `x/` that holds indexed Rust files belongs to `x/`; `mod.rs`, `lib.rs`, `__init__.py` and `index.*` belong to their own directory. Java uses the directory, not the `package` line. |
| `layer` | The file's layer. A production file in no layer is its own owner, never merged with another file. Hidden layers and `production = false` layers ([#1268](1268-non-production-layers.md), whose option A keeps file roles) are ordinary layers. |

Owners count across apps: a web client and a CLI client of one route are two owners under
`layer`.

**Write access.** Under `access = "write"`, a site counts only when its own call's method is a
write: anything but `GET`, `HEAD`, `OPTIONS` and `TRACE`. A written `TRACE` is read as a method
by every client extractor that reads written methods, so it is a known read; no route
matches it. Only files with a counted write site
are owners and have instances. Reads are never judged, so many `GET` callers and one `POST`
caller conform.

## Instances

Each `[[centralize]]` rule has **one instance per production source file and endpoint** that
the file has a counted site of. `owners` is the endpoint's number of distinct production
owners, and the instance `deviates` when it is 2 or more, and `conforms` otherwise.

- `target` is the file's module, `destination` the endpoint
  `{kind:"endpoint",method,pathTemplate}`, and `sourceLayer` the file's layer.
- `destinationLayer` is null, `constraints` and `unresolved` are empty, `excepted` is false
  and there is no `kindCounts`. `referenceCount` is the file's counted sites.
- Each site is one `call` evidence item at the call, in site order, at most 50: its
  `document`, the module's `revisionId` and `provenanceId`, `range`, `lines`, `callId`,
  `syntaxId` (the caller's, or null), `caller`, `callerReason`, `relationKind:"call"`, and
  `request:{method,pathTemplate,confidence}` as the client wrote it (`{}` marks a
  substitution, and `confidence` is `unresolved` for a call with no route).

**Unknown rows.** Each production source file with calls that have no resource has one
`unknown` instance per centralize rule: `destination` null, `referenceCount` its unresolved
calls, its evidence those calls, and `unresolved` `endpoint_unreadable` (the method or path
cannot be read) and/or `endpoint_unmatched` (no route, or a tie). Under `access = "write"`,
an unresolved call whose method is readable and is a read is left out: it could never
count. These rows add to the unknown counts as a `$layers` unknown row does.

**Test sites.** A test site's instance is in `testOnly` with the reason `test_only`, and it
never counts or fails the check. Its status is hypothetical: it deviates when the
production owners and its own number two or more. A site is test under the #788
classification (a test file or a test declaration, Decision 0011), except that a Rust site
gated only by `#[cfg(feature = "test-support")]` is test only when
[`test_features`](../../rules.md#amendment-988-test-features) names `test-support`. Unresolved
test calls make a `testOnly` unknown row.

Centralize instances are reported beside `$layers`, `$external` and the access rules; no
rule overrides another. HTTP calls are not reference edges, so `$layers` never sees them.
Per-app counts place an instance under its source's app.

**Endpoint access-rule instances.** An access rule that selects an endpoint has one instance
per source file and selected endpoint that the file has a production site of, with the
fields above (without `owners`). It deviates when the source is outside `allow_only_from` or
inside `forbid_from`. Test sites make `testOnly` rows. Unresolved calls are not instances:
the access rules' one limitation adds "N unresolved endpoint calls" from the selected
sources, and only when an access rule selects an endpoint. The CLI's check JSON then also
gives each selected source's unresolved production calls as
`unresolvedEndpointCalls:[{target,calls}]`, in source order, whose sum is that count; the MCP
tools leave the field out. The rules diff and the ratchet read these calls as their source's
unknown evidence, with or without a `[[centralize]]` rule.

**Exceptions.** Centralize rules take no exceptions in v1. An access-rule instance with an
endpoint destination takes none either; the `{language,path}` form cannot name one.

## Work

Resource evaluation is charged to the rules allowance (`min(50M, 5M + 10k·N + 256·K)`):
one unit for each client call and centralize rule, one for each client call and endpoint
selector, one for each file's owner in each owner mode in use, and the layer patterns of
each file it assigns. Over the allowance, the read fails with the typed
`bounded_work: centralize resource budget`, never a partial result. The interfaces are
extracted under their existing bound. A rules file with neither a centralize rule nor an
endpoint selector extracts and evaluates exactly as before.

## Rules diff and ratchet

**Diff identity.** A resource instance is identified by its rule, source
`{language,path}` and its endpoint destination, which is portable as it is
(`PortableDestination` gains the endpoint variant). An unknown row, which has no destination, is identified by its rule, source and file-module
SID, as a declaration-rule instance is; it never deviates.

**Diff classification.** A resource change is `new` or `fixed` only when the other side's
evidence is as good for its source **and for every co-owner**: each file with a counted site
of that endpoint under that rule on the side that has the instance. The guards are
checkout-wide: when either side's rules file has a resource rule, a diff scoped by `paths` or
`app` reports only the changes of its sources, but each side's co-owners, unknown evidence and
partial files come from that side's unscoped check. Without a resource rule a scoped diff
evaluates its sources only, as before. A source's unknown evidence includes its `unresolvedEndpointCalls`, so an endpoint
access-rule deviation whose call became unreadable or lost its route is `unconfirmed` with
`unknownRise`, never `fixed`. `partialFile` applies
when one of them is partial on the other side, and `unknownRise` when one of them has more
first-party unknown references there, the rule's own unknown rows included. So a partner
whose call became unresolved, or a route that went away, cannot make a deviation look fixed.
`semanticEvidence` never applies: resource sites are syntax only. Resource changes are not
definite the way `$unassigned` changes are.

**Ratchet.** `tools/rules-ratchet.py` keys an endpoint pair by its rule, source path and
`{"kind","method","pathTemplate"}` with sorted keys; record schema 8 is unchanged. Resource
pairs are counted, and unknown rows add to the unknown counts as today. A recorded resource
pair `(rule, A, R)` that falls is lost coverage when A's unknown references rose, or when
those of the source of any other recorded pair `(rule, ·, R)` rose: a deviation is shared,
so its partner is recorded too. A source's unknown references there include its
`unresolvedEndpointCalls`, which no total counts, so an access-only endpoint pair that falls
as its call becomes unresolved is lost coverage too.
