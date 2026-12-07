# Amendment (#1266): access rules

- **Issue:** [#1266](https://github.com/SquashMerge/trellis/issues/1266)
- **Owner ruling:** F2 becomes `[[access_rules]]`: `select` names external identities (including `npm_scope`) or native destination layers; sources use `allow_only_from` / `forbid_from` as layer names or path globs; each observed production edge into a selected destination is one instance, deviating when its source isn't allowed; no order, so it is app-independent; an unproved destination stays unknown, test sites go to `testOnly`; the `$` prefix is reserved for its IDs (owner rulings 2026-11-20, items 2 and 7, on the Combine rules-language request). On 2026-12-01 the owner ruled: plain-string sources; one counted limitation for what is not judged; apps deferred; the ratchet change inside this issue; calls within a layer can be forbidden, with calls to inherited members exempt and not judged when inheritance can't be proved; the file is the unit; file-pair exceptions are allowed; functions passed as values are not calls (recorded on [#1266](https://github.com/SquashMerge/trellis/issues/1266))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1266 rulings (2026-11-20 items 2 and 7; 2026-12-01 on design revs. 1–2, including Rust inheritance exemptions).
- **Amends:** [Roles and constraints](../../rules.md#roles-and-constraints), [External package policy](../../rules.md#external-package-policy), [Reviewed exceptions, not count baselines](../../rules.md#reviewed-exceptions-not-count-baselines), [Check and explain data](../../rules.md#check-and-explain-data), [Identity](1373-rules-diff.md#identity)

`access_rules` is a twelfth optional top-level key: an array of at most 1,024 tables. It
says which sources may use an external package or the modules of a layer, and whether the
files of a layer may call each other.

```toml
[[access_rules]]
id = "db-only-from-storage"
select = [{ layer = "dblib" }]
allow_only_from = ["storage"]
reason = "Only the storage layer talks to the database library."

[[access_rules]]
id = "listeners-do-not-call-listeners"
select = [{ layer = "event-listeners" }]
within = "forbid_calls"

[[access_rules]]
id = "tauri-only-in-ipc"
select = [
  { language = "typescript", npm_scope = "@tauri-apps", stdlib = false },
  { language = "javascript", npm_scope = "@tauri-apps", stdlib = false },
]
allow_only_from = ["ipc", "app/web/src/ipc/**"]
```

| Key | Rule |
| --- | --- |
| `id` | Required. Nonblank, not starting with `$` (#1263), and unique across every `[[rules]]` and `[[access_rules]]` ID. |
| `select` | Required, nonempty. Each entry has exactly one of `package`, `npm_scope` and `layer`. `{language,package,stdlib}` is an external selector as in `[external_policy]`. `{language,npm_scope,stdlib}` matches every proved package of one npm scope: `npm_scope` is `@` and a scope name with no `/`, `language` is `javascript` or `typescript`, and `stdlib` is `false`. `{layer}` names an existing layer with `paths` and selects the native modules assigned to it, not its `external` packages. Repeats deduplicate. |
| `allow_only_from` / `forbid_from` | At most one, nonempty. An entry containing `/`, `*` or `?` is a source path glob ([Path patterns](../../rules.md#path-patterns)); any other entry names an existing layer, which must not be one the rule selects. |
| `within` | Optional, only when every `select` entry is `{layer}`. The one value is `"forbid_calls"`. |
| `reason` | Optional, nonblank. Documentation only; it is not echoed in results. |

*Amended by [#1270: module and item paths in access rules](1270-path-selectors.md): a Rust `{language,package,stdlib}` selector may add `path`, a module or item inside the package; an edge into a package a rule selects only by path is an instance through its sites under the paths alone, and `unknown` when it has only sites that may or may not lie under them.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](1273-centralize.md): `select` takes a fourth form, `{resource = "endpoint", path_template, method?}`.*

A rule has a mode, `within`, or both. `npm_scope` and `layer` are not accepted in
`[external_policy] deny` or a layer's `external`. Every violation is a located
`invalid_rules` error: unknown layers and IDs, and a mode that lists a selected layer, are
`reference`; selector shapes, including `within` beside a non-layer selector, are
`selector`; globs are `glob`; collections over their bounds are `too_large`; and the rest
are `schema`. Access rules are parsed after `[[rules]]` and before `[[exceptions]]`.
*Amended by [#1269: the Rust dependency-declaration policy](1269-dependency-declarations.md): `declare_only_in` is a third mode, whose instances are the selected Rust packages' Cargo declarations by workspace members.*

**Instances between layers.** Each observed reference edge whose destination a rule selects,
and whose source is not in the destination's own layer, is one instance of the rule.
`target` is the source module and `destination` the module or external package, with the
pair's evidence, `referenceCount`, `kindCounts` and layer fields, as for `$layers`. A source
is allowed when its assigned layer is listed or its path matches a listed glob. The instance
`deviates` when the source is outside `allow_only_from` or inside `forbid_from`, and
`conforms` otherwise. A source with no layer is outside every listed layer. A package
matches only a proved identity, never a specifier's spelling. Without a mode, edges between
layers aren't judged.

**Calls within a layer.** With `within = "forbid_calls"`, an edge between two different
files of the same selected layer is one instance when it has at least one judged call. It
`deviates`. Its `referenceCount` and `kindCounts.call` count only its judged calls (the
other `kindCounts` are 0), and its evidence is those call sites, in site order: the first
judged calls of the pair, whatever calls that are not judged come before them, so a
deviation always has its witness and `omittedEvidence` stays exact. In a rule
that selects several layers, an edge within one of them is judged by `within`, and an edge
between two of them by the mode.

A call is a `call` site under [#785 R1](../../rules.md#classified-reference-evidence-785).
Imports (`require()` and `import()` included), type sites, base clauses, and functions or
methods passed as values are never calls. Calls within one file make no edge and never
count. Each call is judged, exempt, or not judged:

- **Judged:** the caller is not inside a type, so it is a free function. Or the call's bound
  target is not a member of a type. Or it is a member of a type outside the caller's
  supertype closure, and that closure is completely proved.
- **Exempt (inherited):** the call's bound target is a member of a type in the caller's
  supertype closure. The closure is the caller's enclosing type, the type itself included,
  and every type it extends or implements, directly or transitively. A type's own members
  in another file, such as a Rust `impl X` split across files, are therefore exempt.
  - For Java, JavaScript, TypeScript and Python these are the selected producer's
    `extends`/`implements` relationships.
  - For Rust they are the trait of every `impl Trait for X`, and the supertraits of each such
    trait (its bounds, and the bounds of each `where Self: ...` predicate), proved by the
    producer's bindings of the impl and trait headers. An impl, trait or inherent, counts only when it
    provably covers every instantiation of its self type: the type declares no generic
    parameter and the impl names none (`impl T for X`), or the impl names every one of them
    as distinct, unbounded parameters of its own, with no where clause
    (`impl<A> T for X<A>`). `impl T for X<u8>`, a bounded parameter, a where clause, or a
    bare `X` whose declaration has a defaulted parameter (`struct X<T = u8>`) cover only some
    instantiations: such a trait impl leaves X's closure incomplete, and the members and
    callers of such an inherent impl belong to no proved type. Only a call whose class
    depends on that owner type is affected: a call from such a method to another type's
    member, or from a method of a type to such a member, is not judged, and never exempt
    as the caller's own type's. A call from such a method to a target that is not a
    member of a type, and a call from a free function, are judged as before.
  - A Rust trait's default or declared method is a member of the trait. A method of
    `impl T for Y` is a member of `Y`.
- **Not judged:** the caller is inside a type, and either the call has no bound internal
  target, or the closure is incomplete: a type in it has a base clause with no relationship
  or binding, or its document has no current selected producer evidence, or a Rust trait
  has a where predicate on a type that only mentions `Self` (such as `Box<Self>`). A Rust
  trait that
  some impl implements for a type no binding proves (such as a blanket `impl<T> Trait for
  T`) may be inherited by any type, so a call to its members is not judged unless the
  caller's closure holds it. A caller inside a Java anonymous class body, whose type no
  declaration records, is inside a type whose closure is unknown.

Fresh and `possiblyStale` evidence counts and keeps its label (#936). Stale evidence is left
out, so a call that depended on it is not judged. A call that is not judged is never a
deviation.

**Unknown and test sites.** An unresolved reference has no proved destination and is no
access-rule instance: it stays the `$layers` unknown instance. When any access rule exists,
one limitation gives the number of unresolved production references from the selected
sources, and the number of production calls a `within` rule did not judge. Test-only edges
are reported in `testOnly` with `test_only` and never fail the check.

Access rules use no order, so they judge edges within one app and across apps. The
[#783](../../rules.md#amendment-783-apps-and-per-app-layers) direction table governs
`$layers` only: a cross-app pair stays `unknown` with `cross_app` there (or follows
`may_use`), and the access rule is the explicit policy beside it. Access-rule instances
are reported in addition to `$layers` and `$external`; no rule overrides another.
Per-app counts place an instance under its source's app.

<a id="exceptions"></a>
*Amended by [#1569: a nested app's own rules file](1569-nested-rules-files.md): an exception for a pair that leaves the rule-owning file's root is written in the root rules file. (Proposed.)*

**Exceptions.** An `[[exceptions]]` entry may name an access-rule ID with the `$layers`
portable form: `target` and `destination` are each exactly `{language,path}`, under the same
single-source-set rule, and it matches that rule's instance for that file pair. An
access-rule instance with an external package destination takes no exception; narrow the
rule's sources instead.

**Explain.** `trellis_rules_explain` and `trellis rules check` filter and report access-rule
instances like any other; explain takes the instance's `destination`
([MCP amendment](../mcp-readonly-pilot-contract/1266-access-rule-destinations.md)).
The `rules:v2` shape is unchanged.

**Rules diff identity.** A rules-diff identity of an access-rule instance is its rule,
source `{language,path}` and portable destination, as for `$layers`
([#1373](1373-rules-diff.md#identity)): any instance with a destination is a pair.

<a id="ratchet"></a>
**Ratchet.** `tools/rules-ratchet.py` records every deviating or excepted pair of a rule
other than `$layers` apart from the `$layers` pairs, keyed by its rule, its source path and
its destination as JSON, so no two pairs share an identity. It counts an access-rule
instance with an external package destination; `$external` rows stay uncounted.
*Amended by [#1475: the ratchet counts calls not judged](1475-ratchet-unjudged-calls.md): a pair whose count fell while its source's calls not judged by a `within` rule rose is lost coverage.*
*Amended by [#1267: `unassigned = "forbid"` makes unassigned production files deviations](1267-unassigned-forbid.md): a `$unassigned` instance is a rule pair with the destination `null` and no references.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](1273-centralize.md): an endpoint pair is keyed by `{kind,method,pathTemplate}`, and it also loses coverage through a rise from its partner's source.*
*Amended by [#1269: the Rust dependency-declaration policy](1269-dependency-declarations.md): declaration instances, `$declarations` ones included, are counted with their package and 0 references, and one lost with its manifest's proof is lost coverage.*
