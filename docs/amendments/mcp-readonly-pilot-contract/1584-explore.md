# Amendment (#1584): opt-in literal exploration

- **Issue:** [#1584](https://github.com/SquashMerge/trellis/issues/1584)
- **Owner ruling:** The issue requests opt-in indexed exploration, literal resolution, independent section pages and factual parity. The closed wire objects, fit scheduling and advertisement budget below are engineering choices implementing that request, not claims of a separate prior owner ruling.
- **Date:** 2026-12-07
- **Ratification:** Ratified by the supervisor on 2026-12-09 under the owner's amendment-ratification delegation (2026-11-08): it implements #1584, which the owner approved for 0.3 (2026-12-07) as the benchmark's single-tool arm, opt-in behind `--tools explore`. Its 8 KiB full-entry budget follows the owner's 2026-12-09 catalog ruling (full output schemas are opt-in and not model context). Text cleared by Prime at 1768e184 (PR #1626); re-ratified on 2026-12-10 after the trellisbot review 6270658987 fixes (public header projection, per-pair work charge before layer pairs are collected, re-admission when the head moves during the publication wait, with the answer reserve shortening only the wait), which apply the existing bounded-work and `revision_conflict` contracts; text cleared by Prime2 at e135100d
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [Shared schema and limits](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [Stable declaration lookup keys](../../mcp-readonly-pilot-contract.md#amendment-593-stable-declaration-lookup-keys), [Imported evidence and agent-sized responses](../../mcp-readonly-pilot-contract.md#amendment-528-imported-evidence-and-agent-sized-responses)

It extends the `--tools` sets of [#1597](1597-default-catalog-without-read-source.md#tool-catalog)
and the advertised envelope rule of [#1590](1590-small-output-schemas.md), as below.

`toolVersion` is **54** (previously 50, #1597), because the catalog changes.

## Session selection and input

`trellis mcp --tools` ([#1597](1597-default-catalog-without-read-source.md#tool-catalog))
takes a third value, `explore`. Its connection lists and accepts exactly one tool,
`trellis_explore`, in both protocol modes; a `tools/call` naming any other tool fails as
an unknown tool (`-32602`) before dispatch, as for any tool outside a set. The `default`
and `all` sets do not list or accept `trellis_explore`: their entries, order, bytes and
annotations are unchanged. The relay carries the set to the daemon in its attach request,
as it does for `all`, and the set is fixed for the life of the connection. Tool selection
stays independent of `--full-output-schemas`.

*Amended by [#1744: one tool set, Explore, search and show](1744-tool-profiles.md): every connection lists `trellis_explore`, and there is no `--tools`.*

The closed input is `{schemaVersion:1,target:string,workspace?:string,kind?:Kind,
aspects?:Aspect[],paths?:string[],limit?:UInt,offset?:UInt,expectedBasis?:Basis}`.
Kind order is `symbol,file,directory,endpoint,layer,app`; Aspect order is
`declaration,callers,callees,references,rules,endpoints,source`.
Target is a nonempty literal, without trimming, case folding, prose interpretation or
ranking. Aspects are nonempty and distinct. Paths are existing anchored positive source
globs; absent/empty means all native source documents. Limit is 1–50. Presence of offset,
including zero, requires exactly one explicit aspect. Nulls and unknown fields fail.
UInt, workspace, basis and typed failures retain the parent contract.

*Proposed amendment [#1744: metrics input and population](1744-explore-metrics.md#input-and-population).*

*Proposed amendment [#1744: explicit workspace input and resolution](1744-explore-workspace-target.md#resolution-and-admission).*

*Amended by [#1744: the structure aspect and its `depth`](1744-explore-structure.md#input-and-views).*

*Amended by [#1744: prospective files](1744-explore-parity.md#prospective-files) and [endpoint `instance`](1744-explore-parity.md#endpoint-instance).*

*Proposed amendment [#1640: compact Explore sections](1640-explore-compact-sections.md) adds optional `detail`.*

*Proposed amendment [#1705: Explore answers rules and rule instances](1705-explore-rule-targets.md#rule-targets) adds kind `rule` and optional `instance`.*

Resolve exhaustively before cardinality, never through a ranked first page. Paths never
filter resolution. Zero matches is `not_found`; one resolves with no candidates; more
than one returns candidates only, full total and bounded continuation, no sections.
Optional kind restricts the inventory, never prioritizes it. An explicit native kind does
not wait for unrelated architecture. Missing unrestricted inventory is typed `building`,
not false uniqueness. Selected-key errors are failures, not absence.

*Amended by [#1939: a declaration without `kind`](1939-explore-without-kind.md) resolves without the core.*

*Proposed amendment: [#1639 Explore lookup failures](1639-explore-lookup-failures.md#lookup-failures).*

| Kind | Literal selectors | Closed identity |
|---|---|---|
| symbol | SID, complete stable key, exact stored name/decoded leaf | `{document:DocumentKey,syntaxId:SyntaxId}` |
| file | exact indexed relative path | `{document:DocumentKey}` |
| directory | indexed ancestor without trailing slash; `.` root | `{path:string}` |
| endpoint | uppercase existing HTTP method, space, exact template | `{ordinal:UInt,configuration:ConfigDescriptor|null}` |
| layer | authored name or complete `app-selector::layer-name` | `{ordinal:UInt,configuration:ConfigDescriptor}` |
| app | existing name or manifest selector | `{ordinal:UInt,configuration:ConfigDescriptor|null}` |

*Proposed amendment [#1671: Rust module paths](1671-lookup-text-module-paths.md#rust-module-paths) also matches the stable keys a crate-relative Rust module path spells.*

*Proposed amendment [#1705: rule targets](1705-explore-rule-targets.md#rule-targets) adds the `rule` kind, its selectors and its identity.*

`ConfigDescriptor={path:".trellis/rules.toml",source:"checkout-config",contentHash:Hash}`;
null means captured absence. Ordinals precede filtering: complete route extraction then
unmatched clients, effective checker layer entries, authored-then-detected apps.
They are pin/config-local, not durable IDs or accepted selectors. Duplicate inventory
entries remain distinct. Only equal complete symbol identities deduplicate. Complete
stable keys are compared across all document prefixes, never split at the first `::`.

`Candidate={kind,path,lookupKey,identity}`. Path is the document, directory, actual handler
or unmatched-call path, rules descriptor, or actual app manifest (authored fallback:
rules descriptor). Lookup key is stable key or SID fallback for symbols; canonical
path for files/directories; method/template for endpoints; authored layer name; manifest
or name for apps. Sort by kind order, path bytes, key bytes, recursively byte-key-sorted
canonical identity JSON; arrays keep their order. Duplicate lookup keys are allowed.

## Applicability and defaults

| Kind | declaration | callers | callees | references | rules | endpoints | source |
|---|---|---|---|---|---|---|---|
| symbol | declaration | incoming | outgoing | — | file governance | identity match | measured range |
| file | membership/all declarations | — | — | out/in | governance/check | either side | whole file |
| directory | membership/top-level declarations | — | — | out/in | governance/check | either side | — |
| endpoint | actual handler/declaration | actual sites | handler* | — | resource/check/governance | exact | handler* |
| layer | member membership/top-level | — | — | out/in | policy/users/check | either side | — |
| app | member membership/top-level | — | — | out/in | policy/users/check | either side | — |

*Amended by [#1886: an unnamed function expression is an anonymous function](../contract-v1/1886-unnamed-function-expressions.md#what-stays-as-it-was): what is directly in an unnamed `function` expression around top-level code is top level.*

`*` requires actual indexed handler identity/range; no inferred callable.
Defaults: function/method symbols declaration/callers/callees; other symbols declaration;
files/directories declaration/references/rules; layers/apps rules; endpoints endpoints.
Expand once after resolution. Explicit calls on nonfunctions retain native reader semantics.

*Proposed amendment [#2183: a large folder answers with `declaration` unless aspects are named](2183-large-folders.md).*

*Proposed amendment [#1744: metrics applicability, with unchanged defaults](1744-explore-metrics.md#input-and-population).*

*Proposed amendment [#1744: workspace declaration default](1744-explore-workspace-target.md#declaration).*

*Amended by [#1744: structure applicability, with unchanged defaults](1744-explore-structure.md#input-and-views).*

*Proposed amendment [#1705: rule targets](1705-explore-rule-targets.md#rule-targets): a rule answers only `rules`, its default.*

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*

## Closed output and rows

Success spells its evidence basis `basis`, not `evidenceBasis`, with no duplicate:
`{schemaVersion,requestId,workspace,catchingUp,basis,data,warnings,semanticStatus,
partial,truncated,truncationReason}`. Failure retains existing typed attribution,
sanitization and retryability, and has no success data. Its schema is the shared
`Failure` of the architecture tools (as `trellis_rules_check` advertises it), with
nullable `currentBasis` and `currentContentHash`.

*Proposed amendment [#1744: workspace rows and startup failure](1744-explore-workspace-target.md).*

*Proposed amendment: [#1639 Explore lookup failure fields](1639-explore-lookup-failures.md#lookup-failures).*

`Page={offset:UInt,nextOffset:UInt|null,total:UInt}`.
`data={resolved:Candidate|null,candidates:Candidate[],sections:Section[],
omitted:Omission[],page:Page}`.
`Section={aspect,rows:TaggedRow[],meta:SectionMeta,page:Page}`.
`TaggedRow={type:RowTag,row:object}`.
Omission variants are `{aspect,reason:"not_requested"}`, `{aspect,reason:"not_applicable"}`,
`{aspect,reason:"over_budget",offset:UInt,count:UInt}`, `{aspect,reason:"building"}`.
*Amended by [#1940: a missing rules file is an answer](1940-missing-rules-file.md): `{aspect:"rules",reason:"rules_not_found"}`.*
*Proposed amendment [#2183: a large folder answers with `declaration` unless aspects are named](2183-large-folders.md).*
*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*
Building is reserved vocabulary, never a way to hide an attempted failed read.
Over-budget offset equals section nextOffset and count equals total minus offset.
Resolved data.page is `{offset:0,nextOffset:null,total:sections.length}`; ambiguous
data.page pages candidates. It is never an aggregate row cursor.

*Amended by [#1740: a native callers or callees section's `page` repeats its completeness](1740-page-completeness.md).*
*Amended by [#1790: `page` no longer repeats it; a section's first row carries its list status](1790-list-status-on-first-row.md).*

*Amended by [#1852: a compact envelope leaves out what has nothing to report, and lists unrequested sections once](1852-short-compact-answers.md#a-missing-field).*

All new objects below are closed; all fields are required unless explicitly optional.
Inherited DTOs retain their exact existing noncompact fields and optionality:
DeclarationValue, IncomingItem, OutgoingItem, file-mode ReferenceModule/ExternalPackage/
ProductionEdge/TestEdge/Unresolved, RuleInstance/TestOnly/Unassigned/ExternalPackage,
complete GovernanceData, Endpoint/Handler/Site, and SourceValue from their original tools.

*Proposed amendment [#1640: compact Explore sections](1640-explore-compact-sections.md) specifies the default rows and metadata; `detail:"full"` retains the DTOs below.*

`AppRef={identity:AppIdentity,app:App}` (the complete workspace-describe App).
`LayerRef={identity:LayerIdentity,name:string}`. A layer's served apps are not copied into
each row that names it: a shared layer can serve many apps. They appear as the
`sourceApp`/`destinationApp` contexts of its `configured_dependency` rows.
`Membership={document:DocumentKey,app:AppRef|null,layer:LayerRef|null}`.
`MemberRef={kind:"layer",layer:LayerRef}|{kind:"app",app:AppRef}`.
`Root={document:DocumentKey,symbolId:SyntaxId,displayKey:string,stableLookupKey:string|null}`.
`BindingMatches={boundHere:UInt,pointsHere:UInt,pointsElsewhere:UInt,noTarget:UInt}`.

| RowTag (finite twenty) | Closed row |
|---|---|
| membership | Membership |
| declaration | `{document:DocumentKey,value:DeclarationValue}` |
| handler | Handler |
| incoming_call | IncomingItem |
| outgoing_call | OutgoingItem |
| endpoint_site | `{endpoint:EndpointIdentity,site:Site}` |
| reference_module | `{view:"out"|"in",value:ReferenceModule}` |
| reference_external_package | `{view:"out"|"in",value:ReferenceExternalPackage}` |
| reference_production | `{view:"out"|"in",file:DocumentKey,value:ReferenceProductionEdge}` |
| reference_test | `{view:"out"|"in",file:DocumentKey,value:ReferenceTestEdge}` |
| reference_unresolved | `{view:"out",file:DocumentKey,value:ReferenceUnresolved}` |
| governance | complete GovernanceData |
| configured_dependency | `{source:LayerRef,destination:LayerRef,sourceApp:AppIdentity|null,destinationApp:AppIdentity|null}` |
| observed_user | `{target:MemberRef,role:"production"|"test",value:ReferenceProductionEdge|ReferenceTestEdge}` |
| rule_instance | RuleInstance |
| rule_test_only | RuleTestOnly |
| rule_unassigned | RuleUnassigned |
| rule_external_package | RuleExternalPackage |
| endpoint | Endpoint |
| source_line | SourceValue with startLine=endLine |

*Proposed amendment [#1744: tagged callable metrics rows](1744-explore-metrics.md#rows-metadata-and-labels).*

*Amended by [#1744: `reference_group` rows](1744-explore-structure.md#rows-and-metadata).*

*Amended by [#1744: an app target's check rows are the app's bucket](1744-explore-parity.md#an-app-targets-check-rows).*

*Amended by [#1684: append a typed references group to declaration call sections](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*

Reference file is the selected source for out, destination for in; support modules/packages
have no invented owner. SourceValue is `{path,contentHash,startLine,endLine,byteRange,text,evidence}`.
Rules order is governance by document key, configured dependencies, production users,
test users, checker instances/testOnly/unassigned/externalPackages. Dependencies enumerate
finite full effective layer/app contexts using the actual checker policy predicate,
positive allowed facts only, ordered source layer/app then destination layer/app, null first.
Only source layers that are the target layer (or serve the target app) are evaluated,
each against every destination layer. Each candidate layer pair, allowed or not, and each
emitted row is charged against a bound of 100,000 units; past it the call fails
`bounded_work`, never with part of the relation. Rows stay compact tuples until
a page projects them, so only the returned page's rows become JSON.
Users are observed incoming edges, never permitted consumers inferred as users.

## Exact metadata and closure

`SectionMeta={labels:Labels,native:DeclarationNativeMeta|CallNativeMeta|null,
references:ReferenceMeta|null,rules:RulesMeta|null,endpoints:EndpointMeta|null,source:SourceMeta|null}`.

*Proposed amendment [#1744: metrics metadata and structural labels](1744-explore-metrics.md#rows-metadata-and-labels).*

*Proposed amendment [#1744: workspace metadata](1744-explore-workspace-target.md#declaration).*

*Amended by [#1744: `meta.structure`](1744-explore-structure.md#rows-and-metadata).*

*Amended by [#1744: pinned last pages, and callers that point elsewhere](1744-explore-parity.md#callers-and-callees).*

*Amended by [#1684: keep separate reference coverage and proof metadata in both detail modes](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*

*Amended by [#1852: compact metadata is one status with its counts](1852-short-compact-answers.md#metadata).*

`Labels={warnings:Warning[],semanticStatus:SemanticStatusItem[],partial:boolean,
truncated:boolean,truncationReason:null|"response_bytes"|"limit"|"callee_text"}`.
`DeclarationNativeMeta={kind:"declaration",documents:DocumentRef[],coverage:Coverage[],provenance:Provenance[]}`.
`CallNativeMeta={kind:"calls",root:Root,documents:DocumentRef[],coverage:Coverage[],
provenance:Provenance[],semanticBases:SemanticBasisEntry[],semanticDocuments:DocumentSemanticStatus[],
incoming:IncomingMeta|null,outgoing:OutgoingMeta|null}`.
`IncomingMeta={match:NameMatch,scopeCoverage:LanguageStatus[],bindingMatches:BindingMatches,
boundElsewhereOmitted?:UInt}`; `OutgoingMeta={externalOmitted?:UInt}`, with inherited presence/count meaning.
*Amended by [#1744: the 15 older tools are removed](1744-remove-legacy-catalog.md): `externalOmitted` is gone.*
*Amended by [#1638: incoming calls leave out `pointsElsewhere` callers by default](1638-incoming-omits-points-elsewhere.md): `IncomingMeta` adds `pointsElsewhereOmitted?:UInt`, and `bindingMatches.pointsElsewhere` carries that count, also on an empty page.*

*Amended by [#1674: completeness per answer, not per document](1674-answer-completeness.md).*

ReferenceHeader is existing file-mode references.data minus modules/externalPackages/
production/tests/unresolved/groups/page.
`ReferenceMeta={out:ReferenceHeader|null,in:ReferenceHeader|null,users:ReferenceHeader|null}`.
*Amended by [#1688: file-level references report their own completeness](1688-reference-completeness.md#labels).*
CheckHeader is rules_check.data minus instances/testOnly/unassigned/externalPackages/
semanticBases/rulesFile/page.
`RulesMeta={rulesFile:existing descriptor|null,check:CheckHeader|null,semanticBases:SemanticBasisEntry[]}`.
EndpointHeader is endpoints.data minus endpoints/page.
`EndpointMeta={query:EndpointHeader,target:(Endpoint minus callSites)|null}`.
`SourceMeta={document:DocumentKey,contentHash:Hash|null,startLine:UInt|null,endLine:UInt|null,totalLines:UInt}`.
An included empty file has hash/non-null, bounds null, total0; excluded source has
hash/bounds null and total0, without decoding it.

Required non-null families: D-symbol native; D-file/directory/members native+rules
(descriptor-only, check null); D-handler endpoints+native iff native declaration;
C-in/out native with exactly incoming/outgoing; C-handler native outgoing+endpoints;
C-endpoint endpoints only; F-* references out/in; R-file/files/symbol rules;
R-members rules+references.users; R-endpoint rules+endpoints; E-* endpoints;
S-* source. Every other family is present null. Endpoint target is non-null only for
D-handler/C-endpoint/C-handler/R-endpoint and preserves original callSiteCount.

Document/proof/basis refs are section-local and rebuilt after every proposed fit.
Retain emitted declaration/call/shown-hint evidence and mandatory call-root proofs only,
with contiguous refs, no unused document rows. Empty calls have documents[] and exactly
four zero bindingMatches counters, including terminal and over-budget pages.
*Amended by [#1638: incoming calls leave out `pointsElsewhere` callers by default](1638-incoming-omits-points-elsewhere.md): `bindingMatches.pointsElsewhere` is the page's `pointsElsewhereOmitted`, so an empty callers page counts it.*
Semantic bases and own-document statuses close only emitted evidence/root, not skipped
rows or unshown hints. Declaration provenance retains basis:null, not a call basisRef.
#724 exclusion counts are a separate virtual ranked scan through the first retained caller
after offset+effective-limit or exhaustion; byte fitting never changes them or makes them additive.

Complete scoped relation totals/counters, root/name/whole-scope limitations, full config/
App/policy counts and original nested sample counts are frozen before paging.
Architecture semanticDocumentStatus counts/producers/partialFiles and explicit checkout
unassigned/app counters retain checkout scope (#932), not emitted-row scope.
Per-retained-rule bases, call bindingMatches, native evidence closure and evidence labels
are rebuilt per fit. Preserve inherited omittedEvidence, hints and endpoint sample limits.
Warnings group by code/provenance, identical messages once, distinct messages joined
`; ` in fixed aspect order, retaining enum/provenance order. Status union is language order;
conflicting captured language status is typed corruption. Envelope partial/truncated are
ORs, with reason priority response_bytes, limit, callee_text.

*Amended by [#1903: external callees stay named, and a rule row's `declarationGroups`](1903-explore-homes.md).*

## Source scope

*Proposed amendment [#1744: workspace declaration ignores paths; rules and endpoints select sources](1744-explore-workspace-target.md).*

*Amended by [#1856: a relation that `paths` leave no file to search isn't `complete`](1856-references-no-file.md#explore).*

S is native documents matching paths. M is the unfiltered resolved member set.
Resolution, identity, full assignment/configuration, stored roles and destination mappings
are never scoped. An excluded applicable aspect is an empty total-zero section, not absence.

*Proposed amendment [#1744: metrics selects complete M∩S document identities](1744-explore-metrics.md#input-and-population).*

*Amended by [#1744: structure groups the outbound relation of M∩S](1744-explore-structure.md#input-and-views).*

*Amended by [#1744: an app target checks S](1744-explore-parity.md#an-app-targets-check-rows).*

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*

| Kind | declaration | callers | callees | references | rules | endpoints | source |
|---|---|---|---|---|---|---|---|
| symbol | doc in S | caller source S | call source S | N/A | governing file in S | either side S | doc in S |
| file | M∩S | N/A | N/A | out M∩S, in S→M | governance/check M∩S | either side S | doc in S |
| directory | M∩S | N/A | N/A | out M∩S, in S→M | governance/check M∩S | either side S | N/A |
| endpoint | actual handler in S | sites S | handler calls S | N/A | resource source S, handler governance in S | either side S | handler in S |
| layer/app | M∩S | N/A | N/A | out M∩S, in S→M | full policy, governance/check M∩S, users S→M | either side S | N/A |

Incoming filters sources before ranking/exclusion/totals, retaining root/name facts.
Outgoing never source-filters targets or hints. Reverse references preserve outside-member
source witnesses and the full destination map; unresolved is outgoing only.
No out-of-scope per-file governance or source decode. Endpoint rows first match the
target, then require handler OR ANY actual client witness in S, retaining the complete
opposite side and original totals/samples. Endpoint callers separately scope actual sites.

## Admission, hints and fit

*Proposed amendment [#1744: metrics admission, paging and rules-edit restart](1744-explore-metrics.md#paging-admission-and-failures).*

*Proposed amendment [#1744: workspace passive inventory, prepared check and fixed-prefix fit](1744-explore-workspace-target.md).*

*Amended by [#1744: structure paging and failures](1744-explore-structure.md#paging-and-failures).*

One evidence admission/head/finish and one configuration capture govern each attempt.
Check expectedBasis before resolution; no historical fallback. Match only an already
owner-published architecture core; never compute/request a core, producer or index.
Release/retry discards the entire attempt. Native-only capture keeps lenient configuration
handling; attempted governance/architecture validation, corruption, cancellation, deadline
and root failures fail the whole call, never a successful partial failed section.

*Amended by [#2083: every MCP read starts the index](2083-every-read-starts-the-index.md): in a checkout without a head, the call starts the checkout, and with it the index.*

Explore outgoing hints keep lexical eligibility/ranking/roles/proof verification, but use
complete finite canonical enumeration, verify rank-first until eight pass, then count
distinct eligible unexamined matches. No optional 1000ms cutoff applies to Explore;
the mandatory deadline still fails the whole call. Standalone hint timing is unchanged.
No elapsed fields enter fixed serialization. Basis/config/admission state, request ID and
catchingUp remain observable inputs.

Materialize every requested applicable relation and total before fitting. Every applicable
descriptor exists on the first response. Each section has an independent cursor; equal
total is empty terminal, past total is range_too_large. Declaration/source/endpoints default20,
calls/sites6, candidates20; reference limit is per-edge site sample default5; rules limit
counts checker instances/testOnly default20, not governance/dependencies/users/support.
Architecture pages target24576 bytes (lone larger row allowed). Source pages retain
complete LF-delimited lines, CRLF and raw UTF-8 guards, ≤200 lines/16384 bytes.

*Amended by [#1852: with `--text-results`, a compact answer stops growing at 9,728 bytes](1852-short-compact-answers.md#the-text-mode-page).*

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*

Fit fixed-order first rows then round-robin, never skip a blocked prefix. A row fitting
alone but not composite leaves a resumable over_budget descriptor; an oversized-alone
required row/closure is typed failure. Fit frozen facts only, rebuilding all retained
closure/counts/status/labels each time, never rereading or timing hints.
Count final JSON-RPC, structuredContent, escaped text summary and LF against65536 bytes;
summary ≤512 UTF-8 bytes. Ordinary architecture continuation alone is not truncated.

*Amended by [#1957: files that use a target, and how many are missing](1957-importing-files-first.md).*

*Amended by [#1684: section offsets page the combined native and reference stream](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*
Unrequested/not-applicable are not failed partial reads.

*Proposed amendment [#1640: compact Explore sections](1640-explore-compact-sections.md) fits both projections under these same bounds.*

The advertised entry follows [#1590](1590-small-output-schemas.md). Its full output schema
(`--full-output-schemas`) is deliberately shallow on success: the outer object is closed,
and `data`'s `resolved`, `candidates`, `sections`, `omitted` and `page` are typed loosely,
with no row schemas. Its failure branch is the shared `Failure` definition, with the
definitions it references. By default the shared envelope rule applies to it; that rule
now also names a top-level `basis` when the full schema has one (no other tool's schema
does, so their envelopes are unchanged). The rows and metadata above are the contract, and
tests check them against the single-purpose tools. The advertised entry, including
annotations, is at most 3,072 UTF-8 bytes and at most a tenth of the default advertised
catalog; with `--full-output-schemas` it is at most 8,192 bytes (6,166 at this writing; the shared `Failure` definition is most of it).

*Amended by [#1684: the full Explore entry is at most 12,288 bytes](1684-explore-full-entry-cap.md).*

While a call waits for the owner's core, a head that moves past its admitted read is
admitted again rather than followed: a call pinned by `expectedBasis` to the old head then
fails `revision_conflict`, and an unpinned call's `building` carries the basis of the head
it was admitted at. This holds until the call's deadline: the final answer reserve shortens
only the wait for the owner, never the re-admission.

A published core whose owner kept no app part (#1562: a failure the owner does not
keep) gets its app part computed at first use from that core, as ordinary reads do, rather
than answering `building` until the deadline.
