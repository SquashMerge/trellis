# Semantic evidence and graph-answer contract, v1

> **Amending this contract:** a new amendment goes in its own file under [`docs/amendments/`](../amendments/README.md), linked from the rule it changes (#1388). Amendments made before #1388 stay where they are.

**Status:** prospective, review-complete contract for ratification. It is not a deployed API, storage schema, or production-ID migration. **Proposed amendment:** [Decision 0003](decisions/0003-per-document-occurrence-ids.md) makes occurrence identity per document version and extraction context (`occ:v2`, the only occurrence form) and moves the "never crosses revisions" guarantee onto revision-scoped semantic validity.

> **Summary (not part of the contract).** Core contract for Trellis's static code facts, symbol identities, semantic imports, freshness, and call-graph answers.
> - Answers are pinned to one snapshot; older evidence shown while imports catch up is labelled, never fresh. No call graph claims runtime completeness.
> - A malformed producer artifact is rejected whole. Valid but incomplete evidence is published with gaps stated.
> - Later amendments apply; they are linked at the rule or written into the page.
> The rules below win.

**Contents**
- [Native-first publication and older-basis reads (#620)](#native-first-publication-and-older-basis-reads-620)
- [Shared semantic payloads (#680; Decision 0021)](#shared-semantic-payloads-680-decision-0021)
- [Conventions and shared types](#conventions-and-shared-types)
- [Identity and coverage](#identity-and-coverage)
- [#279 amendment: production measurement capabilities](#279-amendment-production-measurement-capabilities)
- [Basis and freshness](#basis-and-freshness)
- [Publication-time rejoin of captured SCIP evidence (#11A)](#publication-time-rejoin-of-captured-scip-evidence-11a)
- [Records and bindings](#records-and-bindings)
- [Measured anchor joins](#measured-anchor-joins)
- [#279 amendment: native identifier-site candidates](#279-amendment-native-identifier-site-candidates)
- [#519 amendment: Rust expression macros](#519-amendment-rust-expression-macros)
- [#1234 amendment: Rust enum variants and associated types](#1234-amendment-rust-enum-variants-and-associated-types)
- [TypeScript amendment (#683; Decision 0020)](#typescript-amendment-683-decision-0020)
- [Owner-ratified call and control owners (#801)](#owner-ratified-call-and-control-owners-801)
- [Interface evidence amendment (#788)](#interface-evidence-amendment-788)
- [Interface evidence amendment: JavaScript and TypeScript (#855)](#interface-evidence-amendment-javascript-and-typescript-855)
- [Interface evidence amendment: Rust actix-web and reqwest (#858)](#interface-evidence-amendment-rust-actix-web-and-reqwest-858)
- [Interface evidence amendment: Python (#856)](#interface-evidence-amendment-python-856)
- [Interface evidence amendment: Java (#857)](#interface-evidence-amendment-java-857)
- [Interface evidence amendment: Sequence hops (#853)](#interface-evidence-amendment-sequence-hops-853)
- [Owner-ratified native-v9 correction: Java varargs](#owner-ratified-native-v9-correction-java-varargs)
- [Lookup and reference roles](#lookup-and-reference-roles)
- [Dispatch](#dispatch)
- [Canonical bytes](#canonical-bytes)
- [Stable identifiers](#stable-identifiers)
- [Durable anchors](#durable-anchors)
- [Rooted graph answers](#rooted-graph-answers)
- [Artifact validity and failure disposition](#artifact-validity-and-failure-disposition)
- [Review checklist](#review-checklist)

This contract describes static evidence measured from one immutable source snapshot. It never claims an execution trace, runtime reachability, or a runtime-complete call graph. All fields are required. A `?` means the field is present and may be `null`; arrays are present and non-null. A v1 consumer rejects unknown fields.


## Native-first publication and older-basis reads (#620)

**Owner-approved 2026-11-03:** [ruling](https://github.com/SquashMerge/trellis/issues/620#issuecomment-6610642350). This section supersedes the requirement above that retained rejoin must finish inside the native publication transaction. It does not change explicit semantic-import completion, source admission, artifact authentication, final semantic validation or immutable pin requirements. The concrete projection rules are in the [design addendum](native-first-delete-design.md#addendum--approved-older-basis-projection-2026-11-03).

A native edit/startup/watcher publication atomically commits validated native N, captured bytes, native projections and a durable semantic-pending target with selected raw-input identities in `index.db`. That native commit can complete the native request, startup reconciliation and covered watcher acknowledgement. Semantic catch-up publishes S separately: exactly-targeted CAS of semantic rows, advanced `indexRevision` and target clearance in one transaction, retaining N’s native Revision and `indexGeneration`. An explicit semantic-import request still completes only after its semantic commit. No partial native publication or unvalidated producer result becomes readable.

During catch-up, unchanged documents **retain** evidence from the previous validated producer/document semantic pin P as an explicitly labelled older-basis projection. Their source document-version/extraction context and each recorded internal target/candidate/dispatch/type endpoint must remain eligible against N; changed documents and actual evidence dependents report `catchingUp`. Native extraction-context identity alone does not attest semantic toolchain/config/dependency inputs; compare the recorded relevant context of validated destination P against N separately. An original capture-to-P mismatch already present at P affects historical freshness, not pending eligibility; it must not hide otherwise unchanged P evidence. Do not invalidate unrelated documents merely because they share a language, source set or import. Opaque lookup dependency strings are not a validated symbol-resolution dependency inventory.

This is a read projection, not rejoined N evidence. Preserve P’s pin/native Revision, original target identities, producer/capture/proof basis and historical freshness. Its effective freshness is never `fresh`, including when the original P proof was fresh or admitted under #657’s exact-native grant. N source/native records retain N authority. Every independently returned semantic record, including nested/compact evidence, identifies its older basis. Rules, references, symbol/declaration lookup, incoming/outgoing graphs and sequence traversal stop at a changed/dependent endpoint, reporting a partial boundary or separately labelled native fallback. They never traverse an old target as current, re-resolve it by name against N, or infer current semantic absence from pending/historical evidence.

*Amended by [#2046: what `callers` says after an edit](../amendments/mcp-readonly-pilot-contract/2046-answers-after-an-edit.md).*

A validated per-document/producer pending selection authorizes intentional pending semantics; arbitrary missing required tuples remain typed corruption. Pending state is separate from a successful producer `Coverage` row, and does not manufacture `complete`, `partial` or `failed` evidence. Prior omitted/unsupported/failed/not-requested evidence keeps its recorded meaning. Current or retained N reads preserve their recorded pending/projection decisions; S does not mutate N. Retain P and captured/raw inputs while referenced. Newer native work replaces the single current target; semantic-only pin movement requires exact-head recheck without pretending it is native supersession.

**S copies unchanged documents (owner ruling 2026-11-04, [#669](https://github.com/SquashMerge/trellis/issues/669#issuecomment-6630713448)).** For a document whose older-basis projection is eligible at N (not pending under the rules above: same document version and context, no dependency on changed inputs; under Decision 0021 a changed dependency counts only when its dependency term differs at N, owner ruling 2026-11-09), S publishes P's validated semantic rows to the new revision directly, without re-staging its associations or re-running the witnessed per-row settlement. This extends the #261 trust of published rows from reads to publication. The copy re-keys only what the settlement derives from the destination: the native revision named by coverage, references, join anchors and internal targets that named P's revision, the rejoined provenance IDs, and provenance freshness under the settlement's rule (an eligible document is unchanged since capture, so its copied evidence is never `stale` and is `possiblyStale` whenever a basis input that rule 2 compares differs from N; since #1327 (owner ruling 2026-11-25) that is the producer-language manifest, not the captured revision identity or the source-set-wide manifest). A P tuple that omitted associations for an absent target is not copied, and neither is a document whose captured and current versions differ; both take the validated path, as changed and dependent documents do. Nor is a `failed` tuple an unavailable S published (diagnostic `selected raw capture unavailable: …`, [#826](https://github.com/SquashMerge/trellis/issues/826)), whether as a copy or, under Decision 0021, as a stored payload reused by input key: it records no producer evidence, so while the raw selection is retained the next S re-joins that producer through FULL, which also repairs a head such an S left. The completed S must still equal a from-scratch FULL. Corruption found while copying is the read path's typed integrity failure and schedules a re-index, as on read. *(Amended by [Decision 0021](decisions/0021-shared-semantic-payloads.md), #680; accepted design (owner, 2026-11-08); ratified on merge: S no longer copies these rows. It reuses the stored validated payload by input key and writes only a manifest row and its freshness; the fields listed here as re-keyed are projected at read instead. See [Shared semantic payloads](#shared-semantic-payloads-680).)*


Read projections use `SemanticProjection = {currentPin,semanticBasisPin,basisNativeRevisionId,semanticStatus:olderBasis|catchingUp|needsReimport}` with complete paired pins, and per-document status additionally names producer/language/path. A projected evidence wrapper carries the original evidence, projection, historical freshness and non-fresh effective freshness; the captured `Provenance` input/storage shape is unchanged. See the [closed read DTOs](../mcp-readonly-pilot-contract.md#closed-projection-dtos-620) for wire fields. Newly introduced P-to-N context changes invalidate the relevant recorded scope; a capture-to-P mismatch already present at validated P only affects historical freshness.


<a id="shared-semantic-payloads-680"></a>
## Shared semantic payloads (#680; Decision 0021)

**Status:** accepted design (owner, 2026-11-08); ratified on merge. [Decision 0021](decisions/0021-shared-semantic-payloads.md) records D1. This section gives the contract rules for D2–D7; storage, schema and GC are in [local topology T06](../local-topology.md#shared-semantic-payloads-680).

- **Payload and manifest.** A semantic payload is the validated, settled facts of one `(producer, document)` tuple, stored without revision-relative fields and never updated. A revision's coverage row for `(revision, producer, language, path)` is its manifest entry; it keeps `requested`, `selected`, `state` and `diagnostic` and names at most one payload (none for a `notRequested` or `omitted` row without facts). Only a revision's own manifest row makes a payload evidence of that revision.
- **Read projection.** Every read at revision r projects a payload through one shared function, which yields exactly what the #669 copy writes today: coverage, provenance and reference `revisionId`, `Target::Internal` revisions of symbols, references, call declared targets, candidates and possible dispatch and type relationships, and `join.anchor` revisions of declaration and call bindings are r's; rejoined provenance IDs and freshness follow the next two rules; a capture-bound call's `dispatch` is `unknown` while its target document differs from the capture (D1 as amended 2026-11-21, #1279). Every other field is already revision-neutral. Wire bytes are unchanged.
- **Rejoined provenance IDs (D2).** The payload stores a rejoined provenance's raw `derivedFrom` ID and kind. A read at r returns the destination ID derived from that raw ID, r's native revision and the kind, as publication derives it today. The destination native revision therefore stays in the ID, and the [publication-rejoin vectors](publication-rejoin-vectors-v1.md) are unchanged.
- **Freshness (D3).** Freshness is per revision. It is stored for each `(revision, tuple, basis)` by the publication that writes the manifest row, under the settlement's rule (the #669 rule above for an unchanged document; the [#650 re-admission exception](#retained-readmission-freshness-650) where it applies), and read from that row, never from the payload.
- **Reuse key (D4).** A publication reuses a payload only when the full input key matches: semantic producer ID, version and executable hash; the selected raw batch's descriptor digest and captured revision; the document's version; the sorted dependency terms of its recorded projection dependencies (presence, the read declaration status of each targeted syntax ID, and, for a payload with a symbol declared in the dependency (#863, owner ratified 2026-11-11), whether the dependency's content is unchanged since capture; owner ruling 2026-11-09; a call bound to a method of the dependency no longer enters it, D4 as amended 2026-11-21, #1279); and the join-inputs digest of the build's join code and limits (owner ruling 2026-11-09). Settlement reads only those inputs, so equal keys mean an equal settled tuple; under [Decision 0015](decisions/0015-native-hash-based-identity.md) a full-digest match is treated as equal. Reuse is limited to the selected raw batch. A fresh producer run's batch reuses nothing from an earlier batch; cross-batch reuse is deferred to its own owner decision. A miss stages and settles as today and writes a new payload. A changed dependency makes a document pending only when its dependency term differs at N (#680, owner ruling 2026-11-09); the #669 copy conditions are otherwise unchanged.
  *Amended by [#1416: reuse within a delta](../amendments/0021-shared-semantic-payloads/1416-delta-reuse.md): a delta's inherited documents reuse their base batch's payloads.*
  *Amended by [#1684: publish and reuse producer references and region proof together](../amendments/contract-v1/1684-producer-references-in-native-gaps.md#settlement-and-publication).*
- **Restored versions (D5).** A document whose version returns to one a retained payload was keyed by, for example an edit and its revert, reuses that payload like any other equal key.
- **Omitted associations (D6).** A payload whose tuple omitted associations for an absent target (`reasons.omitted`) is never reused. That document takes the validated path, as changed and dependent documents do.
- **Unavailable S ([#826](https://github.com/SquashMerge/trellis/issues/826)).** A `failed` manifest row an unavailable S published (diagnostic `selected raw capture unavailable: …`) records no producer evidence and is never reused or copied, whatever its input key. While the raw selection is retained, the next S re-joins that producer through FULL, as the #669 rule above states.
- **Unchanged rules.** A completed S still equals a from-scratch FULL; that oracle guards against wrong reuse. Decision 0003 items 5–8, the older-basis projection, `catchingUp`/`needsReimport` and warnings-v1 are unchanged. Corruption in a shared payload is the read path's typed integrity failure and schedules a re-index; it is never a partial answer.
- **Time target (D7).** T1 (median S ≤ 3 s for body and comment edits) is reported, not gated. T2 (an S writes only changed and dependent tuples' rows plus one manifest row per document) and "no slower than the [baseline](decisions/0021-shared-semantic-payloads.md#baseline-measurement)" are acceptance conditions.

## Conventions and shared types

| Type | Shape and invariant | Failure/disposition |
|---|---|---|
| `Text` | Nonempty valid Unicode scalar text, UTF-8 encoded; case-sensitive; no lone surrogate. | Invalid/empty text invalidates its containing artifact. |
| `Language` | `java \| rust \| python \| javascript \| typescript`. | Other value is invalid. |
| `UInt` | Integer in `[0, 2^53-1]`. | Fractions, negatives, and larger values are invalid. |
| `Hash` | Exactly 64 lowercase hexadecimal characters. | Wrong spelling/length is invalid; a verified mismatch is `invalidDigest`. |
| `Path` | Nonempty source-root-relative POSIX path. Preserve bytes: no leading slash, empty/`.`/`..` segment, backslash, or NUL; no case or Unicode normalization. | Invalid or escaping path is a hard failure. |
| `Range` | `{start:UInt,end:UInt}`; zero-based half-open UTF-8 byte offsets on scalar boundaries, normally `start < end <= byteLength`. Only an empty module declaration may be empty. **Captured module markers (owner ruling 2026-10-29, #443):** an empty captured scip-typescript module-definition occurrence is valid only when its module path equals the document path relative to the producer's project root (the descriptor's bound workspace root) or to the nearest package root, the closest ancestor directory whose `package.json` is retained in the captured native config. Its npm package name and version must match that root's `package.json` (version `HEAD` when it has none; the anonymous `. .` package at the project root or for a `package.json` without a name). The root comes only from these authenticated inputs, never from the symbol string, and the marker must resolve to exactly its own document; suffix matches do not count. Such a marker keeps its raw proof and declared symbol but authors no measured anchor. | Out-of-bounds, reversed, or non-boundary positions are `invalidRange`; they are not ambiguous joins. **Per-document invalid ranges (owner ruling 2026-11-03, #652):** a reversed primary or enclosing occurrence range, or an empty one on an occurrence that is not a module marker by shape, excludes only its document ([below](#per-document-invalid-range-652)). An empty marker that fails the root binding above, an out-of-bounds or non-boundary position, and every other malformation still reject the artifact. |
| `Kind` | `module \| namespace \| type \| implementation \| function \| method \| constructor \| field \| variable \| parameter \| typeParameter \| alias \| anonymousFunction \| variant`. It names measured syntax, not universal language syntax. `variant` is a Rust enum variant ([#1234 amendment](#1234-amendment-rust-enum-variants-and-associated-types)). *Amended by [#1886: an unnamed function expression is an anonymous function](../amendments/contract-v1/1886-unnamed-function-expressions.md).* | Do not synthesize a declaration to fill a kind. |
| `SyntaxId` | `sid:v1:` followed by exactly the first 32 lowercase hex characters (first 16 bytes) of the full declaration SHA-256 digest. | Wrong spelling/length or a detected handle collision (same namespace and first 16 digest bytes, different full SHA-256 digest) invalidates the affected artifact; see [Decision 0015](decisions/0015-native-hash-based-identity.md). |
| `OccurrenceId` | `occ:v2:` followed by exactly the first 32 lowercase hex characters (first 16 bytes) of the full occurrence SHA-256 digest ([Decision 0003](decisions/0003-per-document-occurrence-ids.md)). There is no other occurrence form. | Wrong spelling/length or a detected handle collision (same namespace and first 16 digest bytes, different full SHA-256 digest) invalidates the affected artifact; see [Decision 0015](decisions/0015-native-hash-based-identity.md). |
| `Resolution` | `resolved \| external \| ambiguous \| unresolved`; cardinalities are defined under bindings. | Impossible target cardinality invalidates the artifact. |
| `Role` | `definition \| read \| write \| call \| type \| import \| alias`, in this enum order. | Unknown, duplicate, out-of-order, or non-applicable role is invalid. |

*Amended by [#2063: invalid documentation text](../amendments/contract-v1/2063-invalid-documentation-text.md).*

A document-level measured `module` owns top-level occurrences. Records resolve within their stated source set and revision except for explicit external targets. Where this contract says “sorted,” language values use the `Language` declaration order, enum values use their declared order, text/path uses unsigned UTF-8 byte lexicographic order, IDs use ASCII byte order, and structured `Target` values use their canonical JSON bytes. Tuple comparison is left-to-right; nullable tuple members put null before text. These rules do not reorder ordinary measured arrays unless a sort is explicitly required.

## Identity and coverage

Semantic search’s vector completeness and selected backend are retrieval metadata, not evidence coverage, freshness or provenance. [Decision 0018](decisions/0018-semantic-symbol-retrieval.md) and [#24](../mcp-readonly-pilot-contract.md#trellis_search_symbols-211) define their separate `searchIndex` projection. No field is added to a #22 evidence record, and no warnings-v1 code is added.

| Record.field | Type / nullability | Invariant | Failure or disposition |
|---|---|---|---|
| `Producer.id` | `Text` | Stable nonempty producer identity. | Invalid text rejects descriptor. |
| `.version` | `Text` | Exact captured version. | Missing/invalid rejects descriptor. |
| `.executableHash` | `Hash` | Digest of the executable bytes, captured in the fixture or attested by the reference hardware profile ([Decision 0017](decisions/0017-conformance-corpus-storage-and-producers.md)). | Invalid/mismatch rejects descriptor. **Synthetic-profile amendment (#61, owner ruling 2026-10-26):** for a producer admitted under a synthetic profile (`trustOrigin: syntheticProfile`, profile `identityKind: generatorSource`), this field is instead the SHA-256 (empty domain) of the pinned generator source file named by that profile. It is never an executable digest, never a copy of a real producer's pinned identity, and confers no real-producer qualification. |
| `.kind` | `native \| semantic` | Native measures syntax; semantic supplies semantic facts. | Other value rejects descriptor. |
| `.languages` | `Language[]` | Nonempty and unique. | Empty/duplicate rejects descriptor. |
| `.positionEncoding` | `utf8 \| utf16 \| unicodeScalar` | Producer metadata, never a common-layer assumption. | Unsupported encoding or an unconvertible position rejects the artifact before publication. |
| `SourceSet.id` | `Text` | Stable admitted logical identity, not an absolute machine path. | Invalid/unknown ID fails admission. |
| `.rootId` | `Text` | Stable admitted root identity. | Unknown root is denied. |
| `.languages` | `Language[]` | Nonempty, unique admitted languages. | Invalid list rejects descriptor. |
| `.dependencies` | `Text[]` | Unique admitted source-set IDs; conveys no traversal authority. | Duplicate/unknown dependency rejects descriptor. |
| `DocumentKey.sourceSetId` | `Text` | Identifies its admitted source set. | Unknown source set is a hard failure. |
| `.language` | `Language` | Admitted by source set. | Mismatch rejects key. |
| `.path` | `Path` | Resolves inside the admitted root with spelling preserved. | Escape/invalid path is a hard failure. |
| `Document.key` | `DocumentKey` | Unique within revision. | Duplicate key invalidates revision artifact. |
| `.revisionId` | `Text` | Equals containing immutable revision. | Mismatch invalidates artifact. |
| `.contentHash` | `Hash` | SHA-256 of exact source bytes with empty domain prefix. | Digest mismatch invalidates artifact. |
| `.byteLength` | `UInt` | Exact byte length of those source bytes. | Mismatch invalidates artifact/ranges. |
| `Revision.id` | `Text` | Immutable complete snapshot identity, including dirty/non-Git content. It covers the source documents, toolchain, config and dependency captures and the native extractor; it never includes semantic producers or their artifacts, which rule 2 compares through each proof's `SemanticBasis`. | Mutation or mismatch makes revision unavailable/invalid. |
| `.sourceSetId` | `Text` | One admitted source set. | Mismatch rejects revision. |
| `.documents` | `Document[]` | Complete, unique by key, sorted by language then path. | Missing/duplicate/unsorted rows invalidate revision. |
| `.toolchainHash` | `Hash` | Captured toolchain artifact digest, not a timestamp. | Missing/mismatch invalidates basis use. |
| `.configHash` | `Hash` | Captured configuration digest. | Missing/mismatch invalidates basis use. |
| `.dependencyHash` | `Hash` | Captured dependency/manifests digest. | Missing/mismatch invalidates basis use. |
| `Coverage.producerId` | `Text` | Existing producer. | Dangling producer invalidates artifact. |
| `.language` | `Language` | Supported/admitted tuple language. | Mismatch invalidates row. |
| `.sourceSetId` | `Text` | Tuple source set. | Unknown/mismatch invalidates row. |
| `.documentPath` | `Path` | Tuple document path. | Missing document invalidates row. |
| `.revisionId` | `Text` | Tuple immutable revision. | Mismatch invalidates row. |
| `.requested` | `boolean` | State tuple rule below. | Impossible tuple invalidates row. |
| `.selected` | `boolean` | State tuple rule below. | Impossible tuple invalidates row. |
| `.state` | `notRequested \| omitted \| unsupported \| failed \| partial \| complete` | `notRequested=(false,false)`; omitted/unsupported=`(true,false)`; failed/partial/complete=`(true,true)`. | Any other combination invalidates row. |
| `.supportedRoles` | `Role[]` | Unique, enum ordered, applicable roles this producer supports. | Invalid or non-applicable role invalidates row. |
| `.observedRoles` | `Role[]` | Unique subset of supported and applicable roles. | Non-subset invalidates row. |
| `.diagnostic` | `Text?` | Null only for `notRequested` or `complete`; otherwise required. | Wrong nullability invalidates row. |
| `.reasons` | `CoverageReasons?` | Absent unless an import derived a `partial` row; see [coverage reasons](#coverage-reasons-520). | Reasons on another state, empty reasons, or reasons that contradict `.diagnostic` invalidate the row. |

Coverage is scoped to the complete `(producerId,language,sourceSetId,documentPath,revisionId)` tuple. Publish one row for every tuple, including selected, omitted, unsupported, failed, and not-requested documents. Two producers covering one document have two rows. `complete` means all requested, supported evidence for that document; it never means universal language support. A requested unsupported role makes the row `partial` with a diagnostic. Non-applicable roles are excluded rather than reported missing.

### Coverage reasons (#520)

`.diagnostic` names one reason by precedence (`unsupported_native_gap`, then `occurrence_cap_exceeded`, `document_cap_exceeded` or `invalid_range`, then `unmeasurable_internal_target`), so a capped document or an omitted dependent can hide behind a native gap. A semantic import therefore records every reason of each `partial` row it derives, at import time, in `Coverage.reasons`:

| Field | Type | Meaning |
| --- | --- | --- |
| `macroInvocation`, `attributeItem`, `macroDefinition`, `other` | `UInt` | The document's unsupported occurrences, by the kind of native gap whose span hid them. The native gap diagnostic names the skipped construct (`opaque Rust <kind> skipped`). Format strings and named format arguments count as `macroInvocation`; `inner_attribute_item` counts as `attributeItem`. Anything else, including a wholly unavailable family, counts as `other`. |
| `capped` | `boolean` | The document was admitted under a per-document cap: the occurrence cap, another per-document wire cap ([#634](#per-document-wire-caps-634)), or an invalid range ([#652](#per-document-invalid-range-652)). |
| `omitted` | `boolean` | A dependent fact was omitted because its internal target could not be verified. |
| `capturedDiagnostics` | `boolean` | The captured join reported a diagnostic for the document. |

Reasons are present exactly on import-derived `partial` rows and name at least one cause. They must agree with the diagnostic: `unsupported_native_gap` needs a gap count; `occurrence_cap_exceeded`, `document_cap_exceeded` and `invalid_range` need `capped` and no gap count; `unmeasurable_internal_target` needs neither. The staged batch join and the in-memory join derive identical reasons. Publication validates them with the row, stores them with the tuple, and carries them with an exact copy of the tuple to a later revision. Reasons are import metadata, not evidence. `GraphResult.coverage` and other answer projections never return them, and they add no warning. The import report sums them per language (`partialReasons`), and `trellis status` and MCP `trellis_workspace_describe` summarize them per language.

*Amended by [#1684: recovered references are not opaque skips](../amendments/contract-v1/1684-producer-references-in-native-gaps.md#settlement-and-publication).*

*Amended by [#1753: scip-java's tab columns and Lombok's synthesized definitions](../amendments/contract-v1/1753-scip-java-columns-and-lombok-definitions.md).*

*Amended by [#1979: a use of a made-up name that Trellis didn't measure counts as `other`](../amendments/producer-provisioning/1979-numbered-names.md).*

*Amended by [#1995: the same holds for the names in several files that it covers](../amendments/producer-provisioning/1995-names-in-several-files.md).*

## #279 amendment: production measurement capabilities

**Status: ratified by the owner, 2026-10-24.** This section defines native-v9's capability and join rules. [Decision 0017's Amendment 4](decisions/0017-conformance-corpus-storage-and-producers.md#amendment-4-2026-10-24-production-capability-reports) defines the corresponding corpus count authority. Other join, semantic resolution and publication rules remain unchanged.

The production native artifact carries one capability report for each `(DocumentKey,revisionId)`, with exactly one entry for each of `declarationName`, `callee`, `invocation` and `reference`. Each entry is `{kind,available,diagnostic,gaps}`, where each gap is `{range,diagnostic}`. Under the [#519 amendment](#519-amendment-rust-expression-macros) a Rust report also carries `macroExpansions`, the sorted, disjoint spans of its outermost measured expression macros, omitted when empty. The document, revision and ranges use the existing shared types. A gap range is a nonempty, parser-measured UTF-8 scalar-boundary span of the actually opaque source construct, within that document's exact bytes. Its nonempty diagnostic identifies the construct and the missing measurement convention. The enclosing native artifact supplies the producer and source-byte authority.

`available` means the family convention is enabled for the document, not that it emits a row or measures every construct. An enabled family has `diagnostic:null` and may have gaps. A wholly unavailable family has a nonempty family diagnostic and no candidates or gaps; no synthetic whole-file range is needed. Native-v9 enables all four families, including in empty valid documents. Ordinary opaque Rust constructs are range-scoped gaps, not disabled families. A working family must not be disabled to meet a floor.

Production reports are validated and published with native evidence, then preserved through reuse, retained reconstruction and test-support capture. A production document missing its report is invalid, not unavailable. Fixture intents may mirror the report but never override it. There is no exporter-only classification, second producer, new public result/error enum or semantic proof derived from a capability report.

Validate the complete anchor tuple and convert/validate coordinates against the exact source **before** classifying capability. In an enabled family, an anchor is `unsupported` only if its entire half-open range is contained in one same-family gap and no compatible measured candidate exists. It retains `candidateIds:[]` and that concrete gap diagnostic. A same-family measured candidate wholly contained in a claimed gap contradicts the report and rejects the artifact; never discard the candidate or prefer unsupported over it. Elsewhere the existing exact/ambiguous candidate-cardinality rules apply. An anchor with no candidate outside a gap is `unmatched`, including one merely overlapping or crossing a gap boundary. A measured invocation enclosing a nested gap is not suppressed by overlap. A wholly unavailable convention retains `unsupported` with its concrete family diagnostic. Invalid coordinates remain invalid, never unsupported.

Report only affected families at actual skipped opaque subtree spans, not the surrounding function, class or file for convenience. Rust macro/attribute token-tree skips must name the skipped spans and missing conventions; allowlisted expression macros are measured instead, and only their residual opaque parts are gaps ([#519 amendment](#519-amendment-rust-expression-macros)). Parser recovery or whole-document partial coverage alone proves no gap. A grammar kind excluded by the measurement convention does not become a gap merely because it exists. Do not fabricate syntax, remove working measurements or infer a gap from an authored unsupported join.

Valid declaration-name, callee, invocation and reference anchors beside or around a gap remain usable. Keep supported and observed roles for valid evidence outside gaps; `available:true` continues to permit those roles. A selected native coverage tuple is `partial` with a diagnostic when a gap affects its requested evidence. This is independent of semantic completeness: a native gap alone does not falsify an authenticated semantic producer's complete raw-artifact coverage. Inferred unresolved outcomes still require that existing semantic completeness authority. An unsupported reference join installs neither a semantic `Reference` nor its roles.

## Basis and freshness

| Record.field | Type / nullability | Invariant | Failure or disposition |
|---|---|---|---|
| `SemanticBasis.producerId` | `Text` | Captured semantic producer; self-matches the provenance and producer descriptor. | Missing, malformed, dangling, or self-mismatching value rejects the semantic artifact atomically. A valid captured producer unavailable in the requested comparison is `possiblyStale`. |
| `.producerVersion` | `Text` | Exact captured version; self-matches the captured producer descriptor. For a `trellisRun` batch with `producerExecutable` observed, the descriptor's version is the one the hash-verified executable reported in its artifact; for every other batch it is the pinned profile's version text (ratified by the owner 2026-11-15, #1126). | Missing, invalid, or self-mismatching value rejects the artifact. A valid captured value different from or unavailable in the requested comparison is `possiblyStale`. |
| `.producerHash` | `Hash` | Digest of the executable bytes, captured in the fixture or attested by the reference hardware profile ([Decision 0017](decisions/0017-conformance-corpus-storage-and-producers.md)); self-matches those bytes or that attestation and the captured producer descriptor. | Missing, malformed, or digest-self-mismatching value rejects the artifact. A valid captured digest different from or unavailable in the requested comparison is `possiblyStale`. For a synthetic-profile producer it equals that producer's generator-source `executableHash` (see `Producer.executableHash`). |
| `.artifactHash` | `Hash` | Digest of declared captured semantic artifact bytes, empty prefix. | Missing, malformed, or digest-self-mismatching value rejects the artifact atomically; it is not a freshness comparison. |
| `.language` | `Language` | Captured language; self-matches facts and producer. | Missing, malformed, or self-mismatching value rejects the artifact. A valid captured language not available for the requested comparison is `possiblyStale`. |
| `.sourceSetId` | `Text` | Captured admitted source set; self-matches the facts. | Missing, invalid, dangling, or self-mismatching value rejects the artifact. A valid captured source set unavailable in the requested comparison is `possiblyStale`. |
| `.revisionId` | `Text` | Captured semantic revision identity; resolves to the captured revision and self-matches the facts. | Missing, invalid, dangling, or self-mismatching value rejects the artifact. Since [#1327](decisions/0001-core-contract-v1.md#amendment-freshness-compares-the-producers-own-languages-owner-ruling-2026-11-25-1327) (owner ruling 2026-11-25) a captured revision different from the requested one does not by itself make evidence `possiblyStale`: rule 2 compares the producer-language manifest instead. |
| `.sourceManifestHash` | `Hash` | Digest, empty prefix, of the captured canonical JSON array `{document:DocumentKey,contentHash:Hash}` sorted language then path. | Missing, malformed, or digest-self-mismatching value rejects the artifact. Freshness does not compare this source-set-wide digest (#1327, owner ruling 2026-11-25). Rule 2 compares the **producer-language manifest**: the same canonical array restricted to the documents whose language is one of the producer's languages, derived from the captured and the requested revision. A producer-language manifest that differs, or cannot be obtained, is `possiblyStale`. |
| `.toolchainHash` | `Hash` | Digest of declared captured toolchain bytes, empty prefix. | Missing, malformed, or digest-self-mismatching value rejects the artifact. A valid captured digest different from or unavailable in the requested comparison is `possiblyStale`. |
| `.configHash` | `Hash` | Digest of declared captured configuration bytes, empty prefix. | Missing, malformed, or digest-self-mismatching value rejects the artifact. A valid captured digest different from or unavailable in the requested comparison is `possiblyStale`. |
| `.dependencyHash` | `Hash` | Digest of declared captured dependency/manifest bytes, empty prefix. | Missing, malformed, or digest-self-mismatching value rejects the artifact. A valid captured digest different from or unavailable in the requested comparison is `possiblyStale`. |
| `.lookupDependencies` | `Text[]` | Captured sorted unique language lookup keys, never stable-ID spellings. | Missing, invalid, duplicate, unsorted, or self-inconsistent list rejects the artifact; a well-formed list is not used for precision freshness in v1. |
| `Provenance.id` | `Text` | Unique evidence identity. | Duplicate conflict invalidates artifact. |
| `.producerId` | `Text` | Resolves to producer. | Dangling ID invalidates artifact. |
| `.document` | `DocumentKey` | Evidence document. | Outside tuple invalidates artifact. |
| `.revisionId` | `Text` | Captured revision for captured evidence; a publication-rejoined proof uses destination revision with the verified `derivedFrom` exception below. | Dangling/mismatch invalidates artifact. |
| `.contentHash` | `Hash` | Captured exact document bytes for captured evidence; publication-rejoined proof names verified identical destination bytes. | Changed source establishes stale. |
| `.evidenceKind` | `measuredSyntax \| declarationBinding \| semanticReference \| typeRelationship` | Describes evidence, not an explanation. | Other kind invalid. |
| `.basis` | `SemanticBasis?` | Null only for native measured syntax; semantic facts require matching semantic producer and non-null basis. A captured r1 basis in minted r2 provenance is allowed only with a verified `derivedFrom` link. | Wrong pairing invalidates artifact. |
| `.freshness` | `fresh \| possiblyStale \| stale` | Derived exactly by rules below; no numeric confidence. | Incorrect claimed state rejects selection/use. |
| `.derivedFrom` | `{provenanceId:Text,recordKind:occurrence\|symbolInformation\|relationship,factDigest:Hash}?` | Explicit null on captured provenance (including native); minted publication-rejoined semantic provenance uses an authenticated, uniquely resolved captured raw envelope and full digest. | Unknown/wrong kind, missing link on minted proof, unverified captured proof ID/digest or contradictory destination/basis rejects producer artifact atomically. |

Freshness is independent from coverage and is evaluated only after captured-basis validity succeeds. First validate that every required `SemanticBasis` field is present and well-formed, every captured digest matches the captured bytes it claims to digest, and every captured cross-field relation self-matches. Any failure rejects the semantic producer artifact atomically; it never produces a freshness label. Then compare that valid captured basis with the requested snapshot:

1. Changed or missing requested source bytes for the evidence document is `stale`; its overlay is not applied to current syntax.
2. With identical evidence-document bytes, a valid captured producer-language manifest, toolchain, config, dependency, producer version/hash, producer, language, or source set that differs from or cannot be obtained in the requested comparison makes the evidence `possiblyStale`. The producer-language manifest covers the documents of every language the producer analyzes, not only the evidence document's language. Documents of other languages, and the captured revision identity, are not compared (owner ruling 2026-11-25, #1327, amending the earlier source-set-wide comparison; see [Decision 0001](decisions/0001-core-contract-v1.md#amendment-freshness-compares-the-producers-own-languages-owner-ruling-2026-11-25-1327)). Config and dependency inputs remain checkout-wide. Lookup dependencies do not narrow it in v1. Historical presentation ([Historical evidence scope](#historical-evidence-scope)) still compares the captured revision: retained historical evidence is never relabelled `fresh`.
3. Only a match of every comparison component is `fresh`, subject to the validated retained-run re-admission exception below. Native syntax needs matching measured bytes/revision and no invented semantic basis.
   *Amended by [#1416: delta batches and inherited documents](../amendments/contract-v1/1416-delta-batches.md): a delta's inherited documents compare against the delta's capture.*

<a id="retained-readmission-freshness-650"></a>
**Validated retained-run re-admission (owner ruling #650, 2026-11-03).** A successful retained `producer run` batch re-admitted through normal validation at the current native head may publish new destination provenance as `fresh` despite its immutable captured revision and native toolchain hash differing. This exception requires equality of the full authenticated source-set identity and source inventory (keys, hashes and lengths), semantic producer identity/version/hash/language, native producer descriptor except executable hash, config and dependency inputs, and the full native toolchain object after removing only `nativeExecutable` (Trellis's binary hash). Thus only Trellis executable identity and its consequent native revision/toolchain hash differences are exempt. Unknown toolchain fields still compare. The authority belongs only to that validated destination native revision; it does not follow later native movement. Publication still validates current native candidates/targets, the original raw proofs and basis, and the existing generated cutoff and atomic publication guard.

The original descriptor, artifact/source/coverage pages and `SemanticBasis` remain unchanged. The destination proof has its own destination revision and verified `derivedFrom`; it does not claim another producer run. Source drift still refuses retained admission. Real config/dependency/root-toolchain or producer drift receives no freshness exception and remains conservative (or fails existing validation). Ordinary publication rejoin and historical presentation retain rules 1–3: this exception never promotes an old historical proof or all `possiblyStale` evidence. Later semantic-only publications may copy the already validated selected proof unchanged.

A failed refresh creates a `failed` coverage row and retains the old provenance as labelled historical evidence. It never relabels the old basis fresh and never binds old evidence to another revision's occurrences.

<a id="historical-evidence-scope"></a>
**Historical evidence scope (clarification, 2026-09-25).** This adds no field and no output record. `GraphResult` returns no `Symbol`, `DeclarationBinding` or `TypeRelationship` records. Retained declaration facts only select which existing `Provenance` rows an answer returns; the latest eligible earlier producer/document tuple supplies its captured `Coverage` row whether or not a fact names the returned declaration. The facts are never applied to the answer. Stable syntax IDs, and occurrence IDs of a byte-identical document at the same key under the same native producer and extraction context ([Decision 0003](decisions/0003-per-document-occurrence-ids.md)), are the only cross-revision identity links; neither carries semantic validity across revisions.

Take a returned `GraphNode.declaration` with syntax ID `S` in document `D`, an answer at revision `r2`, and a selected producer `P` whose `r2` tuple for `D` is `failed` or `omitted`. Let `r1` be the latest earlier revision at which `P`'s tuple for `D` is `complete` or `partial`; if none exists, nothing historical is returned. The answer returns:
- the provenance of **every** `P` fact captured at `r1` whose provenance document is `D` and which names `S`, meaning a `DeclarationBinding.syntaxId`, an internal `Symbol.declarations` target, or a `TypeRelationship.source`. A fact whose evidence document is not `D` is excluded even if it targets `S`;
- `P`'s captured `r1` coverage row for `D`, beside the required `r2` row.

The `r1` tuple supersedes every earlier one for `(P,D)`. Its coverage row is returned even when no `r1` fact names `S`: the latest complete or partial analysis reported nothing for `S`. The checker must never fall back to an older revision's proof for `S`. Here `complete` has its coverage meaning: complete for the requested, supported roles, not every possible fact. A `partial` `r1` row signals its uncertainty through `coverageIncomplete`, not through older history.

Each such provenance keeps its captured revision. Its freshness compares the captured bytes of `D` with the requested `r2` bytes of `D`:
- unchanged bytes are `possiblyStale`, because the captured revision differs;
- changed or missing bytes are `stale`.

warnings-v1 applies unchanged to the returned rows: a selected `failed` or `partial` row triggers `coverageIncomplete`, while an unselected `omitted` row alone does not; stale and possibly-stale provenance trigger `staleEvidence`.

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../amendments/contract-v1/1687-graph-partial-scope.md).*

Occurrence-keyed semantic evidence never crosses revisions. A `CallBinding`, a `Reference` resolution or target, and any join over occurrence candidates is valid **only at the revision of its provenance**: the captured revision for captured evidence, the destination revision for publication-rejoined evidence. Since [Decision 0003](decisions/0003-per-document-occurrence-ids.md), a byte-identical document at the same `DocumentKey`, under the same native producer ID, version and extraction context keeps its occurrence IDs across revisions, so this is enforced by that revision scope and **not** by the ID: a shared occurrence ID never carries a binding, resolution, target, join or provenance from one revision to another. A pinned read of revision r2 projects every native record of a reused document version as r2 evidence (r2 `.revisionId`, r2 native measured-syntax provenance and coverage); no r1 provenance, resolution, target or join becomes r2-valid because an occurrence ID matches. After a failed `r2` refresh, `r2` calls have no selected-producer binding, even when their IDs equal `r1`'s, and remain boundaries. *(Amended by [Decision 0021](decisions/0021-shared-semantic-payloads.md), #680; accepted design (owner, 2026-11-08); ratified on merge: **storage** may share one validated semantic payload among revisions when its input key matches, but **validity** does not cross: each revision's own coverage manifest row selects the payload, and every read at r2 projects its revision-relative fields as r2 evidence, exactly as above. A payload named by r1 is never r2 evidence unless r2's own publication wrote r2's manifest row. See [Shared semantic payloads](#shared-semantic-payloads-680).)* Return no historical provenance or coverage for:
- declarations the answer does not return;
- other documents or other producers;
- revisions other than `r1`.

Provenance selected merely because it exists, or that selects itself, is invalid.

`CallBinding.staleTarget` is null when there is no internal declared target and false for a uniquely verified same-revision measured internal target. Publication-rejoined A may point to changed B only if its r2 measured declaration uniquely verifies the captured stable syntax ID; then A provenance is `possiblyStale`, target revision is r2 and `staleTarget=false`. A missing/nonunique B target omits only dependent A facts and makes A partial. `staleTarget=true` and its warning remain invalid in v1, including this amendment. `possiblyStale`, `stale`, or `staleTarget=true` forbids expansion.

Hand-checks:

| Case | Coverage | Freshness / target result |
|---|---|---|
| Producers P1 and P2, one document | Two independent tuple rows; P1 complete does not fill P2 omitted/failed. | Each basis is compared independently. |
| Partial but fresh | `partial` with diagnostic and exact observed-role subset. | `fresh` if every captured basis component matches. |
| Complete but stale | `complete` remains a coverage fact. | Changed document bytes makes provenance `stale`; overlay is withheld. |
| Caller bytes unchanged; dependency, config, or producer changes | Coverage is unchanged. | Each independently makes semantic evidence `possiblyStale`. |
| Missing basis | Semantic artifact is malformed and atomically rejected; absence may be exposed as failed/missing coverage. | It cannot be called fresh. |
| Unchanged caller, changed target bytes | Caller coverage is unchanged. | The captured r1 proof cannot itself bind r2 occurrences. With the publication-rejoin rule below, a **new** r2 proof with verified `derivedFrom` may bind exact r2 A anchors and a unique measured same-ID r2 B target; it is `possiblyStale`, `staleTarget=false`, and cannot expand. Without unique B verification, omit only the dependent A fact and mark A partial. |
| Refresh fails | New tuple row is `failed`, diagnostic required. | Old basis remains historical with its old label; never promoted. Only provenance of declaration-keyed facts for returned declarations may appear in the new answer, plus the latest eligible earlier coverage row for each returned declaration's document even without a matching fact ([scope](#historical-evidence-scope)); no old call binding does. |

## Publication-time rejoin of captured SCIP evidence (#11A)

[Decision 0002](decisions/0002-publication-rejoin.md) fixes the closed producer-only `CapturedScipFactV1` envelope and all four v1 shape choices; [acceptance vectors](publication-rejoin-vectors-v1.md) give exact authenticated binary, canonical bytes and negative cases. This is a prospective documentation rule, not permission to reinterpret legacy #26 `SemanticCapture` `formatVersion:1` facts or modify #38 native records. Future #27–#30 use only the new envelope. `derivedFrom.recordKind` names the **raw** `occurrence|symbolInformation|relationship`, never a destination record family. Envelopes and proof tuples are document-only with concrete path/language; `Index.external_symbols` and nested relationships are recursively validated context protected by the binary artifact hash, omitted from the envelope/proof inventory, and cannot claim a document-local anchor. Unknown keys, unknown protobuf fields/semantic extensions, unverified artifacts, duplicate document paths or malformed positions reject atomically, except that a reversed or empty non-marker occurrence range excludes only its document ([#652](#per-document-invalid-range-652)).

*Amended by [#1684: rejoin producer references only with destination proof](../amendments/contract-v1/1684-producer-references-in-native-gaps.md#settlement-and-publication).*

### Batch admission (#61 amendment, owner ruling 2026-10-26)

Captured SCIP evidence is admitted only through a closed, versioned batch: one descriptor plus ordered source and coverage pages and 1–64 unchanged original artifacts for **one** producer, submitted as one request. In this contract "authenticated manifest" means that descriptor with its pages; the retained manifest is the descriptor bytes plus the relational per-artifact document and exclusion rows derived from its pages (page bytes are not retained). Source pages partition the complete captured source inventory once; coverage pages give every source document of a requested language exactly one disposition — one original artifact or one exclusion. `sourceManifestHash` is unchanged: it is computed incrementally over the same canonical array. A malformed page or artifact, a missing/reordered/repeated page, inconsistent totals, or any unbound or doubly-assigned document rejects the whole batch. Page, batch and ordinal identifiers never enter `CapturedScipFactV1`, `factDigest`, `capturedProofId` or `artifactHash`. The batch publishes the producer's whole contribution in one compare-and-swap transaction; no page or artifact publishes separately. Each artifact entry names its `languages`: nonempty, unique, in `Language` order and a subset of the producer's pinned languages; a covered document's language must be one of them. `formatVersion` stays 1, as for `generation`: the closed grammar rejects the former single `language` key ([Decision 0020](decisions/0020-typescript-language.md)).

*Amended by [#1416: delta batches and inherited documents](../amendments/contract-v1/1416-delta-batches.md): a delta batch inherits base documents through an `inherited` disposition.*

*Amended by [#1417: scip-typescript deltas replay emission order](../amendments/contract-v1/1417-order-replay.md): the resident scip-typescript driver's dependents set also replays emission order.*

*Amended by [#1690: the descriptor's expansion extensions](../amendments/contract-v1/1690-producer-calls-and-expansions.md): an optional `extensions` field pairs a validated rust-analyzer expansion sidecar with an artifact.*

*Amended by [#1419: rust-analyzer's deltas are body-only](../amendments/contract-v1/1419-rust-dependents.md): the resident rust-analyzer driver re-emits only documents whose edits keep their shape.*

*Amended by [#1508: the dependents attestation is about admitted evidence](../amendments/contract-v1/1508-dependents-admitted-evidence.md): a delta attests every document whose admitted evidence would differ.*

*Amended by [#1508: Pyrefly's dependents are its re-solved modules](../amendments/contract-v1/1508-pyrefly-dependents.md): the resident Pyrefly driver re-emits every module Pyrefly re-solves.*

*Amended by [#1547: scip-java's deltas re-aggregate every shard](../amendments/contract-v1/1547-java-dependents.md): the resident scip-java driver re-emits every document whose whole-aggregate output differs from its base's.*

Before any join, derive each immutable envelope `E` from authenticated SCIP binary with the pinned `scip 0.10.0` decoder; a newly captured JSON producer must use the identical closed shape/digest under an authenticated reproducible raw-field mapping, never reinterpret legacy #26 bytes. `factDigest = SHA-256(UTF8("trellis.semantic-fact.v1\0") || canonicalBytes(E))` is a full lowercase 64-hex hash under [#22 canonical bytes](#canonical-bytes), never the hash of a normalized destination record. Preserve original binary bytes/hash, authenticated manifest, pinned decoder and reproducible envelope inventory. The envelope inventory is reproduced from the retained original binary with the pinned decoder; a stored raw proof row keeps its envelope's identity (`capturedProofId`, raw kind, `factDigest`, language and path), not its canonical bytes (#1248, owner ruling 2026-11-22). Hash source bytes and binary artifact with empty domain. Deduplicate identical envelopes within one authenticated tuple **before** assigning claims or doing unique proof lookup. `capturedProofId = SHA-256(UTF8("trellis.capture-proof.v1\0") || canonicalBytes({producerId,artifactHash,sourceSetId,sourceRevision,language,relativePath,factDigest}))`; every tuple names its authenticated containing document with concrete `language` and `relativePath`. Under the owner-ratified #420 amendment (2026-10-29) to [Decision 0002](decisions/0002-publication-rejoin.md), an empty SCIP `Document.language` binds to the language Trellis detected for the matching admitted source document if the producer's pinned profile covers that language; otherwise admission rejects with a typed error. A non-empty language must exactly match the admitted source language. Single-artifact, batch staging and store admission apply the same rule. Binding is computed without rewriting artifact bytes; claims, proof identity and reads use the bound non-empty language. Raw `Document.position_encoding=0` remains `0` in `E` and its digest; coordinate conversion uses the authenticated manifest encoding pinned to this producer version, and fails only if neither artifact nor manifest supplies valid 1/2/3 (or they conflict). Nonempty `Signature.occurrences` are validated as signature-text presentation context, omitted from the envelope digest, protected by original artifact hash, and never treated as source occurrences. Under owner ruling 2026-10-29 (#439) to [Decision 0002](decisions/0002-publication-rejoin.md), a signature `Document.relative_path` (field 1, written by scip-java) is likewise presentation-only: it must be well-formed UTF-8 text, is omitted from the envelope and its digest, and is never source identity, binding or path authority. Under owner ruling 2026-10-28 (#394), a signature `Document.position_encoding` (field 6, written by rust-analyzer) is presentation-only in the same way: it must be a known `PositionEncoding` value, is omitted from the envelope and its digest, and never changes how positions are validated. Every other unknown signature field still rejects. Under owner ruling 2026-10-30 (#394), the envelope of a Rust document whose Cargo target is determined also carries `cargoTarget: {kind, package, root, version}`, which therefore enters `factDigest` and `capturedProofId` ([Cargo target namespaces](#cargo-target-namespaces)). There is no ordinal or family discriminator. A minted `derivedFrom` must resolve its proof ID, raw kind and digest to exactly one deduplicated authenticated captured envelope; full digest equality alone does not authenticate a join. Reject a missing, contradictory, multiply distinct or forged proof. One occurrence may witness multiple downstream records with the **same** raw proof; independent relationships stay distinct. Captured provenance, including native syntax, has `derivedFrom:null`.

*Amended by [#2063: invalid documentation text](../amendments/contract-v1/2063-invalid-documentation-text.md).*

**Per-document occurrence cap and partial admission (owner ruling 2026-10-28, #394, options a and c; text for owner confirmation).** Batch admission caps one SCIP `Document` at 350,000 occurrences. A document over the cap is not a malformed artifact: every one of its occurrences is still fully validated (unknown fields, enums, roles, ranges against the authenticated source), so a malformed occurrence rejects the artifact exactly as below the cap; a reversed or empty non-marker range excludes the document instead, as below the cap ([#652](#per-document-invalid-range-652)). It is then admitted with its symbol information, relationships and definition occurrences, and every other occurrence is dropped before any envelope exists; if its definition occurrences alone exceed the cap it keeps none. Its coverage tuple is `partial` with diagnostic `occurrence_cap_exceeded` and the observed roles its kept facts author (`failed`, `excluded_failed_by_producer`, `excluded_by_producer` and `unsupported_native_gap` take precedence as before). Which envelopes are kept is a function of the authenticated artifact bytes and the cap alone, so batch staging, the in-memory join and stored-original rejoin admit identical claims, and the retained capture records which documents were capped. The aggregate candidate budget still fails the whole batch typed (`limit_exceeded: candidate facts`) and atomically; it counts every candidate entry the decoder walks, dropped occurrences included. The cap is not the only per-document bound: a document under it still fails the batch typed (`limit_exceeded: unit expansion`) when the decoder's unit-expansion reservation or the staged join's live budget is exceeded. Both draw on the batch live budget, 1 GiB under owner ruling 2026-10-30 (#394) (it was 128 MiB, #410). The decoder reserves about 1 KiB per rust-analyzer occurrence, so for such documents the 350,000-occurrence cap binds first; the staged join charged a peak of 382 MiB for this repository's `src/store.rs` (48,757 occurrences, about 8 KiB each), so it admits real rust-analyzer documents up to roughly 130,000 occurrences. Whether those overflows should also admit the document partially is open for the owner.

<a id="per-document-wire-caps-634"></a>**Per-document wire caps and exclusion (owner ruling 2026-11-02, #634).** Every other count cap of the decoder's wire table that bounds a field of one SCIP `Document` is per-document too: its symbols (10,000), a symbol's signature occurrences (10,000), an occurrence's diagnostics (1,000), and every other repeated or packed field inside the document whose table count is over one. A document over any of them no longer rejects the artifact. The decoder still walks it within the batch's aggregate budgets, holding none of its entries, and still validates every occurrence and symbol, one at a time, exactly as below the cap, so a malformed one rejects the artifact as before (a reversed or empty non-marker range excludes it under `invalid_range` instead, [#652](#per-document-invalid-range-652)). Because an entry may itself be over its counts, each entry is bounded before it is parsed: the capacity its generated parse can allocate (four slots of the largest generated message per wire field it holds, for vector growth, plus twice its bytes) must fit the batch live budget, or the batch fails typed, `limit_exceeded: unit expansion` (#635 review). The document is then admitted with **no** claims, and its coverage tuple is `partial` with diagnostic `document_cap_exceeded` and no observed roles (`failed`, `excluded_failed_by_producer` and `excluded_by_producer` take precedence as before); over both this and the occurrence cap, it is `document_cap_exceeded`. Every other document of the artifact imports unchanged. Like an unread source (#576), it proves nothing absent: while the admitted artifact excludes a document of a language, a use or relationship target of a global symbol the artifact never declares nor describes is never made external in that language; a use stays unresolved. Which documents are excluded is a function of the authenticated artifact bytes and the limits alone, and the retained capture records each with its cap, so staging, the in-memory join and stored-original rejoin agree. Caps that do not bound one document still reject the whole artifact typed and atomically: the artifact's bytes, wire fields, external symbols (`limit_exceeded: index entries`) and any cap inside an external symbol or the metadata, the message depth, relationships per artifact, candidate facts (counting an excluded document's entries), the batch's rows, output and lookup budgets, and, as for the occurrence cap, unit expansion (the batch live budget, which a document unit must fit). A singular field repeated in a document is malformed, not over a count, and also rejects it.

*Amended by [#1747: relationships per type checker output](../amendments/contract-v1/1747-relationship-limit.md).*

<a id="per-document-invalid-range-652"></a>**Per-document invalid ranges (owner ruling 2026-11-03, #652).** A document with an occurrence whose primary or enclosing range is reversed, or whose primary or enclosing range is empty when the occurrence is not a module-definition marker by shape (the scip-typescript file marker or the Python `__init__` marker for that document, in the `scip-python` symbol scheme that Pyrefly writes), no longer rejects the artifact. Raw coordinates decide it: equal start and end positions are empty, and a later start is reversed. The document is admitted with **no** claims, exactly as a document over a per-document wire cap ([#634](#per-document-wire-caps-634)), and its coverage tuple is `partial` with diagnostic `invalid_range`, `reasons.capped = true` and no observed roles; this reason takes precedence over both caps. Every other document of the artifact imports unchanged, and the excluded document likewise proves nothing absent. The decoder still validates every occurrence and symbol of the document, one at a time, so any other malformation rejects the artifact typed and atomically: protobuf structure and decoding, unknown fields and enums, roles, negative, out-of-bounds or non-boundary positions, and an empty scip-typescript marker that does not name its document under its authenticated root (#443). Which documents are excluded is a function of the authenticated artifact bytes alone, and the retained capture records each, so staging, the in-memory join and stored-original rejoin agree. The request row and its closed-set reason (#445) are unchanged; the opt-in `TRELLIS_INDEX_DIAGNOSTICS=1` stderr names the excluded document's path and its first invalid occurrence's ordinal and range.

*Amended by [#1506: Pyrefly replaces scip-python as the Python producer](../amendments/0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md).*

*Amended by [#1753: scip-java's tab columns and Lombok's synthesized definitions](../amendments/contract-v1/1753-scip-java-columns-and-lombok-definitions.md).*

Native publication validates captured artifact/basis and source admission, then source positions and measured joins, inside one publication transaction. An independently invoked later importer instead CASes the already published revision; a losing CAS leaves no partial overlay. A malformed captured producer artifact fails **all** its facts/proofs; a document excluded under `invalid_range` ([#652](#per-document-invalid-range-652)) is not a malformed artifact. If another revision publishes, every requested attributable rejected-producer coverage tuple is selected `failed` with diagnostic and zero facts; cancellation publishes nothing. Valid destination A requires identical authenticated source bytes/key and exactly one distinct compatible native r2 source candidate at the converted exact span/kind. Two raw facts matching one measured candidate do not cause anchor ambiguity. Missing/ambiguous A source candidate or unavailable destination measurement fails the entire selected A tuple; no name/enclosing/overlap fallback. No r1 provenance or binding is attached to r2: mint **new** r2 provenance and associations with the r2 native occurrence ID/owner/range, destination document hash and r2 internal target revision. Under [Decision 0003](decisions/0003-per-document-occurrence-ids.md) the r2 occurrence ID of an unchanged-byte document under the same native producer and extraction context equals its r1 ID; rejoin requires a separately verified r2 native candidate except that a previously validated selected document-version link may witness an unchanged destination source association, when document key, content hash, reused selected version link, native producer and extraction context, raw capture and semantic producer identity all match. Equality of occurrence IDs or hashes alone is never proof. Eligible LOCAL may reuse previously authenticated retained raw, manifest and proof rows per SCIP document, keyed by SHA-256 (empty domain) of that document's original length-delimited `Index` field-2 payload bytes paired with its authenticated source hash, under the selected-version, capture, producer and extraction-context guards. Complete bounded admission persists this internal derived-state identity for each unique capture/language/path; parsed reserialization, artifact-wide hashes and canonical fact digests cannot substitute for the raw document digest. Unchanged eligible documents are not re-decoded, re-hashed or fully reloaded for source association, but each new `derivedFrom` still resolves unique original proof ID/kind/full digest. A narrow witness-aware final validator checks actual changed measurements and the complete combined output without a fabricated complete source map; new admission, FULL, raw replacement and context invalidation retain complete authentication and validation. Build one LOCAL measured index from changed/new/invalidated documents only and look up current target declarations selectively. Rejoin changed, added, moved, deleted or otherwise invalidated source associations against measured r2; if complete reusable inputs are missing or inconsistent, take FULL fallback or typed failure, never infer an association. A witnessed rejoin that exceeds a resource bound (`LimitExceeded`) also takes the FULL fallback ([#826](https://github.com/SquashMerge/trellis/issues/826)); only a failure of FULL itself is the producer's terminal `selected raw capture unavailable` disposition. An unchanged source association never carries its old final target decision, provenance or binding: recheck current destination target existence and uniqueness, including deletion and restoration, then mint fresh r2 provenance and associations with the r2 target revision and authenticated original raw proof/basis. Native candidate validation still aborts publication rather than becoming a producer failure, and rejoin remains inside the atomic native/semantic transaction. The captured `SemanticBasis(revisionId=r1)` remains unchanged; a verified `derivedFrom` is its **only** r2 provenance self-match exception. Ordinary rejoined r2 facts with r1 basis are `possiblyStale` under freshness rule 2 whenever a compared input differs (since #1327, a document of the producer's languages, or the toolchain, config, dependency or producer; a change confined to other languages leaves them `fresh`); a `possiblyStale` one cannot expand even with direct dispatch, and keep `staleTarget=false` for a verified internal target; no `staleTarget=true` example or warning is admitted. The separately validated retained-run re-admission [exception](#retained-readmission-freshness-650) may instead publish fresh destination proofs under its narrower source/context comparisons; it never changes historical proofs.

*Amended by [#2063: invalid documentation text](../amendments/contract-v1/2063-invalid-documentation-text.md).*

**Whole-document source-failure scope (owner ruling 2026-10-25).** The whole-A failure rule applies only to claims that authored a captured r1 semantic association. A valid authenticated occurrence unmatched at both r1 and r2 stays explicitly `unmatched`/skipped and does not fail A. A claim that authored an r1 association still fails all of A if its r2 source anchor is missing or ambiguous. No other rejoin rule changes. See the [owner ruling on #334](https://github.com/SquashMerge/trellis/pull/334#issuecomment-6402339896) and [#89](https://github.com/SquashMerge/trellis/issues/89#issuecomment-6402340238).

A changed B document does not itself rejoin. A dependent A fact may retarget B only if B's r2 native measurements contain **exactly one** compatible declaration whose stable syntax ID equals the captured internal target's verified ID; merely spelling the old ID or guessing by name is not verification. If missing or nonunique, omit only facts in A that depend on B, retain independent A facts, emit A `partial` with true `observedRoles` and diagnostic; never invent external/dangling fallback. Genuine producer-external targets stay external. #47 latest-eligible prior `complete|partial` declaration history remains limited to returned declarations, the same producer/document and verified stable ID after r2 `failed|omitted`; no old occurrence associations or old calls are applied. Changed source bytes yield `stale` **historical** provenance only. #52 revision covers native extraction and source/toolchain/config/dependency, not semantic artifact/producer. #52 warnings-v1 stays unchanged: selected failed/partial yields `coverageIncomplete`; any returned possibly-stale evidence yields `(staleEvidence,null)`, stale history yields `(staleEvidence,provenanceId)`, and omitted alone is not incomplete. No `staleTarget` warning in v1. #40 traversal and #41 integration are separate gates.

### Generated batches (#21 amendment, owner ruling 2026-10-30 (#21))

Trellis writes a batch itself in two flows: a producer run (`trellisRun`) and an owner-configured artifact pickup (`ownerPickup`). Both go through the same closed admission, the same artifact validation and the same single compare-and-swap publication as an external batch; only the input root and the project-root spelling differ.

**`generation`.** Every descriptor carries the required, nullable field `generation` (owner ruling 2026-10-30 (#21)): `null` for a batch Trellis did not generate, a closed object for one it did. Like every other descriptor key it must be present, so a descriptor without it fails the closed grammar (`invalid_request: closed descriptor`). `formatVersion` stays 1: the closed grammar itself rejects the old shape, and the format is pre-release. Every key of the object is required and unknown keys are rejected: `origin` (`trellisRun` or `ownerPickup`), `generationId` (32 lowercase hex characters, the run's `runId` for a run), `trustProfile` (`restricted`, `trusted` or null; null exactly for `ownerPickup`), `runtime` (a list of `{name, sha256}`, sorted by name, unique), `observed` and `asserted`. Each of the last two is a list of components drawn from `source`, `config`, `dependencyManifests`, `producerVersion`, `producerExecutable`, `runtime` and `externalInputs`; together they partition all seven. `runtime` is non-empty exactly when `runtime` is observed, and empty exactly when it is asserted. "Observed" means Trellis itself wrote, hashed or verified the component the producer consumed; "asserted" means it did not. `externalInputs` is always asserted.

*Amended by [#1840: the optional `residentFallback` key](../amendments/mcp-readonly-pilot-contract/1840-resident-fallback.md#the-batch-records-the-fallback).*

| Origin and producer | observed | `runtime` |
|---|---|---|
| `trellisRun`: scip-typescript | source, config, dependencyManifests, producerVersion, runtime | `[node]` |
| `trellisRun`: scip-java, pyrefly, rust-analyzer | source, config, dependencyManifests, producerVersion, producerExecutable | `[]` |
| `trellisRun`: test stub | source, config, dependencyManifests | `[]` |
| `ownerPickup`: any producer | none | `[]` |
| external (`generation` null) | none: the components are the submitter's assertion | n/a |

*Amended by [#1506: Pyrefly replaces scip-python as the Python producer](../amendments/0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md).*

Every component not observed is asserted. `generation` enters neither `Revision.id`, `SemanticBasis`, `factDigest`, `capturedProofId` nor `artifactHash`, and changes no freshness rule.

**Producer version of a run** (ratified by the owner 2026-11-15, #1126). A `trellisRun` descriptor with `producerExecutable` observed records as `producer.version` the `ToolInfo.version` of the artifact its hash-verified executable wrote, or the pin's version text when the artifact carries none. Admission checks every other `producer` field of such a descriptor against the pin exactly and requires a non-empty `version`. Every other descriptor must equal the pin in every field, `version` included ([Decision 0017, Amendment 8](decisions/0017-conformance-corpus-storage-and-producers.md)).

**Origin rule.** The queue row, not the descriptor, says where a batch came from. An external import requires `generation` to be null. A generated import requires a non-null `generation` whose `origin` and `generationId` equal the job's. Anything else is `invalid_request: generation origin`. Only the daemon-internal submit path creates a generated job; the external `semantic_import` operation refuses an `origin` or `generationId` key.

**Input root and project root.** An external import reads the workspace and binds `metadata.projectRoot` to `file://<workspace>`. A generated import reads its private generation directory, which the worker derives from the job's origin and `generationId`; no caller-supplied path is a root. A pickup binds to `file://<workspace>` or the same with one trailing `/`. A run binds to `file://<run directory>/worktree`, with or without one trailing `/`. The artifact's own `Metadata.project_root` must be empty or equal the descriptor's value.

**Store reuse.** Reuse re-binds a stored batch with the workspace identity, not a caller path. It accepts every spelling admission accepts for the descriptor's origin: a null `generation` gives the workspace spelling; `ownerPickup` gives both workspace spellings; `trellisRun` gives the retained `metadata.projectRoot`, but only when it ends in `/producers/<root-key>/runs/<generationId>/worktree` (with at most one trailing `/`). Reuse then decodes each original artifact against the retained project root.

**Strict basis rule.** A generated batch is bound to the revision its generator read. After the owner drains accepted watcher intent and rechecks the head, and before the capture is admitted for publication, the head native revision must equal `descriptor.sourceRevision`; otherwise the request is terminal `stale_basis: head revision changed`. This repeats on every revision-conflict retry. External imports keep the existing rejoin behavior. Owner amendment #650 (2026-11-03): automatic recovery of an already successfully published, still-retained original `trellisRun` is the sole exception. After the owning preclaim gate, exact original generated options and producer must match the successful retention slot and the head must need re-import. Normal full batch admission still binds the original descriptor, source/coverage pages, artifact bytes and captured native/config context. Recovery binds once to the validated destination head only if its complete source inventory matches the admitted original source pages one-to-one (source set, language, path, content hash and byte length). The join retains the original captured side; publication keeps the normal destination CAS. Any later native movement is terminal `stale_basis: head revision changed`; changed source pages are terminal `stale_basis: retained source pages no longer match`. There is no descriptor remint, producer rerun, terminal-row reversal or new retry loop. The existing worker may admit a separate retained request for a later native identity; each request binds once, and an unchanged identity cannot repeat a refused attempt. Fresh generated imports retain the strict original basis rule.

*Amended by [#1416: delta batches and inherited documents](../amendments/contract-v1/1416-delta-batches.md): a delta's base must also still be selected.*

## Records and bindings

[Decision 0011](decisions/0011-test-production-declaration-role.md) requires `Declaration.role` on every measured native and normalized declaration. The producer classifies a declaration as test if its #167 test-convention path, a supported syntax marker, or an enclosing test declaration makes it test; otherwise it is production. Rust `cfg(test)` and a direct `test` operand in `cfg(all(test, …))` mark test; `cfg(any(test, …))`, `cfg(not(test))`, and `cfg(feature = "test-support")` do not mark test by themselves. Rust `#[test]` and path-qualified final `::test` attributes mark test. Java JUnit/TestNG test-method annotations and Python `test_*` functions or `Test*` classes in test-convention files mark test; JavaScript/TypeScript use paths only. Classification is not part of identity. The required lowercase values `test` and `production` are unrelated to the evidence-role `Role` enum above. A producer-version change rebuilds the disposable index without migration.

| Record.field | Type / nullability | Invariant | Failure or disposition |
|---|---|---|---|
| `Declaration.syntaxId` | `SyntaxId` | Equals descriptor algorithm. | Digest mismatch invalidates artifact. |
| `.document` | `DocumentKey` | Containing admitted document. | Dangling/mismatch invalidates artifact. |
| `.revisionId` | `Text` | Containing revision. | Mismatch invalidates artifact. |
| `.kind` | `Kind` | Agrees with key/header. | Disagreement invalidates declaration. |
| `.name` | `Text?` | Named declarations non-null; anonymous/module null. | Wrong nullability invalid. |
| `.lookupKey` | `Text?` | Non-null exactly when name is non-null, derived by language rule. | Wrong derivation/nullability invalid. |
| `.role` | `test \| production` | Required measured declaration classification under [Decision 0011](decisions/0011-test-production-declaration-role.md); distinct from the evidence `Role` enum. It is outside the key, `syntaxId` and `lookupKey`. | Missing or unknown role invalidates the declaration. |
| `.ancestors` | `Key[]` | Outermost to immediate parent. | Wrong order/key invalidates ID. |
| `.key` | `Key` | Current declaration key. | Inconsistent descriptor invalid. |
| `.range` | `Range` | Contains nameRange; only empty module may be empty. | Invalid range rejects artifact. |
| `.nameRange` | `Range?` | Named declarations have contained range; anonymous/module null. | Wrong cardinality/range rejects artifact. |
| `.header` | `Header` | Kind/name agree; measured projection only. | Disagreement rejects record. |
| `.provenanceId` | `Text` | Native measured-syntax provenance. | Dangling/wrong kind invalidates artifact. |
| `SymbolKey.scheme` | `scip` | Fixed v1 scheme. | Other scheme invalid. |
| `.symbol` | `Text` | Opaque nonempty semantic spelling. | Empty invalid. |
| `.scope` | `global \| document \| target` | Controls document field. `target` (owner ruling 2026-10-30, #394) scopes a non-local symbol to one Cargo target; see [Cargo target namespaces](#cargo-target-namespaces). | Other value invalid. |
| `.document` | `DocumentKey?` | Required for document scope (the containing document) and target scope (the target's Rust crate-root document); null for global. | Wrong combination invalid. |
| `Symbol.key` | `SymbolKey` | Unique symbol key per namespace in producer artifact: a target-scoped key is unique within its Cargo target, and a global key is unique across the artifact, target-scoped keys of the same spelling included (owner ruling 2026-10-30, #394). | Conflicting duplicate invalidates artifact. |
| `.displayName` | `Text?` | Display only; never identity/lookup proof. | Invalid text rejects record. |
| `.declarations` | `Target[]` | Unique targets; empty means external/unlocated, never local evidence. | Duplicate target invalid. |
| `.provenanceId` | `Text` | Resolves to semantic provenance. | Dangling invalidates artifact. |
| `Target.kind` | `internal \| external` | Selects exactly one variant. | Mixed/incomplete variant invalid. |
| internal `.syntaxId` | `SyntaxId` | In the answer source set, at the revision of the containing fact or binding (the answer snapshot for current facts). | Dangling or other-source target cannot be internal. |
| internal `.document` | `DocumentKey` | Matches syntax declaration. | Mismatch invalid. |
| internal `.revisionId` | `Text` | Equals the revision of the fact or binding that contains it (v1); matches answer snapshot when current. | Any other revision is invalid. A historical fact's target keeps that fact's revision, labelled with derived freshness, never promoted. |
| external `.symbol` | `SymbolKey` | Explicit external boundary, including other source sets in v1. Never target-scoped: a Cargo target is a namespace inside the artifact (#394). | Missing or target-scoped key invalid. |
| `DeclarationBinding.syntaxId` | `SyntaxId?` | Exact declaration-name join has its one ID; non-exact is null. | Wrong join/cardinality invalid. |
| `.symbols` | `SymbolKey[]` | Exact binding has at least one explicit unique symbol; non-exact diagnostic evidence may be empty. | Exact empty list invalid. |
| `.join` | `Join` | Declaration-name candidate family. | Incompatible join invalid. |
| `.provenanceId` | `Text` | Producer-specific semantic evidence. | Producers are never silently merged. |
| `TypeRelationship.kind` | `extends \| implements \| overrides` | Actual supported relationship. | Name match cannot create it. |
| `.source` | `Target` | Internal; direction subtype→base, implementing type→interface/trait, overriding→base member. | External source/direction error invalid. |
| `.target` | `Target` | Supported target. | Dangling internal target invalid. |
| `.provenanceId` | `Text` | Independent semantic proof. | Missing proof excludes record. |

*Amended by [#1490: a merged reference cites its claim by content](../amendments/contract-v1/1490-merged-reference-cites-by-content.md).*

*Amended by [#1602: a symbol key the producer shares is left out, not the artifact](../amendments/contract-v1/1602-shared-symbol-keys.md).*

A syntax ID and a semantic symbol remain distinct. Never substitute a symbol spelling for a syntax ID. Type relationships are not call edges.

### Cargo target namespaces

**Owner ruling 2026-10-30 (#394).** Each Cargo target (library, binary, build script, example, test or bench crate) is its own symbol namespace, so a key rust-analyzer repeats across targets (`crate/`, `main().`) names a distinct symbol in each. A target is derived only from authenticated inputs: the `Cargo.toml` files the native capture retained in the revision's config inputs (the root manifest and every nested one above a Rust source, covered by `configHash`), Cargo's target rules (`[lib]`, or `src/lib.rs` unless `autolib = false`; `[[bin]]`, `src/main.rs`, `src/bin/*.rs` and `src/bin/*/main.rs`; `package.build` or `build.rs`; `examples/`, `tests/` and `benches/` with the same `*.rs` and `*/main.rs` discovery; explicit `path` entries; the `auto*` flags and the edition-2015 rule), and the captured source bytes. A Rust document belongs to the target whose crate root reaches it through out-of-line `mod` declarations (with rustc's `mod.rs` and `#[path]` directory rules) or literal `include!` paths. A document reached by no target or by more than one, a crate root shared by two targets, and every document of a package whose manifest or module declarations cannot be followed exactly (unreadable manifest, `cfg_attr` paths, `#[path]` on inline modules, file modules declared in blocks or inside macro invocations, a declared module whose file was not captured, a module found as both `name.rs` and `name/mod.rs`) has no target; its symbols keep the global key, never a guessed target. A known conservative limit: macros are not expanded, so a `mod name;` inside a macro invocation (`cfg_if!`) leaves its whole package without targets. If any retained `Cargo.toml` is skipped without reading because it exceeds the config input cap, every document of the workspace has no Cargo target: its unknown explicit target paths can cross package directories, so even another readable package cannot prove unique ownership. Target assignment recovers when that manifest is readable again.

*Amended by [#1614: modules declared inside `cfg_if!` are followed for Cargo targets](../amendments/contract-v1/1614-cfg-if-modules.md).*

Admission records a determined target in each claim's envelope as `cargoTarget: {kind, package, root, version}` (`kind` one of `lib`, `bin`, `build`, `example`, `test`, `bench`; `package` the manifest's `[package] name`; `root` the crate-root path; `version` the manifest's literal `[package] version`, or null when it has none or inherits it), so `factDigest` and `capturedProofId` of the same raw fact differ between targets. Envelopes without a target, every non-Rust envelope included, are unchanged. Batch staging, the in-memory join and stored-original rejoin read the same manifests and sources and admit identical envelopes. A target's definitions and symbol information define `{scope: target, document: crate root}` keys; a local symbol stays document-scoped. A use resolves to its own target's key when that target defines the key, else to the one library target that defines it and whose package rust-analyzer's key names (the only kind of target another can depend on): when the key carries a package, its name must equal that library's manifest `[package] name`, and its version the manifest version when the manifest states one; else to the global key. A use in a document without a target resolves to a library's key only when that library is the one target defining the key and its package matches the key the same way (the document may belong to a target defining the same key), else to the global key. A key is unique within its namespace: two documents of one target giving it, or a global key equal to any target-scoped key, still invalidate the artifact (`duplicate semantic symbol key`).

*Amended by [#1602: a symbol key the producer shares is left out, not the artifact](../amendments/contract-v1/1602-shared-symbol-keys.md).*

*Amended by [#1817: an undefined name in the checkout's own crates is not external](../amendments/contract-v1/1817-undeclared-module-paths.md).*

## Measured anchor joins

| Record.field | Type / nullability | Invariant | Failure or disposition |
|---|---|---|---|
| `MeasuredAnchor.document` | `DocumentKey` | Exact evidence document. | Mismatch invalid. |
| `.revisionId` | `Text` | Exact evidence revision. | Mismatch invalid. |
| `.contentHash` | `Hash` | Exact bytes used for coordinate conversion. | Mismatch is stale/invalid, never fuzzy join. |
| `.range` | `Range` | Converted UTF-8 scalar-boundary span. | Invalid conversion rejects artifact. |
| `.kind` | `declarationName \| callee \| invocation \| reference` | Selects compatible measured candidate family. | Incompatible family invalid. |
| `Join.anchor` | `MeasuredAnchor` | Exact tuple and span. | No enclosing/name/overlap fallback. A use occurrence's SCIP `enclosing_range` is an invocation witness only when it encloses the occurrence's own range and exactly joins a measured invocation; that invocation must then be the same call as the exact callee span. One that does not enclose it (rust-analyzer gives a same-document reference its target definition's range) is no witness, and the exact callee span alone decides (#394, for owner confirmation). Under owner ruling 4 (2026-10-30, #394), refining #453's "if present, it must join the same call", an enclosing range that does not exactly join an invocation (unmatched or ambiguous) is treated as **absent**: it authors no invocation join, and the exact callee span alone decides. There is still no name, enclosing-scope or overlap fallback. A recursive call's rust-analyzer range is its target's own definition, which encloses the reference but joins no invocation, so the recursive call binds at its exact callee span. |
| `.status` | `exact \| ambiguous \| unmatched \| unsupported` | Cardinality below. | Impossible combination invalid. |
| `.candidateIds` | `(SyntaxId\|OccurrenceId)[]` | Sorted unique; exact=1, ambiguous≥2, unmatched/unsupported=0; family matches kind. | Wrong cardinality/order/family invalid. |
| `.diagnostic` | `Text?` | Null allowed only for exact; required for every non-exact join. | Wrong nullability invalid. |
| `Call.id` | `OccurrenceId` | Derived occurrence identity. | Mismatch invalid. |
| `.ownerSyntaxId` | `SyntaxId` | Owning executable container: module, namespace, type, implementation, function, method, constructor or anonymousFunction; the innermost one enclosing the invocation ([call and control owners](#owner-ratified-call-and-control-owners-801)). | Dangling owner, non-container owner, or an owner with a nested executable container around the invocation invalid. |
| `.ordinal` | `UInt` | Document-version-local call ordinal under owner. | Duplicate/out-of-order identity invalid. |
| `.document` | `DocumentKey` | Owner document. | Mismatch invalid. |
| `.revisionId` | `Text` | Containing (published or answered) revision; not part of occurrence identity. | Mismatch invalid. |
| `.range` | `Range` | Measured invocation. | Invalid/duplicate native occurrence rejects artifact. |
| `.calleeRange` | `Range?` | When present, lies inside invocation. | Outside range invalid. |
| `.spelling` | `Text?` | Measured spelling; null is allowed. | Never infer spelling. |
| `.regionIds` | `OccurrenceId[]` | Unique containing control regions in adapter-defined containment order. | Dangling/wrong owner invalid. |
| `.provenanceId` | `Text` | Native measured syntax. | Wrong provenance invalid. |
| `ControlRegion.id` | `OccurrenceId` | Control-kind occurrence identity. | Mismatch invalid. |
| `.ownerSyntaxId` | `SyntaxId` | Innermost executable container enclosing the region, as for `Call`; same owner for parent chain. | Mismatch invalid. |
| `.ordinal` | `UInt` | Control ordinal under owner. | Invalid ordering/duplicate invalid. |
| `.document` | `DocumentKey` | Owner document. | Mismatch invalid. |
| `.revisionId` | `Text` | Containing revision; not part of occurrence identity. | Mismatch invalid. |
| `.kind` | `Text` | Actual adapter syntax-kind, not invented runtime construct. | Empty/invented value excluded. |
| `.range` | `Range` | Measured region. | Invalid range rejects artifact. |
| `.parentId` | `OccurrenceId?` | Same owner/document-version parent containing child; no cycle. | Dangling/non-containing/cyclic parent invalid. |
| `.arm` | `Text?` | Actual measured arm label when available. | Never fabricate. |
| `.provenanceId` | `Text` | Native measured syntax. | Mismatch invalid. |
| `Reference.id` | `OccurrenceId` | Reference occurrence identity. | Mismatch invalid. |
| `.ownerSyntaxId` | `SyntaxId` | Owning declaration/module. | Dangling invalid. |
| `.ordinal` | `UInt` | Reference ordinal under owner. | Duplicate/out-of-order invalid. |
| `.document` | `DocumentKey` | Owner document. | Mismatch invalid. |
| `.revisionId` | `Text` | Containing revision; not part of occurrence identity. Its semantic resolution and targets are valid only at this revision. | Mismatch invalid. |
| `.range` | `Range` | Exact measured reference. | Invalid range rejects artifact. |
| `.spelling` | `Text` | Exact measured identifier spelling. Lookup decoding/normalization affects only `lookupKey`. | Invalid text rejects record. |
| `.lookupKey` | `Text` | Language-specific lookup transform. | Wrong transform invalid. |
| `.site` | `declaration \| use` | Actual site. | Mismatch with role invalid. |
| `.roles` | `Role[]` | Nonempty unique, enum ordered, applicable. | Bad role set invalid. |
| `.resolution` | `Resolution` | Cardinality below. | Impossible combination invalid. |
| `.declaredTarget` | `Target?` | Resolution cardinality below. | Impossible combination invalid. |
| `.candidates` | `Target[]` | Distinct sorted candidates per resolution. | Wrong count/order invalid. |
| `.provenanceId` | `Text` | Semantic producer evidence. | Dangling invalid. |

Exact joins require exact source set, document, revision, content hash and span with one compatible measured candidate. UTF-16 or scalar offsets are first converted against the exact source. An enclosing definition, same name, overlapping span, or reference role is insufficient. Ambiguous, unmatched, and unsupported evidence remains explicit.

*Amended by [#1684: admit a separate producer reference inside one recorded native gap](../amendments/contract-v1/1684-producer-references-in-native-gaps.md#admission-and-proof).*

*Amended by [#1690: a producer call inside one recorded call gap is not an exact join](../amendments/contract-v1/1690-producer-calls.md#producer-calls).*

Join checks are concrete and count distinct compatible measured candidate IDs, not producer facts. A declaration-name anchor on exact bytes whose span equals only measured declaration `S1` is `{status:exact,candidateIds:[S1],diagnostic:null}` and can install a declaration binding. Two producer facts at that anchor that both map to `S1` still yield the same exact join with `[S1]`; their separate provenance is preserved. If the exact anchor instead matches distinct compatible measured declarations `S1` and `S2`, the join is `{status:ambiguous,candidateIds:[S1,S2],diagnostic:"two distinct compatible measured declarations"}` and installs no binding. No compatible measured candidate gives `unmatched` with `[]` and a diagnostic; an unavailable position convention gives `unsupported` with `[]` and a diagnostic. A UTF-16 offset that splits a surrogate pair cannot be converted to a scalar-boundary UTF-8 range: it is an invalid location and atomically rejects the artifact, not an ambiguous or unsupported join.

Join cardinality and semantic resolution are separate. After the one-candidate exact join to `S1`, compatible facts from the selected producer may agree on one semantic target `T1`, yielding a resolved binding to `T1`. If preserved facts with distinct provenances instead assert contradictory exact semantic targets `T1` and `T2`, the measured join remains `{status:exact,candidateIds:[S1],diagnostic:null}`, while resolution becomes `{resolution:ambiguous,declaredTarget:null,candidates:[T1,T2]}`. It is the contradictory target binding, not the number of producer records, that makes resolution ambiguous.

## #279 amendment: native identifier-site candidates

**Status: ratified by the owner, 2026-10-24.** This section defines native-v9's reference inventory, ownership and narrow import-alias declarations. It distinguishes native measured candidates from the semantic `Reference` record above; it adds no semantic roles, resolution, targets, dispatch or invocation merely because an identifier exists.

A native reference candidate carries `{id,ownerSyntaxId,ordinal,document,revisionId,range,spelling,lookupKey,provenanceId}`. These use the existing occurrence, syntax, document, revision, range and lookup types. Spelling is the exact identifier source bytes; provenance is native `measuredSyntax` with no semantic basis. The native producer measures these candidates from its already parsed tree, outside opaque syntax, without a second parser in the capture adapter, whole-source name scanning or reconstruction from SCIP.

| Language | Admitted parser-proved identifier leaf kinds and sites |
|---|---|
| Java | `identifier`, `type_identifier`: declaration names, value/member uses, callees, types and dotted import names, including the final identifier of `this::target` / `Type::target`. |
| Rust | `identifier`, `type_identifier`, `field_identifier`: declaration names, value/member uses, callees, paths, types and use-tree names, including explicit import aliases. |
| Python | `identifier`: declaration/binding names, value/attribute uses, callees, dotted imports, aliases and annotations. |
| JavaScript | `identifier`, `property_identifier`, `shorthand_property_identifier`, `shorthand_property_identifier_pattern`: declaration/binding names, value/member uses, callees, import/export identifier specifiers and aliases, and class/type uses already valid JavaScript; no TypeScript syntax. |
| TypeScript | `identifier`, `property_identifier`, `shorthand_property_identifier`, `shorthand_property_identifier_pattern`, `type_identifier`: as JavaScript, plus type names. |

*Amended by [#1493: the `self` leaf of a Rust use list is a reference candidate](../amendments/contract-v1/1493-use-list-self-leaf.md): native-v21 also admits the `self` of `use a::b::{self, C}`.*

A candidate describes a lexical site, not a read or definition. Exclude comments, string/template literal text and escape subnodes, regex text, Rust lifetimes/labels/metavariables and opaque macro/attribute token-tree contents (allowlisted expression macros are not opaque; see the [#519 amendment](#519-amendment-rust-expression-macros)), JavaScript and TypeScript private identifiers and keyword property tokens. Visit parsed interpolation expressions normally. A kind outside this list is neither a candidate nor a gap merely because it exists. Semantic sites and roles still require their existing exact joins and authenticated producer proof.

**Ownership.** At an exact measured declaration name, the candidate has that declaration-name anchor's owner: its lexical parent, or itself when no parent exists (`parentRef ?? self`). All other candidates inherit the existing call/control executable-container owner at that source site. A nested executable container owns body/header use sites, but its own name belongs to its lexical parent. A parameter name belongs to its measured declaration's parent. Variable/parameter declarations do not take ownership of initializer calls or ordinary uses; implementing references must not change call/control ownership. A semantic declaration-site reference uses this same declaration-name anchor owner, not an independently chosen owner equal to the named declaration.

**Identity and semantic subsets.** Deduplicate owner/range candidates during native collection, order by `(start,end)` independently for each document/owner (candidates inside a measured Rust expression macro after the others, under the [#519 amendment](#519-amendment-rust-expression-macros)) and assign contiguous `kind:"reference"` ordinals before semantic producer joins. Published duplicate native owner/kind/range rows are still invalid. Use existing `occ:v2`; native-v9 is a producer-version change, not a new identity domain. Semantic references must be exact members of this full native inventory and retain its IDs and ordinals even if one producer reports only a later candidate or different producers report different subsets. Never renumber a semantic subset or infer identity from producer record order.

**Narrow alias declarations.** Add measured `kind:"alias"` declarations only for JavaScript `import {original as local} from "module"` with identifier `original` and identifier `local`, and Rust `use path::original as local`, including a `use path::{original as local}` leaf, and TypeScript `import {a as b}`, `import type {a as b}` and `import {type a as b}` specifiers under the same rule. A TypeScript `type` alias declaration is `alias`, as Rust `type` is, including a trait's associated type ([#1234 amendment](#1234-amendment-rust-enum-variants-and-associated-types)). Name and name range are exactly `local`; declaration range is the containing import-specifier / use-as clause; parent is the existing lexical declaration/module; no signature is added. Keep imported-name and alias identifier candidates. The `local` reference candidate belongs to the declaration's parent, matching its declaration-name anchor. No alias role or target is inferred. JavaScript default/namespace imports, string-named imports and re-export aliases, and Rust glob imports / `as _`, gain no alias declaration under this rule. Other admitted identifiers there remain lexical candidates. Python alias candidates are allowed, but no new Python alias-declaration family or exact alias anchor is claimed.

## #519 amendment: Rust expression macros

**Status: owner ruling, 2026-10-31 ([#519](https://github.com/SquashMerge/trellis/issues/519)); recorded in [Decision 0019](decisions/0019-rust-expression-macro-measurement.md).** This section defines native-v12's Rust macro measurement. It amends the opaque-macro rules of the two #279 amendments above for an allowlist; join, binding and coverage rules are unchanged.

**Allowlist and parsing.** The native producer measures the token tree of `assert`, `assert_eq`, `assert_ne`, `debug_assert`, `debug_assert_eq`, `debug_assert_ne`, `ensure`, `bail`, `anyhow`, `format`, `format_args`, `write`, `writeln`, `print`, `println`, `eprint`, `eprintln`, `panic`, `unreachable`, `todo`, `vec` and `dbg`, invoked by bare name or by a `std::`, `core::` or `alloc::` path (`anyhow::` for `ensure`, `bail` and `anyhow`), matched by parsed path segments regardless of whitespace or comments between them. It re-parses the token tree's own bytes, at their exact offsets in the document, as one comma-separated argument list, or as an array expression for `vec` (including `[x; n]`). A token tree that does not parse without error or missing nodes stays one opaque whole-invocation gap, with no partial guessing.

**Measurement.** Inside a measured macro, declarations, calls, control regions and reference candidates follow the ordinary rules, spans, owners and regions of this contract; the macro path yields ordinary reference candidates. The format string (argument 1 of `format`, `format_args`, `print`, `println`, `eprint`, `eprintln`, `panic`, `unreachable`, `todo`, `bail` and `anyhow`; argument 2 of `write`, `writeln`, `assert`, `debug_assert` and `ensure`; argument 3 of `assert_eq`, `assert_ne`, `debug_assert_eq` and `debug_assert_ne`) is never measured, and is a gap when it names an argument (an implicit `{name}` capture, a `{name}` named argument or a `name$` width or precision; a non-raw literal is judged by its decoded value, so an escaped brace such as `\u{7b}` counts, and an undecodable escape keeps it opaque). The name of a `name = value` argument after the format string is a gap; its value is measured. Nested opaque macros and attributes are their own gaps. A measured macro has no gap of its own.

**Opaque.** Every other macro (including `json`, `matches`, `select`, `params`, user and unknown macros), `macro_rules!` bodies and attributes stay opaque exactly as above, and so does an allowlisted macro that does not fit the per-document bounds: a re-parse byte budget of eight times the document length plus 64 KiB, and the existing visit and depth bounds, reserved for the whole expansion before any fact is recorded. Expansion never fails a document.

*Amended by [#1684: references in the remaining Rust macro gaps](../amendments/0019-rust-expression-macro-measurement/1684-producer-references-in-native-gaps.md).*

**Ordinals and identity.** Allowlisted macros are measured after the document's ordinary walk. Within each document, owner and kind, facts inside an outermost measured macro (one of the report's `macroExpansions`) take their ordinals after the owner's other facts; each group is ordered by `(start,end)`. Sibling declaration ordinals follow the same rule. Under one native producer version and extraction context, every declaration, call, control region and reference outside the measured macros therefore keeps its syntax ID, `occ:v2` ID, owner and ordinal with or without expansion. A `macroExpansions` entry is a nonempty scalar-boundary span of a Rust document; entries are strictly ordered and disjoint.

Other binding sites without a measured declaration remain candidates, but cannot acquire `definition` or `alias` from a guessed declaration-name join. The corpus alias role stays required for JavaScript, TypeScript and Rust ([Decision 0017 Amendment 7](decisions/0017-conformance-corpus-storage-and-producers.md#amendment-7-2026-11-07-typescript-corpus)), exempt for Java and Python under [Decision 0017 Amendment 1](decisions/0017-conformance-corpus-storage-and-producers.md#amendment-1-2026-10-23-outcome-floors). Python's applicable language role is not proof that its pinned producer supplies an exact alias anchor. No reference or alias floor is changed.

## #1234 amendment: Rust enum variants and associated types

**Status: owner ruling 2026-11-19 ([#1234](https://github.com/SquashMerge/trellis/issues/1234), option 2).** This section amends the native declaration inventory for native-v20. rust-analyzer's SCIP definitions of an enum variant and of an associated type need an exact native declaration to bind; an enclosing definition (the enum, the trait) is insufficient. Join, binding and coverage rules are otherwise unchanged.

- **Enum variants.** Each `enum_variant` of a Rust `enum` (unit, tuple or struct-like) is a measured declaration of the new closed kind `variant`. Its name and name range are the variant identifier, its declaration range is the whole variant (`Metal(u8)`, `Gpu { n: u8 }`, `A = 1`), and its parent is the enum's `type`. Its header has the variant's own modifiers (a written visibility) and no type parameters, parameters, result type or bases. Sibling ordinals follow the usual rule. The identifier is also a reference candidate, owned by the enum like every declaration-name candidate.
- **Ownership.** A `variant` is not an executable container ([call and control owners](#owner-ratified-call-and-control-owners-801)): a call or control region in a discriminant expression (`A = f()`) stays owned by the enum. A struct-like variant's fields are `field` declarations whose parent is the variant, so their syntax IDs change from the enum-parented native-v19 ones; there is no backward compatibility.
- **Associated types.** A trait's associated type (`type Op;`, with or without bounds, a `where` clause or generic parameters) is an `alias` declaration, as an `impl`'s `type Op = …;` already is. Its name and name range are the type identifier, its declaration range is the whole item, its parent is the trait's `type`, and its header measures its generic parameters as `Header.typeParameters`. No bound or target is a header field.
- **Kind check.** A native `variant` accepts `EnumMember` (12) under the [#473 rule](#dispatch); a native `alias` already accepts any stated kind, including the `AssociatedType` (3) rust-analyzer 1.98.1 states for trait and impl associated types.
- **Consumers.** The graph projection has a matching `variant` node kind. `variant` joins the closed `Kind` of the MCP output schemas, a `toolVersion` change ([MCP amendment](../mcp-readonly-pilot-contract.md#amendment-1234-rust-enum-variants)); `trellis_find_symbols` ranks it with fields. The browser's Files outline lists variants as members of their enum, and a struct-like variant's fields under the variant. No other language measures enum members as declarations: TypeScript enum members and Java enum constants stay non-declarations.

## TypeScript amendment (#683; [Decision 0020](decisions/0020-typescript-language.md))

**Status: owner-ratified 2026-11-07.** `typescript` documents are `.ts`, `.tsx`, `.mts` and `.cts` paths. A declaration-only document (`.d.ts`, `.d.mts`, `.d.cts`) measures declarations, headers and reference candidates outside function bodies, and no calls or control regions; an accepted body is skipped without a gap. Its role follows the test-convention path rule like any document. `.tsx` uses the tree-sitter-typescript `tsx` grammar; other paths use the `typescript` grammar. Native measurement does no type checking or inference. Measured constructs:

| Construct | Native measurement |
|---|---|
| class, class expression, abstract class | `type`; `abstract` in `Header.modifiers` |
| interface; property/method signatures | `type`; `field` / `method`; call, construct and index signatures are not declarations |
| enum | `type`; members are not declarations |
| type alias | `alias` |
| `namespace N`, `namespace A.B.C`, `module N`, `declare module "m"` | `namespace` named `N` / `C` / `N` / `m`; `declare global` declares nothing |
| function and method overload signatures, abstract methods, ambient functions | `function` / `method` per signature, sibling ordinals in source order; no overload discriminator |
| generics | `Header.typeParameters`; no `typeParameter` declarations; `f<T>()` and `new C<T>()` are calls |
| decorators | `@d(…)` is a call owned by the innermost executable container; `@d` is a reference |
| parameter properties | `field`, parent the constructor; other parameters are not declarations |
| typed members | `field`/`method`; `Parameter.type` and `resultType` are the annotated type without `:`; `accessibility_modifier` and `override_modifier` are modifiers |
| type-only imports/exports, `import = require`, `import A = N.B` | no declarations except the narrow alias rule |
| `as`, `satisfies`, `!`, `<T>x`, instantiation expressions; JSX | no facts of their own; contained calls are measured |
| import types in type syntax: `typeof import("m")`, `import("m").T` | not calls (types are erased); a dynamic `import("m")` expression is a call |
| `Header.bases` | empty, as for JavaScript |

**Grammar limits (pinned tree-sitter-typescript 0.23.2).** `export type * from "m"` is not parsed: the grammar accepts only `export type { … }`, so a document containing it gets a recovered-parse gap (partial coverage with a diagnostic) instead of complete measurement. A decorator written before `export` (`@sealed() export class M`) is a child of `export_statement`, so its call is owned by the enclosing file module, the innermost executable container; decorators on non-exported classes, and on members and parameters, are owned by the class or method. This paragraph is owner-ratified 2026-11-08 under the [call and control owner ruling](#owner-ratified-call-and-control-owners-801).

**Grammar limits (pinned tree-sitter-javascript 0.25.0 and tree-sitter-typescript 0.23.2): identifier characters.** For a JavaScript or TypeScript document, native coverage `complete` means that the pinned grammar produced a tree with no error node and no missing node, and that no other cause of `partial` coverage applied. It does not mean that the document is valid ECMAScript. Both grammars define `identifier` and `private_property_identifier` by exclusion, not by ECMAScript's `ID_Start` and `ID_Continue`: every character is an identifier character unless it is a control character (U+0000 to U+001F), white space, a space separator, one of ``: ; ` " ' @ # . , | ^ & < = > + - * / \ % ? ! ~ ( ) [ ] { }``, U+FEFF, U+2060, U+200B, U+2028 or U+2029; a digit is excluded only as the first character. The grammar therefore lexes `§`, `¶`, `†`, an emoji and similar characters as identifiers. Where an identifier may stand, such a character yields a tree with no error or missing node, and the document is `complete` with a null diagnostic, where the equivalent Rust, Python or Java document is `partial`. The minimal example is a document whose two lines are `function a() {}` and `§`: the second line is an `expression_statement` holding an `identifier`. Inside a name the character is part of the name: `function a§b() { return c§d(); }` publishes the declaration `a§b` and the call `c§d`. Where no identifier may stand (`const x = 1 § 2;`) the tree has an error node and the document is `partial` as usual. This holds for `.js`, `.mjs`, `.cjs`, `.ts`, `.mts` and `.tsx` documents (measured in [#1158](https://github.com/SquashMerge/trellis/issues/1158)) and for `.cts` and `.jsx`, which use the same `typescript` and `javascript` grammars. No valid program is affected. Trellis adds no identifier check of its own; this is a property of the pinned grammar versions, to be read again when either pin changes. Owner ruling, 2026-11-16 (#1158).
*Amended by [#2060: `.jsx` files are indexed](../amendments/0020-typescript-language/2060-index-jsx.md).*

**Grammar limit (pinned tree-sitter-rust 0.24.2): attributes on struct pattern fields.** The grammar's `field_pattern` takes no outer attribute, so a struct pattern field written with one, which Rust accepts (`let S { a, #[cfg(feature = "x")] b: _ } = s;`), is a parse error: the document is `partial` with reason `syntax_error`, and evidence inside its error subtrees is missing. tree-sitter-rust 0.24.2 is the latest release, and the grammar on its default branch (read 2026-11-25) has the same rule, so no grammar version removes the limit. Trellis adds no parse of its own around it: its own sources avoid the construct, and its tests keep its own checkout free of partial files and fail when a pinned grammar starts to parse it ([#1328](https://github.com/SquashMerge/trellis/issues/1328)). This is a property of the pinned grammar version, to be read again when the pin changes.

## Owner-ratified call and control owners (#801)

**Status: owner-ratified 2026-11-08 ([#801](https://github.com/SquashMerge/trellis/issues/801), option A).** A measured call or control region is owned by its innermost **executable container**: the nearest enclosing declaration of kind `module`, `namespace`, `type`, `implementation`, `function`, `method`, `constructor` or `anonymousFunction`. Other declarations (`field`, `variable`, `parameter`, `typeParameter`, `alias`) never own calls or control regions; an initializer runs in the enclosing executable container. A class therefore owns a call in its body outside any method: a field initializer, a member decorator call, a Python class-body statement or a Java static initializer. This is the rule production native measurement has always applied, in every language, so it changes no native identity, occurrence ID or extractor hash. The `Call.ownerSyntaxId` and `ControlRegion.ownerSyntaxId` rows, the reference ownership rule and the graph's per-owner call inspection read "owner" this way. A checker accepts any executable-container owner whose range contains the occurrence, and rejects a non-container owner and an owner with a nested executable container strictly between it and the occurrence. The rejected option B, re-attributing class-body calls to the module or function, would have changed call ordinals under their owners in every language.

## Interface evidence amendment (#788)

**Status: owner-ratified 2026-11-08 (#788). The owner pre-approved these four points; the supervising session verified the text stays within them.**

### The evidence kind

An `interfaces[]` item with `kind: "http"` is an interface: it records the HTTP evidence between one client app and one server app. Its fields are:

- the client and server apps;
- `method`;
- `pathTemplate`;
- the handler: its `syntaxId`, its location, and `handler.kind`, which is `declaration`, `closure` or `dispatchArm`;
- the call sites, each with a `callId` and a `caller`; each pairing of a client path with a server route is a match;
- `serverOnly` and `clientOnly`, which mark a route with no matched call site and a call site with no matched route.

Extraction details (route recognition, handler identity, segment matching rules, exclusions and the wrapper list) are specified in architecture-view.md, not here.

### Matching

A client path is matched against server route templates. Server templates come from axum route literals plus dispatch tables. Client paths come from configured wrappers plus a prefix rule.

### Confidence

Each match carries a `confidence`, and so does each `clientOnly` item, which is always `unresolved`. Every match gets exactly one of four values, each with exactly one meaning. The values are decided in the order below, and that order is the precedence:

| Order | Value | Meaning |
|---|---|---|
| 1 | `wrapperInferred` | the match needed a known client wrapper's prefix to build the path |
| 2 | `template` | otherwise, the match used a client path substitution, a server path parameter or tail, or a dispatch-table route |
| 3 | `exact` | otherwise, a literal client path equals a literal server route |
| 4 | `unresolved` | a client call whose path matched no server route |

### Evidence, never proof

Interface evidence is never worded "A calls B", and it is never an input to `$layers` verdicts.

## Interface evidence amendment: JavaScript and TypeScript (#855)

**Status: owner-ratified 2026-11-09 ([#855](https://github.com/SquashMerge/trellis/issues/855)), under the owner's decision of that date to capture the other platforms' endpoints in 0.2. It changes only the wording of the #788 amendment's matching sources and two confidence meanings. The evidence kind, the fields, the four values and their precedence are unchanged.**

**Matching sources.** Server templates also come from JavaScript and TypeScript route registrations:

- express, fastify and Koa routes, reached from an app object through their mounts;
- Next.js pages-router API files and app-router `route` files.

Client paths also come from:

- `fetch` and axios calls, with literal, template-literal and constant paths;
- wrappers configured in `.trellis/rules.toml` under `[[interfaces.wrappers]]`, each scoped to every file, a directory or an app (owner rulings 2026-11-10).

A server route with `method` `ANY` answers every method. Such routes are express, fastify or Koa `all` routes, and pages-router API routes.

**Confidence wording.** `wrapperInferred` means the match needed a prefix the client adds to build the path. That prefix is a known wrapper's prefix, a configured wrapper's prefix, or an axios client's base URL. `template` also covers a match on an `ANY` route. Where a route that names the client's method and an `ANY` route have the same number of literal segments, the named-method route wins.

*Amended by [#943: local wrapper arguments](../amendments/contract-v1/943-local-wrapper-arguments.md).*

**Evidence, never proof.** Two things are not extracted: a route whose mount, prefix or path cannot be read, and a client call whose base URL is an absolute URL. Their absence, like an unmatched call, proves nothing.

## Interface evidence amendment: Rust actix-web and reqwest (#858)

**Status: owner-ratified 2026-11-09 under the owner's decision that the endpoints of the other platforms ship in 0.2 ([#686](https://github.com/SquashMerge/trellis/issues/686), [#858](https://github.com/SquashMerge/trellis/issues/858)), with evidence wording amendments approved.** It adds matching sources to the #788 and #855 amendments; the evidence kind, the fields, the four values and their precedence are unchanged.

Server templates also come from Rust actix-web route attributes and route builders, with their `web::scope` prefixes. Client paths also come from Rust `reqwest` calls whose URL is statically readable. A `reqwest` call adds no prefix of its own (no wrapper prefix, configured prefix or base URL), so its match is never `wrapperInferred`. A `reqwest` call whose URL or method cannot be read is `unresolved`. As before, a missing match proves nothing.

## Interface evidence amendment: Python (#856)

**Status: owner-ratified 2026-11-09 under the owner's decision that the endpoints of the other platforms ship in 0.2 ([#686](https://github.com/SquashMerge/trellis/issues/686), [#856](https://github.com/SquashMerge/trellis/issues/856)), with evidence wording amendments approved.** It adds matching sources to the #788, #855 and #858 amendments; the evidence kind, the fields, the four values and their precedence are unchanged.

Server templates also come from Python Flask and FastAPI route decorators, under the blueprint and router prefixes they are registered with, and from Django URL patterns reached from a `ROOT_URLCONF`. A Django pattern answers every method, as an `ANY` route. Client paths also come from Python `requests` and `httpx` calls whose URL is statically readable. An httpx client's `base_url` is an absolute URL whose path is a prefix the client adds (unlike an axios `baseURL`, which is not extracted when absolute), so a match that needed that path is `wrapperInferred`; no other Python call adds a prefix. A route whose object, mount, prefix, method or path cannot be read is not extracted, and a Python call whose URL, base URL or method cannot be read is `unresolved`. As before, a missing match proves nothing.

## Interface evidence amendment: Java (#857)

**Status: owner-ratified 2026-11-09 under the owner's decision that the endpoints of the other platforms ship in 0.2 ([#686](https://github.com/SquashMerge/trellis/issues/686), [#857](https://github.com/SquashMerge/trellis/issues/857)), with evidence wording amendments approved.** It adds matching sources to the #788, #855, #858 and #856 amendments; the evidence kind, the fields, the four values and their precedence are unchanged.

Server templates also come from Java Spring MVC mapping annotations on controller classes, joined to their class-level `@RequestMapping`, and from JAX-RS resource classes under their `@Path` and the snapshot's `@ApplicationPath`. Mappings inherited from a supertype count only when that supertype resolves to one type of the snapshot. Client paths also come from `java.net.http` requests, Spring `RestTemplate` calls and Spring `WebClient` requests whose URL is statically readable. Unlike an axios base URL, the base URL of a `RestTemplate` or `WebClient` is read even when it is absolute: its path is the prefix, so a match that needed it is `wrapperInferred`. A route whose prefix, path or method cannot be read is not extracted, and a Java call whose URL, base URL or method cannot be read is `unresolved`. As before, a missing match proves nothing.

## Interface evidence amendment: Sequence hops (#853)

**Status: proposed, for owner ratification. It applies the owner's #686 addition of 2026-11-04 (cross-app Sequence) as split into #853 on 2026-11-09. It changes how interface evidence is presented, not what it is: the evidence kind, the fields, the four values and their precedence are unchanged.**

A Sequence (browser `/api/sequence`) may present interface evidence on a measured client call step. A call matched to a route whose handler is in another app than the call carries the match (`method`, `pathTemplate`, `confidence`, both apps and the handler's anchor kind) and is drawn as a **boundary hop** into the handler's app. The hop is labelled with the method, the path template, the confidence and "structural match, not proof". It is never presented as a resolved call: it is not `callEvidence`, it never sets `boundaryReason`, `resolution`, `dispatch` or `freshness`, and it never counts as a compiler- or producer-resolved edge. The handler's body is not expanded into the view; the handler's own Sequence opens on demand.

A call matched to no route carries `confidence: "unresolved"` and no handler. It stays a boundary and draws nothing new. A match within one app, or with an end in no app, is not presented. Interface evidence that is not read for the view's revision (`interfaces.state` other than `ready`) says nothing about the view's calls, and a missing hop is never read as no request.

## Owner-ratified native-v9 correction: Java varargs

**Status: owner-ratified 2026-10-24 (#279).** This narrow Java measurement ruling is approved independently; the #279 capability and reference amendments above are also ratified by the owner, 2026-10-24.

A Java `spread_parameter` produces exactly one measured `kind:"parameter"` declaration, with its actual name and type measured from the parser's spread-parameter structure. Its lexical parent is the containing method or constructor. Do not admit a `variable_declarator` whose direct parent is that `spread_parameter` as a separate variable declaration. Continue traversing the nested syntax so the parameter's identifier remains a native reference candidate; its declaration-name owner is the method or constructor, not a synthetic nested variable.

This deliberately replaces native-v8's nested variable plus nameless parameter with one correctly named and typed parameter in native-v9. Use the same measured parameter parts for signature, header and witnesses, preserve the variadic flag and literal type bytes, and do not fabricate a type or append synthetic `...` to its witness. The change does not alter ordinary variable declarations or call/control ownership, infer semantic roles or targets, change an identity domain or change corpus floors. Any resulting declaration/ancestor identity changes must be explained as this measurement correction, separately from native producer-version occurrence-ID changes.

## Lookup and reference roles

Stable identity always preserves measured name bytes. Lookup first uses the language's lexically decoded identifier (for example, remove Rust `r#` or decode Java/JavaScript/TypeScript identifier escapes), then applies:

| Language | Lookup rule | Required check |
|---|---|---|
| Java | Exact code points; no normalization or case folding. | `é` (U+00E9) and `e`+U+0301 have distinct lookup keys and distinct IDs. |
| Rust | NFC. | The two spellings share a lookup key but retain distinct measured names and IDs. |
| Python | NFKC. | The two spellings share a key; fullwidth `Ａ` maps to lookup `A`; all measured spellings still yield distinct IDs. |
| JavaScript | Exact code points; no normalization or case folding. | NFC/NFD spellings remain distinct keys and IDs. |
| TypeScript | Exact code points; no normalization or case folding. | As JavaScript. |

Resolution and lookup dependencies use lookup keys; every hash input uses measured spelling, never normalized lookup text. A normalization collision remains ambiguous without language scope/shadowing proof.

| Role | Java | Rust | Python | JavaScript | TypeScript | Meaning |
|---|---:|---:|---:|---:|---:|---|
| definition | yes | yes | yes | yes | yes | A declaration occurrence. |
| read | yes | yes | yes | yes | yes | A value read. |
| write | yes | yes | yes | yes | yes | A value assignment/write. |
| call | yes | yes | yes | yes | yes | Callee use of a measured invocation, not a passed callback/method reference. |
| type | yes | yes | yes | yes | yes | Use as type/class/trait, including heritage and JavaScript/TypeScript class/`instanceof`; TypeScript type annotations, `implements` and interface `extends` are type uses; no fabricated JavaScript type annotation. |
| import | yes | yes | yes | yes | yes | Actual imported-name use. |
| alias | **not applicable** | yes | yes | yes | yes | Actual alias declaration, accompanied by definition; never an ordinary use. |

Java import names are import uses, not aliases. Rust `use … as …`, Python import aliases, and JavaScript and TypeScript renamed imports, including `type`-only specifiers, are legitimate aliases. Roles may combine only when one occurrence supports each role and remain enum ordered. Each `Reference` record counts once, not once per role, toward the later corpus floor of 40 reference facts **per language**. Every applicable role must occur in that later corpus. This contract adds no corpus facts and permits no further omission without a separate owner-approved decision.

*Amended by [#1966: a `Reference` records the syntax around it](../amendments/mcp-readonly-pilot-contract/1966-uses-in-callers.md#the-stored-field).*

## Dispatch

Resolution has exact cardinality:

| Resolution | `declaredTarget` | `candidates` |
|---|---|---|
| `resolved` | one internal target | empty |
| `external` | one external target | empty |
| `ambiguous` | null | at least two distinct sorted targets |
| `unresolved` | null | empty |

Duplicate contradictory exact bindings from the selected producer become ambiguous; first-wins is forbidden and both provenances remain.

| `CallBinding` field | Type / nullability | Invariant | Failure or disposition |
|---|---|---|---|
| `callId` | `OccurrenceId?` | Exact compatible join gives one call; non-exact is null. | Wrong combination invalid. |
| `join` | `Join` | Exact callee span, or invocation span only when uniquely matched. | Non-exact cannot enrich a call. |
| `resolution` | `Resolution` | Cardinality table applies. | Impossible shape invalid. |
| `declaredTarget` | `Target?` | Cardinality table applies. | Impossible shape invalid. |
| `candidates` | `Target[]` | Cardinality table applies. | Wrong order/count invalid. |
| `dispatch` | `direct \| constructor \| virtual \| interface \| dynamic \| unknown` | Producer-supported static property, or the classification below (owner rulings 2026-10-30, #470, and 2026-10-31, #557) from the measured native call shape plus the exact bound target's native declaration. | A declaration binding alone cannot establish it. Non-resolved, external, ambiguous or stale-target bindings are never `direct` or `constructor`. |
| `possibleDispatch` | `Target[]` | Unique evidence only, never executable edges or exhaustive runtime set. | Never authorizes expansion. |
| `possibleDispatchComplete` | literal `false` | v1 never claims completeness. | `true` is invalid. |
| `staleTarget` | `boolean?` | Null with no internal target; false for a uniquely verified measured same-revision internal target; positive true remains invalid in v1. | Wrong derivation invalid. |
| `provenanceId` | `Text` | Selected producer evidence. | Dangling/mismatched provenance invalid. |

Expansion is allowed **only** for a fresh, exact, unambiguous internal call binding with `dispatch=direct|constructor` and `staleTarget=false`. Direct means a producer-established statically selected body (named function/static method, or a language-specific fixed method/constructor). Virtual/interface/dynamic/unknown remains a boundary even with one possible target; a dispatch boundary with an exact internal target shows that declaration as its target and does not expand through it (owner ruling 2026-10-31, #557). External remains external. A reference never creates a call. A callback value or method reference is not a call to its body; an actual scheduler invocation calls only the scheduler. Possible dispatch is evidence, not execution.

**Dispatch classification (owner ruling 2026-10-30, #470).** A semantic call binding's `dispatch` is set from two measured facts only, with no inference: the **native call shape** and the **native declaration kind of its exact bound target**. It applies only to a call binding whose join is exact, whose settled resolution is `resolved` to one internal target with `staleTarget=false`, and whose target is a declaration of the call's own language; every other binding (ambiguous, external, unresolved, stale target) is `unknown`.

- *Call shape* is read from the parser-measured `Call.range` and `Call.calleeRange` and the authenticated source bytes between their starts. A **plain** call's callee token starts the call (a JavaScript identifier callee, including an optional call `foo?.()`; a Rust identifier callee, `foo()` or `foo::<T>()`). A Rust **path** call's prefix is only path segments ending in `::` (`m::foo()`, `crate::m::foo()`, generic segments included); a `.`, parenthesis, square bracket, brace, quote or comment in it is not a path. A JavaScript **`new`** call's prefix is `new`, whitespace and then only a dotted name (`new X()`, `new ns.X()`). Anything else, including member and method-call syntax (`obj.m()`, `a?.b()`, `super.m()`, Rust `x.m()`) and a call without a measured callee token, has no classified shape.
- *Target kind* is the native `Declaration.kind` of the exact bound target. A **free function** is a JavaScript `function` (declaration or expression) or a Rust `function` (a `fn` that is not an `impl` or trait item). A **constructor target** is a JavaScript `type` (class) or that class's `method` named `constructor`.
- A plain JavaScript call, or a plain or path Rust call, whose target is a free function is `direct`. A JavaScript `new` call whose target is a constructor target is `constructor`. Every other combination stays `unknown`: member calls because the receiver type is not measured, a class called without `new`, `new` of a function, and a Rust path call to an associated function or method (trait and inherent dispatch are #14). Python and Java calls stay `unknown`. The inherent, trait, Java and Python rules below amend this list.

**Inherent, trait and fixed-method dispatch (owner ruling 2026-10-31, #557, amending the #470 classification).** SCIP names a declaration, not a runtime body. A declaration with one possible body is therefore `direct`, and one that stands for several bodies is `dynamic`. The facts are still measured, with no inference, under the same preconditions (exact join, settled `resolved` to one internal target of the call's own language, `staleTarget=false`).

- *Member shape.* A call whose callee token directly follows a `.` in the bytes between `Call.range` and `Call.calleeRange` (ignoring whitespace) has **member** shape, whatever the receiver expression is: Rust `x.m()` and `self.m()`, JavaScript `a.b()` and `a?.b()`, Java `x.m()` and `this.m()`.
- *Rust method target.* A native Rust `method` is classified by its immediate parent declaration. An `implementation` with empty `Header.bases` is an **inherent** impl (`impl Type`). `Header.bases` of a Rust `implementation` measures the trait of `impl Trait for Type`, so a nonempty one is a **trait impl**. A `type` parent is a `trait` block.
- *Java method target.* A native Java `method` with `static`, `private` or `final` in `Header.modifiers` has one possible body. A `final` class's methods are not measured as final, and Java constructors stay `unknown`: a Java `new` has no measured callee token.
- *`direct`.* A Rust member or path call whose target is an inherent method (`x.m()`, `self.m()`, `Type::f()`), and a Java plain or member call whose target is a `static`, `private` or `final` method.
- *`dynamic`.* A Rust member or path call whose target is a `trait` block method, a JavaScript member call whose target is a `method` other than `constructor`, and a Java plain or member call to any other method.
- *`unknown`.* A call to an `impl Trait for Type` method stays `unknown`. rust-analyzer 1.98.1 binds such a method only when it selected the impl statically, so this may be a fixed body, but that decision is the owner's (see the #557 measurements).

**Python dispatch (owner ruling 2026-11-13, #977, extending #470 and #557).** The same measured facts and preconditions apply to Python calls.

- *Shapes.* A Python call whose callee token starts the call (`f()`) is **plain**, and one whose callee token directly follows a `.` (`m.f()`, `self.m()`, `C.m()`) has **member** shape, as above.
- *Targets.* A native Python `function` whose immediate parent declaration is a `type` (a `def` directly in a class body) is a **method**; any other native Python `function`, nested ones included, is a **free function**. A native Python `type` (a class) is a **constructor target**.
- A plain or member call whose target is a free function is `direct` (a plain call, or a module-attribute call such as `m.f()`). A plain or member call whose target is a class is `constructor`. A member call whose target is a method is `dynamic`. Everything else stays `unknown`, such as a plain call bound to a method or a call bound to a variable.

TypeScript calls follow the JavaScript plain, `new` and member shapes and target kinds of both rulings (#683). The own-language precondition is unchanged, so a JavaScript call bound to a TypeScript declaration, or the reverse, stays `unknown`.

*Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](../amendments/mcp-readonly-pilot-contract/2005-callers-js-ts.md): JavaScript and TypeScript count as one language here.*

*Amended by [#2016: a call to a `const` that holds a function](../amendments/contract-v1/2016-const-functions.md): a plain call to such a `const` can be `direct`.*

A `dynamic` or `unknown` binding is still a boundary. For a resolved one, the graph edge shows the exact declaration as its target: the declaration is admitted as a node under the unchanged `maxNodes` bound and is never expanded, `visit` stays `boundary` and `boundaryReason` stays `dispatch`. A boundary never fans out to implementations. With no node left, the edge stays target-less and the target stays only in its binding. Sequence reports the same declaration in the call's evidence (`callEvidence.dispatchTarget`) and gives it no participant lane.

The classification is computed once at join time against the destination's exact target, identically in the batch (staged) and in-memory paths, and survives settlement and rejoin only while the settled binding still resolves to that same internal declaration (in a rejoin, the destination join's classification, else the captured join's when the settled target is its verified, retargeted target: the call's document bytes are unchanged); any change of target, or ambiguity introduced by settlement or call-site grouping, makes it `unknown`. The destination's classification wins whenever it was made against the settled target, even when it is `unknown`. A captured `direct` of a `method` target is not kept without one, because the facts behind it, the `impl`'s bases and the Java modifiers, are outside the syntax ID: it is `unknown` until the next import (#557). The graph and sequence views then expand a fresh resolved `direct`/`constructor` binding under the unchanged depth, node, call and response bounds, and keep every other binding a boundary.

*Amended by [#2016: a call to a `const` that holds a function](../amendments/contract-v1/2016-const-functions.md): a cross-file call to such a `const` cannot retain `direct` while the target file differs from the capture supplying the binding.*

**Unspecified SCIP kind defers to the native measured kind (owner ruling 2026-10-30 (#473)).** A definition occurrence binds its symbol to the exact native declaration at its span only if the symbol's `SymbolInformation.kind` is compatible with that declaration's measured native `Declaration.kind`: a native `type` needs `Class`, `Enum`, `Interface`, `Struct` (49), `Trait` (53) or `Union` (59), the last three the kinds rust-analyzer 1.98.1 states for a Rust struct, trait and union (supervisor amendment 2026-11-19 under the #473/#557 rulings, #1231), a native Rust `variant` needs `EnumMember` (12), the kind rust-analyzer 1.98.1 states for every enum variant (owner ruling 2026-11-19, #1234), and a native `method` needs `Method`, `TraitMethod` (70) or `StaticMethod` (80), the kinds rust-analyzer 1.98.1 states for a bodiless trait method and an associated function without `self` (#557), except a native JavaScript or TypeScript `method` named `constructor` also accepts `Constructor` (9); a native root `module` needs `Module` (29), the kind rust-analyzer 1.98.1 states for every module symbol, crate roots included (owner ruling 2026-11-19, #1235, below). An unspecified kind (`0`, `UnspecifiedKind`, which scip-typescript 0.4.0 emits for every symbol) states nothing that could conflict, so it defers to the measured native kind of that exact, already authenticated target instead of failing the check. A stated kind that conflicts with the native kind still fails it, and a symbol with no `SymbolInformation` still binds no target. The SCIP kind never sets `dispatch`, which follows only the classification above. The batch (staged) and in-memory joins apply this identically.

<a id="whole-document-module-1235"></a>**Whole-document Rust module definitions (owner ruling 2026-11-19, #1235).** rust-analyzer defines a module by one definition occurrence whose range spans the module's whole file, which no native name range matches, so before this ruling the module symbol bound no target and every use of it was `unresolved`. On the #443 module-marker precedent, where a module-definition occurrence denotes its own document, the declaration-name anchor of a nonempty Rust document's whole source, exactly `0..byteLength` after conversion, has that document's native root `module` declaration (kind `module`, no ancestors) as its one candidate, so a definition occurrence there joins it `exact` and can install a declaration binding. It is exact because every Rust document has exactly one root module declaration. It fails closed: an occurrence over any other span, a document with no or several root module declarations, and a document of any other language have no such candidate, and the join stays `unmatched` unless a measured name candidate matches. The anchor is not a measured name range, so it takes no part in the name spelling check or the capability-gap contradiction check. The #473 kind check above still applies: the symbol must state `Module`, or an unspecified kind. A root module is a compatible declaration for the retargeting rule above (a dependent fact retargets only to exactly one compatible declaration with the verified stable ID): an internal target at it carries to a later revision when that revision has exactly one root module declaration with the same stable syntax ID in the same document, with no name bytes to recheck. The batch (staged) and in-memory joins, stored-original and witnessed rejoin, and the publication check apply this one rule.

### Advisory native candidates for the first MCP call view (owner decision 2026-09-25)

The first-release `outgoing_calls` **wire projection only** may show bounded `nativeCandidates` as advisory lexical name-match hints. This adds no field to any authored or normalized v1 record, `GraphRequest`, `GraphResult`, `GraphEdge`, warning, ID vector, corpus fixture or checker. #24 owns the closed response shape, cap, ordering and clipping; #17 implements that projection. An entry is eligible only when the measured `calleeRange` and full non-null `Call.spelling` are verified to denote one language-decoded identifier token (not a compound expression) and an already indexed, fresh native `Declaration` in the same eligible response snapshot (whether or not optional `expectedBasis` was supplied), language and source set has an equal language-specific decoded `lookupKey`. The displayed `syntaxId` must be the declaration's verified canonical ID from that snapshot, **never** an ID guessed from a name, overlapping span, legacy node ID or SCIP symbol. No receiver, scope, import, overload or dispatch resolution follows from this lexical match. If a callee token, declaration ID, eligible snapshot, native provenance or coverage cannot be checked, omit that hint; an empty list does not prove that there is no callee.

These hints are not `DeclarationBinding`, `CallBinding`, `Target`, `possibleDispatch`, resolution, exact join, call edge or completeness evidence. A hint never sets `GraphEdge.to`, `CallItem.targetId` or a resolved disposition, and never authorizes graph traversal. The underlying call and shown declaration each retain their own native provenance and coverage; the *name-match relation itself* has no producer provenance and must not borrow the call's provenance as semantic proof. The projection may include both source facts' provenance/coverage but must not invent a hint-specific producer fact. Candidate presence, absence or clipping does not create any warning outside the exact warnings-v1 rules. `nativeCandidates` is always explicitly non-exhaustive as a possible-callee universe, even if every currently indexed lexical match fits. #40 still owns outgoing graph traversal using only admitted exact semantic bindings, not these hints. No change to #26's in-flight authored corpus schemas, fixtures, counts or checker is required.

**Owner amendment (2026-10-17, #167; [Decision 0011](decisions/0011-test-production-declaration-role.md)):** for a selected production declaration, a matching test declaration is not eligible. Use the stored caller and candidate `Declaration.role`, not their paths, to decide eligibility; this includes inline Rust tests. #24's ordering ranks hints nearer the calling document first. Neither change makes a hint evidence of anything.

For member invocation `obj.foo()`, the measured member-name `foo` can be this single identifier only if `Call.calleeRange` spans exactly that source token and full `Call.spelling` is `foo`. Captured compound expression `obj.foo` must not be split or suffix-matched into a hint; missing token proof yields no hint. #38 owns source-adapter token capture and tests; this clarification does not alter #26's active authored corpus contract. The existing owner ruling of 2026-10-23 (#194 item 3 option (a)) also admits a Rust `scoped_identifier` callee's parser `name` field when it is a lone `identifier`, after unwrapping `generic_function.function` where present. `Self::foo()`, `module::foo()`, `Type::foo()`, `Type::<T>::foo()` and `Type::foo::<T>()` can therefore measure exactly `foo`; a non-identifier final segment supplies no verified token. This is still lexical name matching, never path resolution or text suffix splitting. [Decision 0012](decisions/0012-incoming-calls-syntax-tier.md) and #24 apply it to incoming matching and outgoing hints with unchanged wire shapes and limitations; the measured-field change ships under native-v9.


## Canonical bytes

Canonical JSON uses documented ASCII object keys sorted by ASCII byte value. Arrays retain their specified order unless explicitly a sorted set. Required nulls remain. Valid scalar strings are UTF-8 without normalization. Escape U+0022 quote as `\"`, U+005C backslash as `\\`, and **every** U+0000–U+001F control as six ASCII bytes `\u00xx` with lowercase hex digits. Do not use short control escapes (`\b`, `\t`, `\n`, `\f`, `\r`) or `\u0022`/`\u005c`; U+2028 and U+2029 remain literal UTF-8. Booleans/null use JSON literals and integers use minimal unsigned decimal. There is no whitespace, BOM, trailing newline, duplicate key, floating point, or negative zero. This is deliberately not RFC 8785.

Every separated digest is `SHA-256(UTF8(domain) || canonicalInputBytes)`, with no extra delimiter. Each named domain includes its terminating NUL byte. Output is lowercase hex. Source-content, manifest-component, executable/artifact/tool/config/dependency hashes described as having an empty prefix hash their exact declared bytes without a domain.

## Stable identifiers

| Nested field | Type / nullability | Invariant / failure |
|---|---|---|
| `Signature.parameterTypes` | `Text[]` | Exact measured Java parameter-type spellings in order; invalid text rejects. |
| `.typeParameterCount` | `UInt` | Measured Java callable generic count. |
| `.variadic` | `boolean` | True exactly for final varargs form. |
| `Key.kind` | `Kind` | Measured declaration kind. |
| `.name` | `Text?` | Exact measured spelling or null for anonymous/module. |
| `.signature` | `Signature?` | Non-null only for Java method/constructor; null for Rust/Python/JavaScript/TypeScript. |
| `.ordinal` | `UInt` | Zero-based position in exact sibling group; singleton is zero. |

Java signature excludes return types and parameter names. Java ordinary functions do not exist. Python overload-decorated declarations are repeated syntax, not Java overload identities. Rust, JavaScript and TypeScript have no overload discriminator in v1; TypeScript overload signatures are repeated syntax.

Group siblings by immediate container, kind, **exact measured name**, and canonical signature (including null). Sort them by `(start,end)` and assign zero-based ordinals. Equal ranges in one group are invalid rather than tie-broken. Anonymous declarations group with null name by the same rule.

The stable input is exactly:

```text
{sourceSet:Text,path:Path,language:Language,ancestors:Key[],declaration:Key}
```

Ancestors run outermost to immediate parent. A top-level declaration has `[]`; a measured module is not redundantly inserted into child ancestors. Header, ranges, revision, file hash, lookup keys, producer, and semantic symbols are excluded. Domain bytes are `trellis.syntax.v1\0`. Calculate the **full 256-bit SHA-256 digest** of the domain and canonical input; emit `sid:v1:` followed by its first 32 lowercase hex characters (first 16 digest bytes). The vector's `syntax.sha256` and all integrity hashes retain the full 64 hex characters. Moving source set/path, rename, container-key change, or ordinal shift can change IDs and therefore descendant IDs. A body-only edit cannot.

Occurrence input is exactly `{contentHash:Hash,extractionContext:Hash,nativeProducerId:Text,nativeProducerVersion:Text,ownerSyntaxId:SyntaxId,kind:call|reference|control,ordinal:UInt}`, domain `trellis.occurrence.v2\0` ([Decision 0003](decisions/0003-per-document-occurrence-ids.md)). `contentHash` is the containing document's exact content digest. `extractionContext` is the full SHA-256 over domain `trellis.extraction-context.v1\0` and canonical `{language,components:[{name,hash}]}`, where `components` lists, sorted by name then hash and unique, **every** non-source input (configuration, toolchain or dependency capture, by captured component digest) that the native producer reads for that language and that can affect any native measured field or projection; `[]` when none. This digest is the extraction-context component of #71's cache key `(language, extractor version, extraction-context digest, content hash)`. **No `occ:v2` record may be minted or published** until the producer version's complete input inventory and every component capture are authenticated against the pinned revision and native producer descriptor; an undeclared, missing, stale or mismatched component, or an unproven `[]`, fails that precondition, so the affected documents get no `occ:v2` records and publication fails closed for them, with retry only after authentication succeeds. Re-measurement cannot repair an unauthenticated inventory. A missing or corrupt optional cache entry whose inputs are validly attested is an ordinary cache miss and may trigger normal measurement. Native measurement is strictly document-local: under `occ:v2` a native producer must not read any other source document to measure one, and cross-document source dependencies are not representable in this version. `nativeProducerId`/`nativeProducerVersion` are the native producer descriptor's `id` and `version`; any extractor change that can alter **any** native measured field or projection, or that starts reading another input, must change that version. Its `ownerSyntaxId` is the emitted 128-bit `sid:v1:` value, not the full syntax digest. Calculate the full SHA-256 digest of these occurrence bytes and emit `occ:v2:` followed by its first 32 lowercase hex characters. For each owner and kind independently, order measured occurrences by `(start,end)`. Collapse duplicate semantic facts onto one measured reference. Duplicate native occurrences with identical owner/kind/range invalidate the artifact. Occurrence IDs are document-version-local, subject to [Decision 0015](decisions/0015-native-hash-based-identity.md)'s accepted full-digest collision assumption: a byte-identical document at the same key, under the same native producer ID, version and extraction context, keeps identical occurrence IDs in every revision; a byte change to one document re-identifies only that document's occurrences, a shared context component change re-identifies every document whose context includes it, and a native producer ID or version change re-identifies every document it measures. Semantic validity remains revision-scoped (see [historical evidence scope](#historical-evidence-scope)). The former revision-bound `occ:v1` derivation is withdrawn. These prose derivations are not extra normative vectors.

The 128-bit handles are not integrity proofs or authentication tokens. **Hash-based identity** for the two native ID namespaces, `sid:v1:` and `occ:v2:`, uses a producer-retained registry keyed by `(ID namespace, first 16 SHA-256 digest bytes)` with the binary 32-byte full SHA-256 digest as its value ([Decision 0015](decisions/0015-native-hash-based-identity.md)). Digest computation still uses the validated canonical input and its existing NUL-terminated domain. On a matching typed handle, a different full digest is a detected collision and rejects the affected artifact atomically; an equal full digest is treated as the same identity, without retaining or comparing canonical input bytes. The owner accepts the nonzero residual risk that different canonical inputs may have the same full SHA-256 digest and thus alias under this rule. Never alias a **detected** collision, add an ad hoc suffix, or fall back to another ID length. Identical canonical syntax inputs intentionally retain one stable ID across revisions. Display keys are presentation only: they are never identity, never accepted as input, and never hashed. Under the owner ruling on [#593](https://github.com/SquashMerge/trellis/issues/593#issuecomment-6563834529), MCP also exposes a separate readable `stableLookupKey` and accepts it as `lookupKey`. That key resolves selected declarations, not identity: it may match several declarations and never replaces `sid:v1`, native `.lookupKey` or display keys. Its wire contract is in [the MCP contract](../mcp-readonly-pilot-contract.md).

The nested digest inputs are closed as well:

| Input field | Type | Invariant / failure |
|---|---|---|
| stable `.sourceSet` | `Text` | Exact logical source-set ID; invalid text rejects input. |
| stable `.path` | `Path` | Exact preserved relative path. |
| stable `.language` | `Language` | Must match declaration/document. |
| stable `.ancestors` | `Key[]` | Exact outermost→parent keys. |
| stable `.declaration` | `Key` | Exact focused key. |
| occurrence `.contentHash` | `Hash` | Exact content digest of the owner's document version. |
| occurrence `.extractionContext` | `Hash` | Authenticated extraction-context digest of the owner's document (above); the context component of #71's cache key. |
| occurrence `.nativeProducerId` | `Text` | Native producer descriptor `id`. |
| occurrence `.nativeProducerVersion` | `Text` | Native producer descriptor `version`; changes whenever any native measured field or projection can change. |
| occurrence `.ownerSyntaxId` | `SyntaxId` | Existing owner in that document version. |
| occurrence `.kind` | `call \| reference \| control` | Selects its independent ordinal namespace. |
| occurrence `.ordinal` | `UInt` | Zero-based `(start,end)` position in that namespace. |
| source-manifest row `.document` | `DocumentKey` | Existing revision document; rows sort language then path. |
| source-manifest row `.contentHash` | `Hash` | Exact document content digest. |
| sibling-group input `.headers` | `Hash[]` | Every group member's header hash in sibling source order; nonempty. |

Any missing/unknown nested field, mismatch, duplicate manifest document, or wrong specified order invalidates the containing digest/basis artifact.

## Durable anchors

`Header` is exactly `{kind:Kind,name:Text?,modifiers:Text[],typeParameters:Text[],parameters:Parameter[],resultType:Text?,bases:Text[]}` and `Parameter` is exactly `{name:Text?,type:Text?,variadic:boolean}`.

| Nested/record field | Type / nullability | Invariant | Failure/disposition |
|---|---|---|---|
| `Header.kind` | `Kind` | Matches declaration/key. | Mismatch invalid. |
| `.name` | `Text?` | Exact measured name/null rule. | Mismatch invalid. |
| `.modifiers` | `Text[]` | Measured order and spelling. | Do not invent absent syntax. |
| `.typeParameters` | `Text[]` | Measured order/spelling. | Do not semantically normalize. |
| `.parameters` | `Parameter[]` | Measured declaration order. | Missing/reordered row invalid. |
| `.resultType` | `Text?` | Measured spelling or null. | No inferred type. |
| `.bases` | `Text[]` | Measured order/spelling. A Rust `implementation`'s is the `impl Trait for Type` trait (#557, native-v14). | No inferred relationship. |
| `Parameter.name` | `Text?` | Measured spelling or null. | No invented name. |
| `.type` | `Text?` | Measured type-designator spelling or null. | No inferred type. |
| `.variadic` | `boolean` | Measured form. | Wrong projection invalid. |
| `DurableAnchor.syntaxId` | `SyntaxId` | Captured exact identity. | Never name-search replacement. |
| `.document` | `DocumentKey` | Captured document. | Mismatch invalid. |
| `.capturedRevisionId` | `Text` | Capture revision. | Dangling invalid. |
| `.headerHash` | `Hash` | Hash of canonical `Header`, domain `trellis.header.v1\0`. | Mismatch invalid. |
| `.siblingGroupHash` | `Hash` | Hash of `{headers:Hash[]}` in sibling source order, domain `trellis.sibling-group.v1\0`. | Mismatch invalid. |
| `.siblingCount` | `UInt` | Positive, exact array length. | Zero/mismatch invalid. |
| `.identicalHeaderCount` | `UInt` | Positive count of captured header hash and ≤ siblingCount. | Impossible count invalid. |
| `GroupContinuity.fromRevisionId` | `Text` | Capture revision. | Mismatch invalid. |
| `.toRevisionId` | `Text` | Candidate revision. | Mismatch invalid. |
| `.state` | `unchanged \| changed \| unknown` | Independent exact group membership/order assertion. | Never infer from equal hashes/counts. |
| `.evidence` | `Text?` | Required for cross-revision `unchanged`; null for `unknown`; may explain `changed`. | Wrong nullability invalid. |
| `AnchorResult.status` | `attached \| orphaned` | Controls target/reason. | Impossible combination invalid. |
| `.targetId` | `SyntaxId?` | Attached equals captured ID; orphaned is null. | Searching/replacement invalid. |
| `.reason` | `none \| missing \| headerMismatch \| groupChanged \| unprovenContinuity` | Attached=`none`; orphaned uses a non-none reason. | Wrong combination invalid. |

*Amended by [#1886: an unnamed function expression is an anonymous function](../amendments/contract-v1/1886-unnamed-function-expressions.md): the `modifiers` of an unnamed JavaScript or TypeScript `function` expression include `function`.*

*Amended by [#2016: a call to a `const` that holds a function](../amendments/contract-v1/2016-const-functions.md): the `modifiers` of a JavaScript or TypeScript `const` include `const`, which may stand before the variable's range.*

Header is an identity-header metadata projection, not a source snippet, token stream, full AST, or semantic equivalence statement. It excludes bodies, trivia, default-expression bodies, and annotation/decorator argument expressions. Equal projected headers are conservatively identical even if unrepresented details differ.

Reattachment order is fixed: missing old ID → `missing`; unequal header hash → `headerMismatch`. When either captured or current identical-header count exceeds one, require equal group hash, equal counts, and independently `unchanged` membership/order. Changed continuity or unequal hash/count → `groupChanged`; unknown cross-revision continuity → `unprovenContinuity`. Same-revision continuity is implicit. Otherwise attach the exact old ID. A unique-header anchor with matching ID/header does not require unchanged group membership.

Worked anchor audit. The following common preconditions and ordered checks apply to every row. `D={sourceSetId:core,language:java,path:src/A.java}` is the anchor's captured `document`; `r1` is its valid `capturedRevisionId`; the candidate snapshot is valid revision `r2`, contains the same `D`, and every listed candidate declaration has `document=D` and `revisionId=r2`. The captured `syntaxId` is `S0`. `H0` is the captured `headerHash`; `Hx≠H0`; `G([...])` is the `siblingGroupHash` over the exact ordered sibling group. A member is shown as `(ID,ordinal,headerHash)`, where ordinal is its zero-based position in that exact group. Each row audits in this fixed order: (1) validate captured `D`/`r1` and candidate `D`/`r2`; (2) test presence of old ID `S0`; (3) identify `S0`'s current focused ordinal and exact sibling group; (4) compare its current header hash with `H0`; (5) compare captured/current group hashes, `siblingCount`, and `identicalHeaderCount` when the duplicate rule applies; (6) inspect `GroupContinuity={fromRevisionId:r1,toRevisionId:r2,state,evidence}` when required; (7) emit the complete `AnchorResult`. A row that terminates earlier still records later audit inputs and says why they are not consulted.

| Scenario | Captured anchor and current audit in the required order |
|---|---|
| Unique body edit | Captured: group `[(S0,0,H0)]`, `siblingGroupHash=G([H0])`, `siblingCount=1`, `identicalHeaderCount=1`. (1) common document/revisions match. (2) `S0` is present. (3) focus is `(S0,0,H0)` in exact current group `[(S0,0,H0)]`. (4) header equals `H0`. (5) current `G([H0]),1,1` equals captured, but both identical counts are one, so the duplicate rule is inactive. (6) continuity is `unknown,evidence=null` and is not required for a unique header. (7) `AnchorResult={status:attached,targetId:S0,reason:none}`. |
| Duplicate-header body edit, proven unchanged | Captured: focus `(S0,0,H0)` in `[(S0,0,H0),(S1,1,H0)]`, hash/counts `G([H0,H0]),2,2`. (1) common document/revisions match. (2) `S0` is present. (3) focus remains ordinal 0 in that exact current group. (4) header equals `H0`. (5) current hash/counts are `G([H0,H0]),2,2`, equal to captured; duplicate rule applies. (6) continuity is `{fromRevisionId:r1,toRevisionId:r2,state:unchanged,evidence:"adapter member/order proof E01"}`. (7) `AnchorResult={status:attached,targetId:S0,reason:none}`. |
| Unique sibling inserted before | Captured: focus `(S0,0,H0)` in `[(S0,0,H0)]`, hash/counts `G([H0]),1,1`. (1) common document/revisions match. (2) old ID `S0` is present, now assigned to the inserted member because its key and ordinal are the old descriptor's. (3) focus is `(S0,0,Hx)` in exact current group `[(S0,0,Hx),(Snew,1,H0)]`; the old source member is ordinal 1 with new ID `Snew`. (4) `Hx≠H0`. (5) current `G([Hx,H0]),2,1`; these and (6) continuity `{fromRevisionId:r1,toRevisionId:r2,state:changed,evidence:"member inserted at ordinal 0"}` are recorded but not consulted because the header check already failed. (7) `AnchorResult={status:orphaned,targetId:null,reason:headerMismatch}`; never follow `Snew`. |
| Different-header sibling inserted after unique member | Captured: focus `(S0,0,H0)` in `[(S0,0,H0)]`, hash/counts `G([H0]),1,1`. (1) common document/revisions match. (2) `S0` is present. (3) focus remains `(S0,0,H0)` in exact current group `[(S0,0,H0),(Sx,1,Hx)]`. (4) header equals `H0`. (5) current `G([H0,Hx]),2,1` differs from captured, but both captured/current identical-header counts for `H0` are one, so the duplicate rule is inactive. (6) continuity is `{fromRevisionId:r1,toRevisionId:r2,state:changed,evidence:"different-header member inserted at ordinal 1"}` and is not required for a unique header. (7) `AnchorResult={status:attached,targetId:S0,reason:none}`. |
| Duplicate count changes | Captured: focus `(S0,0,H0)` in `[(S0,0,H0),(S1,1,H0)]`, hash/counts `G([H0,H0]),2,2`. (1) common document/revisions match. (2) `S0` is present. (3) focus remains ordinal 0 in exact current group `[(S0,0,H0),(S1,1,H0),(S2,2,H0)]`. (4) header equals `H0`. (5) current `G([H0,H0,H0]),3,3` differs from captured; duplicate rule applies and fails. (6) continuity is `{fromRevisionId:r1,toRevisionId:r2,state:changed,evidence:"third identical-header member inserted at ordinal 2"}`. (7) `AnchorResult={status:orphaned,targetId:null,reason:groupChanged}`. |
| Same-count reorder/replacement, continuity unknown | Captured: focus `(S0,0,H0)` in `[(S0,0,H0),(S1,1,H0)]`, hash/counts `G([H0,H0]),2,2`. (1) common document/revisions match. (2) `S0` is present. (3) focus is `(S0,0,H0)` in exact current projected group `[(S0,0,H0),(S1,1,H0)]`; projected bytes alone cannot establish that these are the same physical members in the same order. (4) header equals `H0`. (5) current `G([H0,H0]),2,2` equals captured; duplicate rule applies. (6) continuity is `{fromRevisionId:r1,toRevisionId:r2,state:unknown,evidence:null}`. (7) `AnchorResult={status:orphaned,targetId:null,reason:unprovenContinuity}`. |
A body-only or unrelated edit therefore preserves duplicate anchors only with independent unchanged continuity. Insertion/removal affecting duplicates and unprovable same-count replacement/reorder orphan. There is no promise to detect physical replacement by an indistinguishable descriptor. The later vector supplies a continuity assumption; #10 and later corpora own classifier proof.

## Rooted graph answers

**#379 deterministic graph amendment.** The filter, duplicate-group, priority, omission and byte-fit rules below follow the [owner-ratified trimmed proposal](https://github.com/SquashMerge/trellis/issues/379#issuecomment-6480360842). This amends this graph contract and the [MCP graph contract](../mcp-readonly-pilot-contract.md#trellis_call_graph-40); warnings-v1 is unchanged.

| Record.field | Type / nullability | Invariant | Failure/disposition |
|---|---|---|---|
| `GraphRequest.sourceSetId` | `Text` | Admitted source set. | Denied/unknown is `sourceSetDenied`. |
| `.revisionId` | `Text` | Exact immutable revision; no current fallback. | Missing is `revisionUnavailable`. |
| `.rootSyntaxId` | `SyntaxId` | Exact root, no fuzzy name. | Missing is `rootMissing`. |
| `.semanticProducerId` | `Text?` | Null selects the per-language default (owner ruling 2026-10-30, #483): each document uses the sole published producer whose profile covers its language, and a language that none or several cover is syntax-only. A source with no published-producer view (a fixture) treats null as syntax-only. Otherwise exactly one producer, applied to the languages it covers; never a merge. | Unavailable is `producerUnavailable`. |
| `.depth` | `UInt` | Default 2; valid 0–5; no clamping. | Outside range is `invalidRequest`. |
| `.maxNodes` | `UInt` | Default 150; valid 1–150; root counts. | Outside range is `invalidRequest`. |
| `.maxCalls` | `UInt` | Default 500; valid 0–500 emitted edge groups, not measured sites. | Outside range is `invalidRequest`. |
| `.includeExternal` | `boolean` | Default false; include published external calls. | Non-boolean is `invalidRequest`. |
| `.includeTests` | `boolean` | Default false; include calls whose non-root stored caller or exact resolved internal callee is test code. The requested root's own caller role is exempt. | Non-boolean is `invalidRequest`. |
| `GraphNode.declaration` | `Declaration` | In pinned snapshot/source set. | Dangling node invalidates result. |
| `.depth` | `UInt` | Shortest included-path distance from root. | Incorrect distance invalidates result. |
| `GraphEdge.call` | `Call` | Earliest source-order representative of an eligible duplicate group, or a singleton. | Never one per possible dispatch target. |
| `.callSiteCount` | positive `UInt` | Exact represented measured-site count; representative call and binding prove only that occurrence. | Zero or fabricated anchors invalid. |
| `.from` | `SyntaxId` | Call owner/admitted node. | Mismatch invalid. |
| `.to` | `SyntaxId?` | Non-null only for admitted node. | Refused/boundary target stays only in binding, except that a `dispatch` boundary shows its admitted exact target (owner ruling 2026-10-31, #557). |
| `.binding` | `CallBinding?` | Selected producer enrichment. | Missing is explicit boundary. |
| `.visit` | `new \| seen \| boundary` | `new/seen` only with admitted target; boundary otherwise, including a `dispatch` boundary with `.to`. | Inconsistent shape invalid. |
| `.boundaryReason` | `none \| external \| unresolved \| ambiguous \| dispatch \| stale \| nodeLimit \| missingEvidence` | `none` only for new/seen; precedence below. | Inconsistent reason invalid. |
| `Frontier.reason` | `depth \| nodeLimit \| callLimit \| filtered \| responseBytes` | Depth, capacity, filtering or response clipping. | Semantic boundaries remain edges. |
| `.nodeId` | `SyntaxId` | Retained owner node. | Dangling invalid. |
| `.callId` | `OccurrenceId?` | NodeLimit uses refused representative call; all other reasons null. | Wrong combination invalid. |
| `.targetId` | `SyntaxId?` | NodeLimit uses refused target; otherwise null. | Wrong combination invalid. |
| `.nextOrdinal` | `UInt?` | Depth=0; every other reason null. | Wrong combination invalid. |
| `.omittedCalls` | `UInt` | Exact omitted measured-site count, never group count; nodeLimit 0. | Wrong arithmetic invalid. |
| `Warning.code` | `coverageIncomplete \| staleEvidence \| staleTarget \| bindingAmbiguous \| syntaxOnly` | Required exactly as in Warning completeness (warnings-v1). | Unknown code invalid. |
| `.message` | `Text` | Concrete warning. | Empty invalid. |
| `.provenanceId` | `Text?` | Relevant returned provenance, or null for an aggregate warning (including `possiblyStale`). | Dangling invalid. |
| `GraphResult.request` | `GraphRequest` | Exact effective request, with defaults materialized. | Mismatch invalid. |
| `.resolvedRevisionId` | `Text` | Equals pinned revision. | Fallback/mismatch invalid. |
| `.nodes` | `GraphNode[]` | Admission order. | Wrong order/duplicate invalid. |
| `.edges` | `GraphEdge[]` | Deterministic ancestor-closed priority order below. | Wrong order/duplicate invalid. |
| `.frontier` | `Frontier[]` | Returned-node order, then depth/nodeLimit/callLimit/filtered/responseBytes, then stable call/target keys. | Wrong order/arithmetic invalid. |
| `.omitted` | `{filtered:UInt,callLimit:UInt,responseBytes:UInt,depth:UInt}` | Each count is exactly the sum of corresponding returned frontier omittedCalls. | Wrong arithmetic invalid. |
| `.hints` | request-field `Text[]` | Sorted unique applicable fields: depth, includeExternal, includeTests, maxCalls, maxNodes, rootSyntaxId. Suggestions only. | Wrong fields/order invalid. |
| `.coverage` | `Coverage[]` | Selected/native evidence relevant to nodes/calls, including explicit missing diagnostics. | Hidden absence invalid. |
| `.provenance` | `Provenance[]` | Relevant evidence and freshness. | Dangling/omitted selected evidence invalid. |
| `.partial` | `boolean` | True iff truncated, filtering omissions, selected coverage not complete, or any boundary edge. | False never asserts runtime completeness. |
| `.truncated` | `boolean` | True iff any depth/node/call/response-byte frontier exists; filtering alone does not set it. | Exact cap/grouping alone does not set it. |
| `.warnings` | `Warning[]` | Exactly the warnings-v1 set; unique by `(code,provenanceId)`; sorted by `(code,provenanceId,message)`. | Missing, extra, duplicate-key, or unsorted warning invalid. |
| `Error.code` | `invalidRequest \| invalidRecord \| invalidRange \| invalidDigest \| unsupportedEncoding \| sourceSetDenied \| revisionUnavailable \| rootMissing \| producerUnavailable` | Exact failure category. | Unknown code invalid. |
| `.message` | `Text` | Concrete failure. | Empty invalid. |
| `.field` | `Text?` | Offending logical field when applicable. | No fabricated field. |
| success `.ok` | literal `true` | Selects success variant. | Other/mixed variant invalid. |
| success `.result` | `GraphResult` | Present only on success. | Missing result or any error field invalid. |
| failure `.ok` | literal `false` | Selects failure variant. | Other/mixed variant invalid. |
| failure `.error` | `Error` | Present only on failure. | Missing error or any result field invalid. |

*Amended by [#1855: a graph adds `contains` steps and the `closure` frontier reason](../amendments/mcp-readonly-pilot-contract/1855-graph-through-closures.md).*

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../amendments/contract-v1/1687-graph-partial-scope.md).*

Success is `{ok:true,result:GraphResult}` and failure is `{ok:false,error:Error}`. They are exclusive. Corrupt snapshots yield no best-effort result.

### Warning completeness (warnings-v1)

A `GraphResult` carries **exactly** one warning for each key `(code, provenanceId)` whose condition below holds, and no other warnings. A warning's `message` is free nonempty text, not part of its key or trigger. Evaluate only the returned request, coverage, provenance, and bindings on returned edges; evidence outside the result cannot add a warning.

| Code | Required if and only if | `provenanceId` |
|---|---|---|
| `syntaxOnly` | `request.semanticProducerId` is null and a returned document's language has no default producer (owner ruling 2026-10-30, #483). The message names each such language's reason, for example `multiple semantic producers for rust; showing syntax`. | null |
| `coverageIncomplete` | At least one returned *selected* coverage row is not complete. This is exactly the selected-coverage-incomplete operand of `partial`, not `partial` as a whole: a selected row has `state=failed` or `state=partial`. | null |
| `staleEvidence` | A returned `Provenance` has `freshness=stale`. | That provenance's `id`; one warning for each stale provenance. |
| `staleEvidence` | At least one returned `Provenance` has `freshness=possiblyStale`. | null; one aggregate warning, however many provenances are possibly stale. |
| `staleTarget` | A binding on a returned edge has `staleTarget=true`. | That binding's `provenanceId`; one warning per distinct provenance. |
| `bindingAmbiguous` | A binding on a returned edge has `resolution=ambiguous`. | That binding's `provenanceId`; one warning per distinct provenance. |

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../amendments/contract-v1/1687-graph-partial-scope.md).*

The aggregate `possiblyStale` key avoids repeating one warning for every affected document during ordinary manifest changes; each returned provenance still exposes its own freshness.

The coverage row rule requires all relevant rows to exist as specified above. A missing required row makes the result invalid; it is not a warning substitute. An unselected `omitted` or `unsupported` row alone does not trigger `coverageIncomplete`; an unsupported *requested role* represented by a selected `partial` row does. A frontier, boundary edge, or `partial=true` alone does not trigger that code. Conversely, independent coverage or freshness conditions still trigger their own warnings even when a boundary or frontier exists.

Deduplicate by `(code, provenanceId)` even when multiple edges share one binding provenance; two messages for the same key are invalid. Sort warnings by `(code, provenanceId, message)` using the declared **code enum order** and null-before-text tuple ordering in the conventions above, not lexical code order. A missing required warning, an extra warning without its condition, or an invalid/duplicate key invalidates the result. Unresolved and external bindings, dispatch boundaries, node limits, and truncation have no *dedicated* warning code; their `boundaryReason`, frontier, `partial`, and `truncated` fields retain their existing meanings. No new warning codes are introduced.

#### Worked warning checks

The following are hand-evaluated warning-key arrays; each assumes an otherwise valid result, a nonempty message for every listed warning, no unmentioned trigger, and the required coverage/provenance/edge fields. The arrays state `(code, provenanceId)` only because message text does not affect the required set.

1. **Syntax only.** The request has `semanticProducerId=null`, no published producer covers the root's language, all returned selected coverage is complete, the root has no calls, and no returned provenance is non-fresh. `partial=false`; warning keys are `[(syntaxOnly,null)]`. No `coverageIncomplete` follows from syntax-only selection itself.
2. **Two ambiguous bindings, one provenance.** The request names a semantic producer; two returned edges have ambiguous bindings with `provenanceId=pA`, and all selected coverage is complete and returned provenance fresh. Both edges are boundaries, so `partial=true`, but warning keys are only `[(bindingAmbiguous,pA)]`—not two warnings and not `coverageIncomplete`.
3. **Three possibly-stale provenances.** Returned provenances `p1,p2,p3` each have `freshness=possiblyStale`; the request names a semantic producer, selected coverage is complete, and no returned edge binding is ambiguous or has a stale target. Warning keys are `[(staleEvidence,null)]`, not three per-provenance warnings. Each provenance still exposes its own freshness.
4. **Mixed freshness and a stale boundary.** Returned `p1` and `p3` are `possiblyStale`, `p2` is `stale`, and a returned edge binding captured at the requested revision has `provenanceId=p3`. `p3` is `possiblyStale` because the request compares its producer at a different version (same revision, same occurrences), so the edge is a `stale` boundary. `p2` is a historical declaration proof for a returned declaration in document `D2`. `D2`'s bytes changed since `p2`'s captured revision, and the producer's requested-revision tuple for `D2` is `omitted`, which is unselected and so adds no `coverageIncomplete`. The request names a semantic producer and selected coverage is complete. Warning keys, in code-enum and null-before-text order, are `[(staleEvidence,null),(staleEvidence,p2)]`; the stale boundary sets `partial=true` without adding `coverageIncomplete`. No `staleTarget` key arises in v1 (see `CallBinding.staleTarget`).
5. **Coverage versus other partial causes.** With a selected `partial` coverage row and an unselected `unsupported` row for a distinct relevant tuple, no other triggers, `partial=true` and warning keys are `[(coverageIncomplete,null)]`. If the selected row becomes `complete` while only the unselected `unsupported` row remains, no boundary or frontier exists, and all else stays fresh, then `partial=false` and `warnings=[]`. A depth frontier alone instead makes `partial=true` and `truncated=true` with `warnings=[]`.

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../amendments/contract-v1/1687-graph-partial-scope.md).*

### Pinned bounded priority algorithm

1. Pin the requested revision and resolve the exact root. Always retain it at depth 0, even when it is test code. Nodes are unique by exact syntax identity; admit and expand each node at most once. Keep root reachability, ancestor closure, shortest included-path depths, and cycle/seen behavior. A boundary is not an included path: a declaration admitted only by a dispatch boundary (#557) sits one past its nearest owner, is never expanded, and contributes no frontier or omission for its own calls.
2. Inspect only immediate calls owned by admitted nodes, under existing work/deadline checks. Nested executable containers (callables, and types or namespaces declared inside a node) keep their own owners. Use published native/semantic resolution and stored declaration roles only: no source parsing, package/name guessing, new resolver work or live graph configuration. Standard-library calls are external only when published facts classify them so. Unknown classification remains visible and never authorizes traversal.
   *Amended by [#1855: a function's closures are inspected with it](../amendments/mcp-readonly-pilot-contract/1855-graph-through-closures.md).*
3. At the requested depth, emit no edges. Nonempty owners get a depth frontier (`nextOrdinal=0`) for all immediate measured calls. Below depth, suppress published external calls unless `includeExternal`, including stale external bindings. Suppress calls with a non-root test caller or exact resolved internal test callee unless `includeTests`. The requested root's caller role never suppresses its own calls; its exact test callees remain filtered. A non-root test+external site needs both flags true. Excluded callees are not expanded (owner rulings, 2026-10-28, #379).
4. Group calls only within one caller, to the same exact resolved internal callee, with identical disposition, binding outcome/proof/freshness and filter membership. Unresolved, ambiguous and external calls stay singleton. Never group by spelling/package. The earliest `(path UTF-8 bytes,start,end,call ID ASCII bytes)` call is the representative; preserve its `Call` and `CallBinding` unchanged. `callSiteCount` counts all represented sites without fabricated anchors.
5. Select pending groups in deterministic priority: fresh admissible resolved internal direct/constructor first; external leaves second; other boundaries third. Within a rank sort by shallower owner depth, stable owner document/syntax identity, then representative source-order key. Rank precedes node-cap refusal: refused internal edges do not become lower-priority boundaries. Do not take a source-order first-500 cut before ranking. An ancestor edge must be retained before any group owned by its target.
6. Each emitted group consumes one `maxCalls` unit; represented sites may exceed 500. An admissible admitted target is `seen` and consumes no node. An unseen target is `new` unless `maxNodes` refuses it: then emit a `nodeLimit` boundary and per-representative nodeLimit frontier (call/target set, nextOrdinal null, omittedCalls 0), and continue. A `dispatch` boundary's exact internal target is admitted when a node is free and set as `.to`, and the edge stays `visit=boundary`; with no node free the edge stays target-less, with no frontier (#557). Exact caps with no remaining work do not truncate.
7. Semantic boundary precedence remains missing binding/coverage=`missingEvidence`; non-fresh binding or stale target=`stale`; then ambiguous/unresolved/external resolution; then nonstatic=`dispatch`; only then node limit. Only existing fresh exact unambiguous internal direct/constructor evidence with staleTarget=false permits traversal. Syntax-only measured calls stay missingEvidence.
8. Assign each omitted measured site exactly once, with precedence depth, filtered, callLimit, responseBytes. Aggregate callLimit/filtered/responseBytes per retained owner with null callId/targetId/nextOrdinal. Counts cover immediate calls of retained nodes only, never unexplored descendants. Grouped represented sites are not omissions. Order frontiers by returned-node order, reason order depth/nodeLimit/callLimit/filtered/responseBytes, then stable call/target keys; `omitted` is the exact per-reason sum.
   *Amended by [#1855: a closure's omissions are its function's](../amendments/mcp-readonly-pilot-contract/1855-graph-through-closures.md).*
9. Hints are sorted unique request fields: includeExternal/includeTests only for actual suppressed sites; depth/maxNodes/maxCalls only for applicable limits that can be increased; rootSyntaxId suggests a narrower root under limit pressure, including response bytes. Hints do not promise completeness. Filtering alone makes partial, not truncated; grouping alone makes neither. Recompute warnings-v1 only from retained evidence and representative bindings: no omission warning codes or new GraphError codes.
10. Build the bounded grouped answer once. Serialize and check its complete JSON-RPC frame first; return it unchanged if it fits. Only on overflow, fit bytes in one forward pass over its proper ancestor-closed priority prefixes: add the next group only while the complete serialized JSON-RPC frame fits, then stop at the first non-fitting prefix. No descending exhaustive scan or maximal-fit promise. Rebuild retained nodes/evidence/frontiers/warnings from frozen facts, without SQL/resolver re-evaluation. Drop frontiers of byte-pruned nodes. Preserve the original effective request and limits. Disclose clipping with responseBytes frontiers and MCP `truncationReason:"response_bytes"`; root plus mandatory closure/disclosure not fitting yields existing `range_too_large`.

No cursor, pagination, execution ordering or runtime-completeness semantics exist in v1. Existing request 16 KiB and full-response 64 KiB bounds remain unchanged. No index/schema/publication or warnings-v1 change is implied by these query projection rules.

### Hand-evaluated graph cases

Notation: `N(X,d)` is a node; `E(call,from,to,visit,reason)` is an edge; `F(reason,node,call,target,next,omitted)` is a frontier. Arrays below are the exact ordered logical arrays. Budgets are adequate unless stated; include flags are true where external/test sites must be retained. Each edge has callSiteCount=1 unless stated. Stable owner identity sorts B before C in the examples below.

1. **Source order versus evaluation.** Owner A has outer `c0:[10,20)` to F and nested `c1:[12,18)` to G. `nodes=[N(A,0),N(F,1),N(G,1)]`; `edges=[E(c0,A,F,new,none),E(c1,A,G,new,none)]`; `frontier=[]`; calls=2, nodes=3. The outer start sorts first despite evaluation intuition.
2. **Callback/method reference.** In owner A, the source expression `scheduler(C::run)` has one measured invocation, `a0`, whose fresh exact direct binding targets scheduler declaration S. `C::run` is a method-reference `Reference`, and callable body C owns no invocation caused by being passed. With depth 1, adequate budgets, and no measured calls owned by S, A's ordered call array is exactly `[a0]`. The hand evaluation is `nodes=[N(A,0),N(S,1)]`; `edges=[E(a0,A,S,new,none)]`; `frontier=[]`; calls=1, nodes=2, queued=0 after completion, `truncated=false`, `partial=false`. Thus the real scheduler invocation is the only emitted call from A. There is no measured or synthesized call `A→C`, no edge to C's body, and C is not admitted merely because the callback reference was passed.
3. **Cycle.** A has `a0→B`; B has `b0→A`; depth 2. `nodes=[N(A,0),N(B,1)]`; `edges=[E(a0,A,B,new,none),E(b0,B,A,seen,none)]`; `frontier=[]`; calls=2, nodes=2. A is never re-enqueued. Self-loop A→A: `nodes=[N(A,0)]`; `edges=[E(a0,A,A,seen,none)]`; `frontier=[]`; calls=1.
4. **Queued/visited diamond.** A local calls are `a0→B,a1→C`; B has `b0→D`; C has `c0→D`; depth 3. Priority/admission yields `nodes=[N(A,0),N(B,1),N(C,1),N(D,2)]`; `edges=[E(a0,A,B,new,none),E(a1,A,C,new,none),E(b0,B,D,new,none),E(c0,C,D,seen,none)]`; `frontier=[]`; calls=4. C sees D while D is queued, before D expansion.
5. **Depth.** Chain A→B→C, depth 1: `nodes=[N(A,0),N(B,1)]`; `edges=[E(a0,A,B,new,none)]`; `frontier=[F(depth,B,null,null,0,1)]`; calls=1; truncated/partial true. Depth 0: `nodes=[N(A,0)]`; `edges=[]`; `frontier=[F(depth,A,null,null,0,1)]`; calls=0.
6. **Node cap with later seen edge.** A calls in order `a0→B,a1→C,a2→A`, maxNodes=2. `nodes=[N(A,0),N(B,1)]`; `edges=[E(a0,A,B,new,none),E(a1,A,null,boundary,nodeLimit),E(a2,A,A,seen,none)]`; `frontier=[F(nodeLimit,A,a1,C,null,0)]`; calls=3. The refused C does not stop the later self-loop.
7. **Global call cap.** A calls `a0→B,a1→C`; B calls `b0→D`; maxCalls=1. After a0: `nodes=[N(A,0),N(B,1)]`; `edges=[E(a0,A,B,new,none)]`; `frontier=[F(callLimit,A,null,null,null,1),F(callLimit,B,null,null,null,1)]`; calls=1. Frontiers follow returned-node order A, then B. With maxCalls=0 and root calls `[a0,a1]`: `nodes=[N(A,0)]`; `edges=[]`; `frontier=[F(callLimit,A,null,null,null,2)]`; calls=0. With maxCalls=1 and A's only call `a0→B`, B empty: arrays are nodes A,B, one new edge, `frontier=[]`; exact cap has no remaining work, so not truncated.
8. **Dispatch and freshness.** (a) A has c0 with a fresh resolved internal virtual binding to declaration B and one possible target V: `E(c0,A,B,boundary,dispatch)`. `nodes=[N(A,0),N(B,1)]`; `edges` is that one; `frontier=[]`; calls=1. B is not expanded (#557); V is not admitted and possible dispatch remains only in the binding; partial is true. (b) An independent snapshot: A has c0 as in (a) plus c1 with an exact direct internal binding. The request compares the selected producer P at a different version than P's captured basis; within (b) the captured and requested comparisons share its one unchanged revision, source calls and occurrence IDs. Every P proof is then `possiblyStale`, and `stale` precedes `dispatch`: `E(c0,A,null,boundary,stale)`, `E(c1,A,null,boundary,stale)`. `nodes=[N(A,0)]`; edges are those two in source order; `frontier=[]`; calls=2. Neither V nor c1's target is admitted; partial is true.

9. **Source order and grouping.** A has calls c0:[10,20), c1:[12,18) with identical proof to exact F. Return nodes A0,F1 and one E(c0,A,F,new,none,2). maxCalls=1 is exact, not truncated. Distinct proof keeps two groups; spelling alone never groups.
10. **Priority/node limit.** A's earlier external x precedes internal b→B and c→C in source; includeExternal=true,maxNodes=2. Emit b, then c as nodeLimit, then x. The c frontier has its representative call and C target, omittedCalls0; node refusal does not demote c below x.
11. **Filtering/overlap (owner rulings, 2026-10-28, #379).** Test root A has an external site x, exact internal production site b and exact internal test site t. Both false retains A and b, suppresses x and t, omitted.filtered=2, hints=[includeExternal,includeTests], partial=true,truncated=false. The root's caller role does not suppress b or unclassified calls. includeTests=true alone still suppresses x, even if x's binding is stale; includeExternal=true alone still suppresses t. For an included non-root test caller, the caller-role rule still applies.
12. **Bytes.** Frozen bounded answer A→B,A→C,B→D has a fitting prefix A→B but not its next group. Keep A0,B1 and A→B; count remaining represented sites owned by A/B as responseBytes, not callLimit. Preserve request.maxCalls. Pruned C/D add no frontiers or evidence. Envelope truncationReason is response_bytes.

## Artifact validity and failure disposition

| Condition | Disposition |
|---|---|
| Invalid shape/unknown field, dangling nonexternal reference, invalid range/encoding, impossible state/cardinality, digest mismatch, or conflicting duplicate key | Reject the affected producer artifact atomically. Publish none of its records. |
| Valid artifact intentionally lacks evidence | Publish `partial`, `unsupported`, `omitted`, or `failed` tuple coverage with required diagnostic; valid present evidence remains usable according to freshness. |
| Non-exact join | Preserve diagnostic evidence; install no binding. |
| Missing/corrupt pinned revision or invalid request | Return the typed failure only, never a partial result/current fallback. |
| Old evidence after failed refresh | Retain as labelled historical provenance; never bind it to a new revision or call it fresh. |

*Amended by [#1602: a symbol key the producer shares is left out, not the artifact](../amendments/contract-v1/1602-shared-symbol-keys.md).*

Valid partial evidence is therefore not a malformed partial artifact. Atomic rejection protects coherence; coverage states describe deliberate, well-formed incompleteness.

## Review checklist

The independent reviewer must mark every finite item before vectors are authored:

- [ ] Shared types plus every field of Producer, SourceSet, DocumentKey, Document, Revision, and Coverage: exact type, required/null rule, invariant, and failure.
- [ ] SemanticBasis and Provenance fields; manifest sorting and empty-prefix component hashes; tuple coverage independent from freshness.
- [ ] Declaration, SymbolKey, Symbol, both Target variants, DeclarationBinding, and TypeRelationship; syntax IDs never replaced by symbols.
- [ ] Range, MeasuredAnchor, Join, Call, ControlRegion, and Reference; coordinate conversion and exact/ambiguous/unmatched cases.
- [ ] Resolution's four cardinalities and every CallBinding field; contradictory exact evidence becomes ambiguous.
- [ ] Signature, Key, Header, Parameter, DurableAnchor, GroupContinuity, and AnchorResult; required nulls and all digest domains.
- [ ] GraphRequest defaults/limits and every GraphNode, GraphEdge, Frontier, Warning, GraphResult, and Error field.
- [ ] Malformed artifact atomic rejection versus valid partial publication.
- [ ] Two producers/document; partial-fresh; complete-stale; changed dependency/config/producer with same caller; missing basis; v1 rejection of `staleTarget=true` and wrong-revision internal targets (publication-rejoined targets use r2 IDs); failed refresh.
- [ ] All four lookup rules, measured spelling versus lookup normalization, seven roles, only Java alias N/A, and the per-language 40-reference-record counting boundary.
- [ ] Canonical bytes byte-for-byte; NUL is part of each domain; stable declaration input/exclusions; Java signatures; exact sibling grouping/ordinals; document-version-local `occ:v2` occurrences with revision-scoped semantic validity ([Decision 0003](decisions/0003-per-document-occurrence-ids.md)).
- [ ] Header projection limitations; group hashes/counts; continuity is independent; all six anchor scenarios and unknown same-count continuity.
- [ ] Priority, ancestor closure, shortest depths, duplicate/filter admission and each explicit graph array: nested/evaluation, callback, cycle, self-loop, queued diamond, depth 0/1, node cap plus later seen, call cap/zero/exact, dispatch, producer-version stale boundary.
- [ ] Counters, frontier combinations/arithmetic, creation order, exact-cap behavior, boundary precedence, partial/truncated definitions.
- [ ] Wording never equates syntax, semantic binding, reference, call, or possible dispatch and never promises runtime completeness.
- [ ] Scope remains prospective: no production ID/API/storage/traversal migration and no executable checker claim in this slice.

**`catchingUp` versus `needsReimport` (owner ruling #620, 2026-11-03).** A changed document or actual dependent is `catchingUp` only when bounded S will finish it: its producer has a retained raw selection at N that S re-admits. A producer or language with no retained raw input reports those documents `needsReimport` instead, and its language carries the #650 `needsReimport` reason; it is never permanently `catchingUp`. A producer whose retained selection S will re-admit records no re-import reason at N, and S clears the reason for every producer it publishes. Unchanged documents keep their `olderBasis` evidence, and retained history (`semantic_history`) is served at N as before. Graph, sequence and reference traversal report a `needsReimport` boundary for such endpoints, like `catchingUp`, never a negative conclusion. `catchingUp` also covers a scheduled or running automatic producer re-run, as a label only: see [Automatic producer re-runs (#660)](#automatic-reruns-660) below (owner ruling 2026-11-08 on #660, D10).

<a id="automatic-reruns-660"></a>**Automatic producer re-runs (#660).** *Status: implemented (owner ruling 2026-11-08 on #660, D1–D11).* The orchestration (opt-in, approval, trigger, gates, lease) is in [local topology T09](../local-topology.md#automatic-producer-re-runs-660). For evidence meaning:
- **`catchingUp` also covers a scheduled or running automatic re-run (D10).** While an approved automatic re-run of producer P is `scheduled` or `running` for the checkout, P's documents that would read `needsReimport`, and its changed documents, read `catchingUp` with reason `producer re-run scheduled`. The language itself is listed at language level with that reason whenever P is `scheduled` or `running`, even when no committed document is pending. Otherwise they read `needsReimport` with its typed reason; after a failed automatic run the reason is `automatic re-run failed: <code>` (D8; storage contention such as `rebuild_in_progress` is not a failure, so P stays `scheduled` and reads `catchingUp`, owner ruling 2026-11-18 (#1216)). Only this **label** comes from published runtime state. Evidence, coverage, freshness, projection pins and traversal boundaries still come from the selected committed revision, so a `catchingUp` label never makes old evidence current, and traversal reports the same boundary it reports for `needsReimport`.

  *Amended by [#1834: a manual import is due one resident run](../amendments/local-topology/1834-resident-run-after-manual.md).*

- **Strict basis (D5).** An automatic run's result is a fresh generated import: the strict original basis rule applies, and the #650 retained-recovery exception does not extend to it. No partial or below-head result is published.
- **Top-level note (D11).** Evidence answers carry a top-level per-language note of these states, projected from the same per-language state that describe reports. Its wire shape is the [MCP #660 amendment](../mcp-readonly-pilot-contract.md#amendment-660-semanticstatus-on-evidence-answers), which is on the wire at `toolVersion` 28.
