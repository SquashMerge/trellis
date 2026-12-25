# Semantic-contract corpus tooling (v1)

Offline Node 24 ESM checker and generator for the v1 semantic-evidence conformance corpora, plus Python generators and qualifiers for the combined performance gate. Normal checking needs no install, network, server, or language parser.

The normative specification is [docs/semantic-evidence/contract-v1.md](../../docs/semantic-evidence/contract-v1.md). `schema.mjs` owns every closed record, input, answer, count, and manifest shape, and `formats.mjs` validates them recursively; downstream code must reuse those definitions rather than copy or relax them.

## Commands

Run from the repository root:

| Command | What it does |
| --- | --- |
| `node tools/semantic-contract/test/run.mjs` | Runs shared tests, mutation controls, and all discovered fixtures in isolated temp copies (`npm --prefix tools/semantic-contract test` is its alias). Accepts `--fixtures-root <path>`. |
| `node --test tools/semantic-contract/test/fixture.test.mjs` | Focused fixture-gate test run. |
| `node tools/semantic-contract/cli.mjs generate [--fixture <name>] [--fixtures-root <path>]` | Validates inputs, authored answers, and floors, then publishes immutable bundles under `generated/`. |
| `node tools/semantic-contract/cli.mjs generate --check [--fixture <name>] [--fixtures-root <path>]` | Checks byte-identical regeneration without writing files. |
| `node tools/semantic-contract/cli.mjs check [--fixture <name>] [--fixtures-root <path>]` | Checks published bytes, input hashes, and all invariants without writing files. |
| `node tools/semantic-contract/cli.mjs check-captured-scip --fixture-root <dir> --expected-manifest-hash <sha256>` | Checks a captured SCIP fixture against its expected 64-hex manifest SHA-256. |
| `node tools/semantic-contract/author-helper.mjs hashes [fixture-dir]` | Prints actual source/capture SHA-256 digests, `sourceManifestHash`, and declared vs. actual capture hashes (default `tests/fixtures/semantic-evidence/v1/example`). |
| `node tools/semantic-contract/author-helper.mjs ids [fixture-dir]` | Prints source-checked native declaration/occurrence IDs, ordinals, ancestor keys, and header/sibling-group hashes (default `tests/fixtures/semantic-evidence/v1/example`). |

In `cli.mjs`, `--fixture` defaults to `example` (valid values: `example`, `java`, `rust`, `python`, `javascript`, `typescript`) and `--fixtures-root` defaults to `tests/fixtures/semantic-evidence/v1/`. Any failing fixture exits nonzero with the fixture name, assertion ID, contract error class where applicable, field path, and message; valid published manifests stay intact.

Neither `author-helper.mjs` subcommand reads authored answers, runs a parser/producer, checks coverage, or writes files. Do not redirect their output into `expected/` or `generated/`.

## Authoring a fixture

`FixtureV1.revisions` order defines per-source-set chronology; revision ID spelling does not. Keep `fixture.json` beside the source snapshots, captured native and semantic artifacts, adjacent `*.annotations.json`, `expected/answers.json`, `expected/dispositions.json`, and `expected/anchors.json`. Confine all relative paths inside the fixture root.

Key invariants enforced across authored files:

- **Separate captured and comparison producers:** `comparison` pins one admitted snapshot and lists requested producers separately from captured producers. A missing requested producer never falls back to a captured version.
- **Explicit witnesses and IDs:** Native rows carry source positions, required nullable `nativeId` diagnostics, and per-leaf source witnesses. A non-null call spelling with null callee range needs a separate spelling witness, not an invented range. Native IDs never determine generated IDs or joins, though editing raw native captures changes `inputHash`.
- **Relationships and non-exact references:** Type relationships require `kind:"typeRelationship"` and `relationshipKind:"extends"|"implements"|"overrides"`, an internal source and target, and independent provenance. Non-exact reference facts become corpus-only `referenceJoinDiagnostics` and never create `Reference` occurrences, roles, or bindings.
- **Independent expected answers:** Annotation identity refs use `{ref:"..."}` in declared identity slots; answer record refs use `{recordRef:"..."}` in declared record slots. Authors write attempted requests (including invalid-limit failures), outcomes, traversal arrays, boundaries, warnings, counts, frontiers, and anchor outcomes independently. A comparison-only `expectedGraph` may compute a reference traversal only to check authored answers and must never write expected files.
- **Graph ordering ([owner-ratified #379 amendment](https://github.com/SquashMerge/trellis/issues/379#issuecomment-6480360842)):** Priority is ancestor-closed (admissible internal, external leaves, other boundaries; ties break by depth, owner identity, then representative source key). `includeExternal` and `includeTests` default to `false`. Groups share one exact internal callee and identical proof/outcome/freshness/filter membership, anchoring only the earliest occurrence. `maxCalls` counts groups while omitted counters and frontiers count measured sites. `filtered` alone marks `partial`, not `truncated`; `responseBytes` discloses single-forward-pass prefix clipping without changing the effective request.

### Field-by-field walkthrough

Create a directory such as `tests/fixtures/semantic-evidence/v1/java/` (use `example/` for shapes only, not facts or answers). `schema.mjs` has the shape of every nested field; the contract has its meaning and enum order:

1. **`fixture.json`:** Set `formatVersion:1`, `profile:"draft"` while building (`"corpus"` in the final change), and `language` (`java`, `rust`, `python`, `javascript`, or `typescript`). List `sourceSets[]` (`id`, `rootId`, `languages`, `dependencies`—no absolute paths), `producers[]` (`id`, `version`, `executableHash`, `kind`, `languages`, `positionEncoding`), chronological `revisions[]` (`id`, `sourceSetId`, sorted `documents[]`, `toolchainHash`, `configHash`, `dependencyHash`), and `comparison`. Pin each semantic producer's observed encoding: `utf16` for `scip-typescript` and `scip-java`, `unicodeScalar` for Pyrefly (Decision 0017, #1506), and `utf8` for `rust-analyzer` (Decision 0017 Amendment 1).
2. **Captures and coverage intents:** List every capture in `captures[]` (`ref`, `kind`: `executable|toolchain|config|dependency|semanticArtifact`, relative `file`, SHA-256 `hash`). An `executable` or `toolchain` entry may use `pinned:"docs/semantic-evidence/hardware/<profile>.json#<name>"` instead of `file` ([Decision 0017](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md)). Declare `nativeArtifact`, `semanticArtifacts[]`, `annotationFiles[]`, `answersFile`, `dispositionsFile`, `anchorCasesFile`, and `coverageIntents[]` (with `requestedRoles[]` in enum order and four `measurementSupport[]` entries: `declarationName`, `callee`, `invocation`, `reference`; gaps use nonempty UTF-8 ranges `{encoding:"utf8",start,end}` plus a diagnostic; an `available` convention has a null diagnostic). Native intents must mirror the captured capability reports exactly. Every captured tuple, including an omitted or failed one, needs its own `coverage` fact.
3. **`nativeArtifact`:** Include `formatVersion:1`, `producerId`, `extractionInputs` (sorted unique non-source capture kinds read by the native producer, or `[]`), `declarations`, `calls`, `controls`, `references`, and `capabilityReports` (one entry per captured document/revision for production captures; synthetic `native@1` captures may use `[]`). Give every row a unique `ref`, nullable `nativeId`, `document`, `revisionId`, `range`, and `witnesses[]` covering every non-null source-derived leaf. Reading or passing a callable value is not a call.
4. **Compute digests and IDs:**

   ```sh
   node tools/semantic-contract/author-helper.mjs hashes tests/fixtures/semantic-evidence/v1/example
   node tools/semantic-contract/author-helper.mjs ids tests/fixtures/semantic-evidence/v1/example
   ```

   Inspect captured bytes before adopting `actualHash`. `ids` validates native positions and witnesses against source and prints `syntaxId`, `headerHash`, `siblingGroupHash`, ordinals, and `occ:v2` occurrence IDs (Decision 0003; undeclared, duplicate, or unauthenticated context components fail closed as `IDENTITY.EXTRACTION_CONTEXT`).
5. **Semantic artifacts and annotations:** Raw `semanticArtifacts[]` hold `{formatVersion:1, producerId, facts[]}` without embedding a self-hashing `SemanticBasis`. Each adjacent `*.annotations.json` holds `{formatVersion:1, document, revisionId, scenarios[], facts[]}` with `coverage`, `provenance`, and source-linked `declarationBinding`, `symbol`, `reference`, `callBinding`, or `typeRelationship` facts. Join via exact `(document, revision, contentHash, kind, range, ownerRef)`—never by spelling or native ID. Distinct conflicting exact targets keep separate proofs and become ambiguous.
6. **Expected files:** Author `expected/dispositions.json` (`assertions[]`, `callableValueNegatives[]`), `expected/anchors.json` (`cases[]` with `continuity` and `expectedResult`), and `expected/answers.json` (`attemptedRequest` and `answer` with explicit limits, boundaries, counts, and warnings). Never carry an old call binding onto a failed or omitted current tuple: emit `binding:null` with `boundaryReason:"missingEvidence"`.
7. **Generate and verify:** Run `cli.mjs generate --fixture <name> --check` against an existing publication, or `cli.mjs generate --fixture <name>` once all checks are authored, then `cli.mjs check --fixture <name>` and `test/run.mjs`.

### Publication rules and fixture profiles

- **Never hand-edit `generated/`.** `generated/manifest.json` is the only publication pointer. Bundles live at `bundles/<bundleHash>/{records,answers,counts}.json` in canonical bytes with no trailing newline, written via temp directory and atomic rename with the manifest renamed last. `inputHash` covers all declared inputs and authored expected files, never generated bytes or timestamps.
- **`example/` script fixtures:** `example/snapshots/{r0,r1,r2}/src/anchors.js` are classic JavaScript scripts (not ES modules) so duplicate sibling function declarations remain valid; tests run `node --check` on each snapshot.
- **Directory-to-profile pairing:** `example/` is the sole `profile:"example"` directory (language `javascript`, exempt from count floors only). Language corpora live directly in `java/`, `rust/`, `python/`, `javascript/`, or `typescript/` with matching `language` and `profile:"draft"` or `profile:"corpus"` (no plugin or registry code needed). A `draft` corpus checks every invariant except count floors and prints `DRAFT`; Stage 1 ratification (#31) requires `profile:"corpus"`. JavaScript and TypeScript are currently `draft` corpora with native captures only (for TypeScript, see Decision 0017 [Amendment 7](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-7-2026-11-07-typescript-corpus)).

### Corpus count floors

Per-language floors live in `counts.mjs` (Decision 0017 [Amendment 1](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-1-2026-10-23-outcome-floors), [Amendment 3](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-3-2026-10-23-production-native-captures), [Amendment 4](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-4-2026-10-24-production-capability-reports), and [Amendment 7](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-7-2026-11-07-typescript-corpus)). Historical #299 did not certify the 40-reference, 20-callable-value-negative, or four imports/aliases floors; certification belongs to corpus issues #27–#30.

Every `profile:"corpus"` fixture requires `32` anchored scenarios (`4` per category), `120` measured calls, `40` references, `20` callable-value negatives, `20` each of `resolved`, `provenExternal`, and `unresolved` outcomes, and every applicable role. Language-specific floors:

| Floor | JavaScript | TypeScript | Java | Python | Rust |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ambiguous outcomes | 20 | 20 | 0 | 0 | 0 |
| Type relationships | 20 | 20 | 20 | 20 | 0 |
| Unsupported documents | 0 | 0 | 0 | 0 | 1 |
| Alias role required | yes | yes | no | no | yes |

- **`unsupported`:** counts document/revision tuples once when a production capability report has a genuine family gap or unavailable convention and the tuple carries at least one authenticated semantic producer fact (including `symbol`, excluding `coverage` and `provenance`). Authored false flags, native partial coverage, and asserted unsupported joins don't count. Rust stays at `1`; the other four languages are `0` until a genuine construct is amended in.
- **`unresolved`:** authored as `callBinding` or `reference` with `resolution:"unresolved"`, `declaredTarget:null`, and no candidates at an exact measured join in a document whose semantic coverage tuple is `complete` (otherwise rejected with `COUNT.DISPOSITION`).
- **`alias`:** satisfied by a reference fact at the measured alias name (`site:"declaration"`, roles `definition` and `alias`) targeting the original declaration. Java and Python are exempt.

The temporary Java corpus uses `this::target` callable reads, imported `java.util` names, an assigned field, a generic type use, recursive calls, `java.util.Objects.requireNonNull`, and deliberately uncompilable `ambiguous(null)` / `unknown()` calls. Its partial native capture measures `120` calls by callee and omits `20` `this.target()` invocations that receive independently authored unsupported-join dispositions.

## Tooling-only fixture policy

Enforced by the checker on fixtures (not extra product rules in `contract-v1.md`):

- **`omitted` vs. `unsupported`:** an unselected requested tuple is `unsupported` when no requested role is both supported and measurable, and `omitted` otherwise (`record-check/coverage.mjs`).
- **Anchor cases:** `currentRevisionId` must equal the comparison revision and the captured document must exist there, or the case fails with `ANCHOR.TUPLE`.
- **Observing tuple required (`COVERAGE.FACT`):** any semantic fact whose tuple is unselected or `failed`, or whose role is missing from `observedRoles`, is rejected even if unused by answers.
- **Call role mapping:** the `call` role is measurable when either `callee` or `invocation` is available.
- **Freshness components:** freshness also compares requested vs. captured `positionEncoding` and `languages` (a mismatch can only demote to `possiblyStale`).
- **Independent re-derivation:** `normalize.mjs` uses `check-freshness.mjs` while `record-check/*` re-derives joins, coverage, and freshness independently; keep them separate.

## Mutation controls

Tests pass `{id, baseline, mutate, expectedAssertion, expectedCode, expectedField}` rows to `test/mutations.mjs` (`schemaFieldControls` derives required-field omission rows from `schema.mjs`). Assertions use tooling prefixes (`FORMAT.*`, `RELATIONSHIP_FORMAT.*`, `CANONICAL.*`, `ID.*`, `COVERAGE.*`, `FRESHNESS.*`, `JOIN.*`, `GRAPH.*`, `WARNING.*`, `COUNT.*`, `PUBLICATION.*`) that are separate from contract error/warning codes. A mutation hitting an unrelated error fails its control. Keep authored expected files separate from checker logic: a green test must never compare the checker with an answer it generated itself.

## Production native capture (`native-capture`)

`native-inventory.mjs` currently admits `trellis.native.syntax@native-v22` with `EXTRACTION_INPUTS = []` for Java, Rust, Python, JavaScript, and TypeScript (older descriptors are rejected, and a Rust test checks exact table parity).

Build once with `test-support` in an isolated target directory:

```sh
cargo build --locked --features test-support --bin trellis
"$CARGO_TARGET_DIR/debug/trellis" native-capture --describe
"$CARGO_TARGET_DIR/debug/trellis" native-capture \
  --fixture /absolute/path/to/fixture/fixture.json \
  --output /absolute/path/to/fresh-native.json
```

`native-capture` is a `test-support`-only authoring command (never an index or daemon operation). It reads fixture manifests and source bytes, runs the production native extractor, and writes a fresh raw `NativeArtifact` JSON file (optional `--source-set` and `--revision` narrow the snapshot). It prints any production `partial` document coverage to stderr; raw `NativeArtifact` carries no coverage field.

- **`--describe`:** prints the compiled producer descriptor, UTF-8 encoding, per-language extraction inventory, and `hashKind:"nativeExtractor"` (`TRELLIS_EXTRACTOR_HASH`, including `src/native_capture.rs` when `test-support` is enabled—never copy a release binary hash onto a `test-support` capture). Decision 0017 [Amendment 3](../../docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-3-2026-10-23-production-native-captures) pins production captures by this hash.
- **What it doesn't do:** it never reads semantic artifacts or expected answers, runs repository code, resolves dependencies, or uses the network. Capturing the same bytes with the same descriptor gives identical output.
- **Reports fail closed:** a missing capability report, or an authored intent that differs from it, is an error. A native family gap makes native coverage `partial`; it does not by itself make complete semantic producer coverage false.
- **Gaps and witnesses:** Production capture enables all four measurement conventions (including in empty files) and reports opaque constructs as narrow per-family gaps. A join is unsupported only if its entire half-open anchor lies inside one reported gap with no matching candidate; same-family candidates wholly inside a gap invalidate the capture. Unwitnessable fields or header/signature mismatches (such as Java varargs) fail capture instead of rewriting values.

## Synthetic SCIP for the combined performance gate (#61)

Generate synthetic SCIP artifacts for a cohort and run the Python tests:

```sh
node tools/synthetic-cohorts/generate.mjs --out /fresh/cohort --size large
python3 tools/semantic-contract/generate-performance-scip.py \
  --cohort /fresh/cohort --size large --out /fresh/scip
python3 -m unittest discover -s tools/semantic-contract/test -p 'test_*.py'
```

`generate-performance-scip.py` verifies `--cohort` against `tools/synthetic-cohorts/manifest-v2.json` and writes `{java,rust,python,javascript}.scip` plus `inventory.json` into a fresh `--out` directory outside the cohort root. Artifacts use `tool_info` `trellis-synthetic-scip` version `1`, UTF-8 positions, no project root, no relationships, a definition + `SymbolInformation` per callable, and at most `2` provable direct calls per body.

It qualifies no real producer. Its producer identity is the generator's source SHA-256 (`identityKind: generatorSource`), pinned in `docs/semantic-evidence/synthetic-profiles/trellis-synthetic-scip-v1.json`. Changing the generator requires regenerating that profile and `docs/semantic-evidence/performance-gate-preparation.json` (`test_profile_pins_generator_source_sha256` catches drift).

`semantic_batch.py` provides `write_batch(out_dir, header, sources, coverage, artifacts, root=...)` (closing pages before exceeding `1,000` rows or `1 MiB`; `out_dir` must be new or empty, and source and coverage rows non-empty), plus shared `canonical`, `source_manifest_hash`, and `DESCRIPTOR_KEYS`.

### Qualifying a combined-gate report

```sh
python3 tools/semantic-contract/qualify-performance.py --report /path/to/report.json
python3 -m unittest discover -s tools/semantic-contract/test -p test_performance_qualification.py
```

`qualify-performance.py` reads thresholds from `docs/semantic-evidence/benchmark-policy-v1.json` and `docs/semantic-evidence/cohorts-v1.json`, computes the `qualification` object (median wall time over `3` repetitions; every sample must satisfy the storage limit and `rss`, the peak physical footprint; steady/peak storage ratios apply to `medium` and `large`, while `small` storage is `notApplicable`), and prints qualified JSON to stdout.

- **Exit codes:** `0` when qualified (`passed`, `failed`, or `notMeasured`), `1` when `unqualified`, `2` on unreadable/malformed report or policy.
- **Status precedence:** `unqualified` > `failed` > `notMeasured` > `passed`. Output always carries `authoritativeAcceptance: false` and `issue11: "open"`.
- **Requirements:** The report must list `small`, `medium`, and `large` once each (missing size -> `notMeasured`; duplicate -> `unqualified`). `passed` requires a full reference-host report with every repetition, denominator, and peak value present (both `denominatorRatified` and `sqlitePeakMethodReviewed` flags are `true` by the [owner ruling of 2026-10-28](https://github.com/SquashMerge/trellis/pull/405#issuecomment-6484495019)). A criterion is `notMeasured` in a smoke report, off the reference host, or with a missing repetition or instrumentation value. A `statusReasons` entry starting with `preflight` yields `unqualified`.
