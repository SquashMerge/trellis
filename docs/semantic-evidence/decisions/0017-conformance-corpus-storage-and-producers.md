# Decision 0017: conformance corpus storage and producers

- **Status:** owner-approved 2026-10-23.
- **Scope:** the Stage 1 conformance corpus package ([#9](https://github.com/SquashMerge/trellis/issues/9)): the [#26](https://github.com/SquashMerge/trellis/issues/26) checker's capture rules, and the language corpora [#27](https://github.com/SquashMerge/trellis/issues/27)–[#30](https://github.com/SquashMerge/trellis/issues/30) and their ratification in [#31](https://github.com/SquashMerge/trellis/issues/31). It amends the captured-executable wording of [contract v1](../contract-v1.md) (`Producer.executableHash`, `SemanticBasis.producerHash`). Identifier derivations, record shapes, freshness rules and the production index are unchanged.

> **Summary (not part of the contract).** Sets how Trellis pins semantic producers, records per-target versions in the hardware profile, and checks conformance corpora.
> - Producer binaries stay outside Git; upgrades require updating the hardware profile and re-qualifying each target.
> - Python now uses Pyrefly instead of `scip-python`, and `rust-analyzer` follows `rust-toolchain.toml`.
> - Later amendments changed parts of this page; each rule links to its amendment.
> The rules below win.

**Contents**
- [Decision](#decision)
- [Rationale for decision 2](#rationale-for-decision-2)
- [Mechanics](#mechanics)
- [Amendment 1 (2026-10-23): outcome floors](#amendment-1-2026-10-23-outcome-floors)
- [Amendment 2 (2026-10-23): hardware profile shape check](#amendment-2-2026-10-23-hardware-profile-shape-check)
- [Amendment 3 (2026-10-23): production native captures](#amendment-3-2026-10-23-production-native-captures)
- [Amendment 4 (2026-10-24): production capability reports](#amendment-4-2026-10-24-production-capability-reports)
- [Amendment 5 (2026-10-24): native reference sites and import aliases](#amendment-5-2026-10-24-native-reference-sites-and-import-aliases)
- [Amendment 6 (2026-10-31): one rust-analyzer pin per target](#amendment-6-2026-10-31-one-rust-analyzer-pin-per-target)
- [Amendment 7 (2026-11-07): TypeScript corpus](#amendment-7-2026-11-07-typescript-corpus)
- [Amendment 8 (2026-11-15): a run records the version its verified binary reports](#amendment-8-2026-11-15-a-run-records-the-version-its-verified-binary-reports)
- [Amendment 9 (2026-11-28): rust-analyzer runs on the repository toolchain](#amendment-9-2026-11-28-rust-analyzer-runs-on-the-repository-toolchain)

## Decision

1. **Per-language outcome floors are amended by [Amendment 1](#amendment-1-2026-10-23-outcome-floors).** The corpus floors in the [toolkit README](../../../tools/semantic-contract/README.md) apply to every `profile:"corpus"` fixture. The producer feasibility trial (evidence kept outside the repository, at `trellis-evidence/corpus-trial/README.md`) informed the amendment below. Later floor changes are recorded as further amendments to this decision, not by editing the floors in place.
2. **Producer and toolchain binaries are not stored in fixtures.** A fixture capture of kind `executable` or `toolchain` may be attested by the reference hardware profile instead of stored bytes. Captured producer output, meaning SCIP indexes and semantic captures, stays checked in, as do the small config and dependency captures.
3. **The JavaScript corpus deferral is partly lifted.** A JavaScript corpus ([#28](https://github.com/SquashMerge/trellis/issues/28)) may start as `profile:"draft"` with source, native captures and annotations only. Semantic captures and outcome answers wait for [#87](https://github.com/SquashMerge/trellis/issues/87)–[#90](https://github.com/SquashMerge/trellis/issues/90) and [#62](https://github.com/SquashMerge/trellis/issues/62).
4. **The conformance corpus stays source-controlled, as ratified.** Pinned upstream repositories, downloaded at test time and cached by hash, belong to the `cohorts-v1.json` `realProjects` qualification and scale harness. That harness runs outside `./tools/verify`. Such downloads never become conformance fixtures.
5. **rust-analyzer is pinned on its own toolchain.** It runs as `rustup run 1.98.1 rust-analyzer`, independent of the repository's `rust-toolchain.toml`. A rust-analyzer upgrade, like any producer upgrade, is a deliberate re-pin: update the hardware profile entry and re-capture the affected fixtures. [Amendment 9](#amendment-9-2026-11-28-rust-analyzer-runs-on-the-repository-toolchain) replaces this independence: rust-analyzer runs on the `rust-toolchain.toml` toolchain.

   *Amended by [#1417: a pin records its qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1417-delta-mode-pin.md).*

   *Amended by [#1558: a compiled-in driver's delta mode is qualified per target](../../amendments/0017-conformance-corpus-storage-and-producers/1558-delta-mode-per-target.md).*

   *Amended by [#1575: scip-typescript's resident driver emits in full on an unqualified target](../../amendments/0017-conformance-corpus-storage-and-producers/1575-typescript-full-on-unqualified-targets.md).*

   *Amended by [#1419: rust-analyzer's qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md).*

   *Amended by [#1508: Pyrefly's qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1508-pyrefly-delta-mode-pin.md).*

   *Amended by [#1545: the delta harness compares relationships](../../amendments/0017-conformance-corpus-storage-and-producers/1545-harness-relationships.md).*

   *Amended by [#1690: the harness checks the expansion sidecar](../../amendments/0017-conformance-corpus-storage-and-producers/1690-harness-expansions.md).*

   *Amended by [#1510: scip-java 0.14.2, its release launcher and its JDK](../../amendments/0017-conformance-corpus-storage-and-producers/1510-scip-java-0-14-2.md).*

   *Amended by [#1547: scip-java's qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1547-java-delta-mode-pin.md).*

   *Amended by [#1528: trusted scip-java runs in the real checkout](../../amendments/local-topology/1528-trusted-java-in-checkout.md).*

## Rationale for decision 2

scip-java alone is 128 MB. Under the [T00 threat model](../../local-topology.md#t00--threat-model) nobody tampers with the repository from inside the user's account, so storing producer bytes adds clone and review cost without adding safety. The [reference hardware profile](../hardware/mac-mini-m5-pro-v1.json) already pins each semantic producer by version and artifact digest. It now also records each producer's contract-form `executableHash`.

## Mechanics

- **Profile digest.** `semanticProducers[].executableHash` uses the contract's empty-prefix rule: the lowercase-hex SHA-256 of the exact executable bytes, with no domain. For a single-file producer (scip-java's standalone launcher, rust-analyzer), the executable is the installed file, whose plain SHA-256 equals the recorded `artifactDigest`. For an npm-distributed producer (scip-typescript, scip-python), the executable bytes are the registry tarball whose `sha512-` integrity is the recorded `artifactDigest`.

  *Amended by [#1506: Pyrefly replaces scip-python as the Python producer](../../amendments/0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md).*
- **Pinned capture.** A capture row carries exactly one of `file` (stored bytes) or `pinned`, in the form `"<profile path relative to the repository>#<entry name>"`. Only kinds `executable` and `toolchain` may be pinned. The profile must lie under `docs/semantic-evidence/hardware/`. An executable pin names a `semanticProducers[].name` and matches its `executableHash`. A toolchain pin names a `toolchains[].name` and matches its `toolchainHash`.
- **Checking.** The checker loads the named profile entry and requires its recorded digest to equal the capture's `hash`. It reads no producer bytes. These failures reject the fixture with the existing identity codes: a missing profile, a missing entry, a digest mismatch, or a pin outside the hardware directory. A verified pinned capture satisfies the captured-executable and captured-toolchain checks exactly as a stored one does.
- **Toolchain entries.** The profile records no toolchain digests yet. Each corpus PR that pins a toolchain adds its `toolchains[]` entry.

Example and existing fixtures that store their bytes are unaffected.

## Amendment 1 (2026-10-23): outcome floors

- **Status:** owner-approved 2026-10-23.
- **Evidence:** the Stage 1 producer feasibility trial, `trellis-evidence/corpus-trial/README.md` (kept outside the repository). It ran scip-typescript 0.4.0, scip-python 0.6.6, scip-java 0.12.3 and rust-analyzer 1.98.1, digest-verified, on small snippet projects and classified their raw SCIP output by hand.

1. **ambiguous.** The floor stays 20 for JavaScript and becomes 0 for Python, Java and Rust. Java and Rust resolve overloads statically, and scip-python always picks one target. Reaching 20 would need fabricated or deliberately invalid code. scip-python reports a genuinely ambiguous call as a single resolved target. That is a precision risk, handled in Stage 9 ([#15](https://github.com/SquashMerge/trellis/issues/15)) and the Python corpus ([#30](https://github.com/SquashMerge/trellis/issues/30)), not by a floor.
2. **unresolved.** In a document whose semantic coverage is `complete`, a measured call or reference with no producer occurrence at its exact join counts as an `unresolved` outcome. SCIP has no positive "unresolved" record, so this is how the outcome is authored and counted: a `callBinding` or `reference` fact with `resolution:"unresolved"`, a null declared target and no candidates, on that exact join. The checker rejects an `unresolved` disposition whose producer tuple is not `complete`. The floor stays 20 in all four languages.
3. **Rust type relationships.** The floor becomes 0 for Rust. rust-analyzer emits no relationship records, and parsing impl information out of symbol names is not evidence. Stage 8 ([#14](https://github.com/SquashMerge/trellis/issues/14)) may add Rust relationships later.
4. **unsupported.** It is no longer 20 per-anchor outcomes. It is a native-capability requirement: each language's corpus has at least one document that declares a native measurement family unavailable and carries producer facts in that document. `unsupported` is a per-document native property, so 20 anchors from one file would be padding by construction. The producer facts need not join in the unavailable family, and no per-anchor `unsupported` assertion is required. The checker counts `unsupported` by distinct document and revision, with a floor of one.
5. **alias.** A reference at the alias name that resolves to the original declaration counts toward the alias role. It is authored at the measured alias name with roles `definition` and `alias` and the original declaration as its target. Python alias is not applicable to the floor, because `from m import a as b` gives no exact alias anchor. Java alias stays exempt, as in contract v1.
6. **Position encoding.** Each fixture pins its producer's position encoding in `producers[].positionEncoding`, because SCIP indexes leave it unset. The trial observed UTF-16 code units for scip-typescript, scip-python and scip-java (`utf16`), and UTF-8 bytes for rust-analyzer (`utf8`). The checker already rejects a semantic anchor whose encoding differs from its producer's.

   *Amended by [#1506: Pyrefly replaces scip-python as the Python producer](../../amendments/0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md).*

Everything else is unchanged: resolved, proven-external, callable-value negatives, the other reference roles, measured calls, scenarios, and type relationships for Java, JavaScript and Python.

| Floor | JavaScript | Java | Python | Rust |
|---|---:|---:|---:|---:|
| ambiguous outcomes | 20 | 0 | 0 | 0 |
| unresolved outcomes | 20 | 20 | 20 | 20 |
| type relationships | 20 | 20 | 20 | 0 |
| unsupported documents | 1 | 1 | 1 | 1 |
| alias role required | yes | no | no | yes |

The [toolkit README](../../../tools/semantic-contract/README.md) lists the complete floors, and `tools/semantic-contract/counts.mjs` holds them as per-language data.

## Amendment 2 (2026-10-23): hardware profile shape check

- **Status:** owner-approved 2026-10-23.
- **Amends:** [#25](https://github.com/SquashMerge/trellis/issues/25)'s closed v1 hardware schema in `check-policy.mjs`, for values only.

Decision 2 made the [reference hardware profile](../hardware/mac-mini-m5-pro-v1.json) the attestation source for pinned executable and toolchain captures. It is a measured record that changes on every producer or toolchain re-pin. While `check-policy.mjs` held a literal copy of it, every re-pin had to edit both files.

`check-policy.mjs` now checks the hardware profile's closed shape, not its values:

- the exact key set at every level, with no unknown or missing fields (`toolchains[]` is optional until a corpus pins a toolchain);
- types: integers for counts, booleans and strings;
- formats: non-empty version and name strings, `YYYY-MM-DD` dates, `artifactDigest` as `sha256:<64 lowercase hex>` or an npm `sha512-<base64>` integrity, and `executableHash` and `toolchainHash` as 64 lowercase hex;
- unique `semanticProducers[].name` and `toolchains[].name`;
- the profile's structural invariants: `version` is 1, `qualification` makes no benchmark claim (`benchmarkEvidence: null`, `passingBenchmarkClaim: false`), `profileId` equals the file name and the policy's `referenceHost.profileId`, `intended` matches the policy's reference-host location and paid-cloud flag, and `cpuCoreGroups` sums to `cpuCores`.

A re-pin edits only the profile. The policy and cohort files are ratified Stage 1 text and stay value-frozen.

*Amended by [#1417: a pin records its qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1417-delta-mode-pin.md): the closed shape accepts an optional `deltaMode`.*

*Amended by [#1558: a compiled-in driver's delta mode is qualified per target](../../amendments/0017-conformance-corpus-storage-and-producers/1558-delta-mode-per-target.md): scip-typescript's `deltaMode` names its driver hash per target.*

*Amended by [#1419: rust-analyzer's qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md): rust-analyzer's `deltaMode` names a driver hash per target.*

*Amended by [#1508: Pyrefly's qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1508-pyrefly-delta-mode-pin.md): Pyrefly's `deltaMode` names a driver hash per target.*

*Amended by [#1547: scip-java's qualified delta mode](../../amendments/0017-conformance-corpus-storage-and-producers/1547-java-delta-mode-pin.md): scip-java's `deltaMode` names its driver and the pinned launcher.*

## Amendment 3 (2026-10-23): production native captures

- **Status:** owner-approved 2026-10-23.
- **Context:** [#95](https://github.com/SquashMerge/trellis/issues/95) ([#277](https://github.com/SquashMerge/trellis/pull/277)) admitted the production native extractor, `trellis.native.syntax@native-v8`, to the toolkit through a test-support capture command. Its proposals for pinning and for the unsupported floor were ruled on as follows.

1. **Pinning.** A production native capture's `executable` row pins the compiled `TRELLIS_EXTRACTOR_HASH` ([Decision 0005](0005-same-generation-producer-drift.md) R-2) of the pinned test-support capture build, not the SHA-256 of a release binary's bytes. In test-support builds that hash also covers the capture adapter (`src/native_capture.rs`), so an adapter change changes the pin while release extractor hashes stay unchanged. The pin uses decision 2's existing hardware-profile lookup. A `semanticProducers[]` entry, clearly labelled as a test-support capture build, records the producer ID and version, the extractor hash as `executableHash` and as `artifactDigest` (`sha256:<hash>`), and the source commit, pinned Rust toolchain and `test-support` feature in its install text. The checker compares the recorded digest and never rebuilds or runs the producer. A changed hash requires a re-pin and recapture. A changed measurement contract still requires a new native version. The hash enters neither `occ:v2` nor extraction context.
2. **Reference rows.** native-v8 emits no reference candidates (`references: []`), so the 40-reference, callable-value-negative and imports/aliases floors cannot be met from production native captures. The floors are unchanged. native-v9 ([#279](https://github.com/SquashMerge/trellis/issues/279)) adds a production native reference family. Until then, no reference rows are fabricated, and no fixture that depends on them can be `profile:"corpus"`.
3. **Unsupported documents.** Amendment 1's unsupported floor is met only by explicit per-family unavailability reports from the production extractor, added in native-v9 ([#279](https://github.com/SquashMerge/trellis/issues/279)). A whole-document `partial` coverage state is not such a report, and no working family is disabled to meet a count. The floor stays 1 for JavaScript (for example tagged templates) and Rust (for example opaque macro and attribute token trees). For Java and Python it is 0, not applicable, until a genuine construct is identified; a further amendment restores it then.

| Floor | JavaScript | Java | Python | Rust |
|---|---:|---:|---:|---:|
| unsupported documents | 1 | 0 | 0 | 1 |

Amendment 1's other floors are unchanged.

## Amendment 4 (2026-10-24): production capability reports

- **Status:** ratified by the owner, 2026-10-24.
- **Amends:** Amendment 3's production report/count wording and its illustrative JavaScript construct, together with [contract v1's capability rules](../contract-v1.md#279-amendment-production-measurement-capabilities). The owner ruling below defers JavaScript's unsupported floor to zero.

1. **Report authority.** Production native captures carry document/revision-scoped reports from the production extractor, with exactly the four families `declarationName`, `callee`, `invocation` and `reference`. Entries are `{kind,available,diagnostic,gaps}`; each gap is `{range,diagnostic}`. The range is the actual nonempty parser-measured UTF-8 span of an opaque construct; the nonempty diagnostic identifies that construct and missing convention. An enabled family has null family diagnostic and may have gaps; an unavailable family has a concrete family diagnostic and no candidates or gaps. Native-v9 enables all four conventions. Missing reports reject production captures. Authored intents may mirror, never override, production reports. Publication, reuse, retained reconstruction and capture preserve the same reports.
2. **Containment and valid evidence.** After full tuple and coordinate validation, an enabled-family anchor is unsupported only when wholly contained in a same-family gap and without a compatible candidate. It has no candidate IDs and retains the concrete gap diagnostic. A same-family candidate wholly contained in a claimed gap rejects the artifact as contradictory. Boundary overlap or crossing alone is not unsupported; an unmatched anchor outside a gap remains unmatched. Valid measured anchors beside or enclosing a gap survive, as do their supported/observed roles. Native selected coverage is partial when a gap affects requested evidence, without changing independently authenticated semantic completeness or its unresolved-inference rule.
3. **Distinct-document count.** Count one distinct `(DocumentKey,revisionId)` only when its captured production report has a genuine family gap (or a genuinely unavailable whole convention) **and** that tuple carries at least one authenticated captured semantic producer fact. Any semantic fact kind except coverage/provenance bookkeeping qualifies; it need not lie in the gap or join in its family. Additional gaps, families, facts or unsupported anchors in the tuple add nothing. Authored false flags, asserted unsupported joins, parser recovery and native partial coverage alone count zero. Normalization and checking independently derive joins and counts from captured reports and facts, never from generated rows.
4. **No manufactured JavaScript gap; floor deferred.** Amendment 3's tagged-template example is not evidence of a missing convention: tagged templates were already measured in native-v8. Keep working measurements and test simple, member, compound and nested tagged templates and substitutions before proposing a gap. Report only genuine skipped syntax and affected families. By the owner ruling on #299, JavaScript's unsupported-document floor is **0**, like Java and Python, until a genuine construct is identified and a further amendment restores it. Rust stays at **1**. Do not disable a working family or remove valid tagged-template measurements to satisfy the floor.

The unsupported floors are JavaScript **0**, Rust **1**, Java **0**, Python **0**. This explicit owner ruling supersedes Amendment 3's JavaScript floor.

## Amendment 5 (2026-10-24): native reference sites and import aliases

- **Status:** ratified by the owner, 2026-10-24.
- **Amends:** Amendment 3's native-v9 reference-family follow-up, together with [contract v1's identifier-site rules](../contract-v1.md#279-amendment-native-identifier-site-candidates). No corpus floor changes.

Native-v9 measures parser-proved identifier-site candidates, not semantic roles or targets. The complete per-document/owner inventory receives `occ:v2` reference IDs and ordinals before producer joins; semantic subsets retain those identities. Declaration-name candidates use the measured declaration's lexical parent (or itself without a parent), while other candidates retain the existing executable-container ownership. Initializer calls and ordinary uses do not move into variable/parameter declaration ownership.

The alias declarations are deliberately narrow: JavaScript identifier-to-identifier renamed import specifiers and Rust use-as leaves, including grouped use trees. Their name/nameRange is the local alias, range is the import-specifier / use-as clause, and parent is the existing lexical declaration/module. Keep both identifier candidates and infer no semantic alias/definition role or original target. Other binding forms gain no guessed declaration-name anchors. Python alias candidates do not create an exact alias declaration anchor or lift its existing corpus exemption.

Amendment 1's alias floor remains required for JavaScript and Rust, exempt for Java and Python. A counted alias still needs an authenticated semantic reference at the exact measured alias name, roles `definition` and `alias`, and the original declaration as target. The 40-reference and callable-value-negative floors remain unchanged; no fabricated facts or native roles fill them.

**Floor certification deferred (owner ruling, 2026-10-24).** #299 does not certify the per-language 40-reference, 20-callable-value-negative or four imports/aliases scenario floors. Real SCIP facts must first be joined to native-v9 candidates in #88/#89; certification belongs to corpus issues #27–#30 afterward. These required totals are unchanged. [Owner ruling](https://github.com/SquashMerge/trellis/pull/299#issuecomment-6385469679).

## Amendment 6 (2026-10-31): one rust-analyzer pin per target

- **Status:** owner ruling, 2026-10-31, [#548](https://github.com/SquashMerge/trellis/issues/548).
- **Amends:** decision item 5, and Amendment 2's closed hardware profile shape.

Item 5 pinned one rust-analyzer hash, the `aarch64-apple-darwin` binary, so `trellis producer status`, `plan` and `run` refused a correct 1.98.1 install on the Linux targets 0.1 ships for.

1. **Per-target pins.** rust-analyzer is pinned by one hash for each of `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`. They are recorded in `targetPins` on its `semanticProducers[]` entry, an optional list of `{target, executableHash}` with unique targets. The entry's `executableHash` stays the reference host's value, and the `aarch64-apple-darwin` pin equals it. Fixture pins and the toolkit keep reading `executableHash`.

   *Amended by [#1506: Pyrefly replaces scip-python as the Python producer](../../amendments/0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md).*
2. **Selection.** Trellis selects the pin of the host's target. The strict hash check is unchanged. A target with no pin is refused as `producer_unavailable: no rust-analyzer pin for target <target>`. The descriptor of a run records the selected hash, so `Producer.executableHash` names the bytes that ran. `trellis producer pickup` still checks the artifact's tool name and version, not a binary; on a target with no pin it records the reference host's value. Admission accepts only the host target's hash, or that reference value on a target with no pin, so a descriptor written on another target is refused with `producer profile pin`.

   *Amended by [#1498: a target pin records the version its binary reports](../../amendments/0017-conformance-corpus-storage-and-producers/1498-per-target-version.md).*
3. **Source of the hashes.** Each hash is the SHA-256 of `rust-analyzer-preview/bin/rust-analyzer` in the official `rust-analyzer-1.98.1-<target>.tar.xz` component from `static.rust-lang.org`, the file `rustup component add rust-analyzer` installs. Each tarball was checked against its published `.sha256` and the `xz_hash` of `channel-rust-1.98.1.toml`. The `aarch64-apple-darwin` result equals the existing pin and the binary of a rustup-installed toolchain. The Linux hashes come from the distribution only: those binaries were not run, and no Linux host has exercised the pins.

| Target | `rust-analyzer` binary SHA-256 | Component `.tar.xz` SHA-256 |
|---|---|---|
| `aarch64-apple-darwin` | `78082ea1a96a008751767bd35f43738b5d4565cbef06ee5b31ad742a316133b5` | `e79c1c2f2cef01e3f6044e9e9e46b9963ac7c664f681d935ef900fb33828af9a` |
| `x86_64-unknown-linux-gnu` | `25da0296e9aa8e538e6ee36675f48b0cd3896c5d1764a3a71a0e2438757f5640` | `19beefa939b986be0086a36a24c540801ce849ee74f39ee933b60f947b0d4431` |
| `aarch64-unknown-linux-gnu` | `a0c3f11a153e5d5f12a6de6ceabd2def60c2793293e901a4a045946050456e2f` | `a0fd960a9ab36193ae9ba4310e5f780f6ca38fa86160fae739be4ac541b6d10c` |

A rust-analyzer re-pin now records every target. `scip-java`'s launcher hash stays a known limitation, to verify during the release candidate.

*Amended by [#1510: scip-java 0.14.2, its release launcher and its JDK](../../amendments/0017-conformance-corpus-storage-and-producers/1510-scip-java-0-14-2.md): scip-java is pinned to upstream's reproducible release launcher.*

## Amendment 7 (2026-11-07): TypeScript corpus

- **Status:** owner-ratified 2026-11-07 (#683; [Decision 0020](0020-typescript-language.md)).

1. A TypeScript corpus may start as `profile:"draft"` with source, production native captures and annotations, as decision 3 allows for JavaScript. Semantic captures and outcome answers wait for corpus certification.
2. TypeScript floors equal JavaScript's: ambiguous 20, unresolved 20, type relationships 20, unsupported documents 0, alias role required.

## Amendment 8 (2026-11-15): a run records the version its verified binary reports

- **Status:** ratified by the owner, 2026-11-15 ([#1126](https://github.com/SquashMerge/trellis/issues/1126)).
- **Amends:** Amendment 6, item 2.

Amendment 6 pinned one rust-analyzer hash for each target but kept one version text, the one the `aarch64-apple-darwin` binary reports. A binary pinned for another target can report a different text for the same release, and the artifact it writes carries that text in `ToolInfo.version`. Its hash verified, and its batch was then refused as `invalid_artifact: tool binding`.

1. **Recorded version.** When Trellis runs a producer whose executable it verified against the pinned hash (`producerExecutable` is observed: rust-analyzer and scip-java), the descriptor's `producer.version` is the `ToolInfo.version` of the artifact that executable wrote, or the pin's `version` when the artifact carries none. The descriptor and the artifact agree by construction.

   *Amended by [#1506: Pyrefly replaces scip-python as the Python producer](../../amendments/0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md).*
2. **The pin is unchanged.** The executable hash stays the qualification gate, and the profile's shape and values do not change. The entry's `version` stays the reference host's capture: it names the toolchain to run, and it is the version of every batch item 1 does not cover.
3. **Admission.** For a descriptor of item 1, every `producer` field except `version` must equal the pin exactly, the hash being the host target's; `version` must be non-empty. Every other descriptor (an external batch, an owner pickup, a run verified another way) must still equal the pin in every field. The artifact check of tool name and version against the descriptor is unchanged for every batch.

   *Amended by [#1498: a target pin records the version its binary reports](../../amendments/0017-conformance-corpus-storage-and-producers/1498-per-target-version.md).*
4. **Reference host.** On `aarch64-apple-darwin` the binary reports the pin's text, so a run writes the same descriptor as before.

## Amendment 9 (2026-11-28): rust-analyzer runs on the repository toolchain

- **Status:** owner-approved 2026-11-28 ([#1399](https://github.com/SquashMerge/trellis/issues/1399)).
- **Amends:** decision item 5, which pinned rust-analyzer independently of `rust-toolchain.toml`.

Item 5 ran rust-analyzer as `rustup run 1.98.1 rust-analyzer` while `rust-toolchain.toml` was at 1.99.1. Every environment that runs the rules ratchet or a semantic Rust import then needed a second Rust toolchain only for the producer.

1. **Coupling.** rust-analyzer runs on the toolchain named by `rust-toolchain.toml`'s `channel`: it is that toolchain's `rust-analyzer` component, run as `rustup run <channel> rust-analyzer`. Every change that bumps the toolchain re-pins rust-analyzer in the same change: the version, `executableHash`, `artifactDigest` and every `targetPins` entry of its `semanticProducers[]` entry, by Amendment 6's method. A test fails when the toolchain of the pinned version differs from `rust-toolchain.toml`'s channel. Like any producer upgrade, the re-pin makes the existing rust-analyzer evidence stale once, and it is re-imported.
2. **Re-pin to 1.99.1.** The pinned version text is `1.99.1 (58cf8f9c 2026-10-13)`, what `rustup run 1.99.1 rust-analyzer --version` reports on `aarch64-apple-darwin`. Each hash is the SHA-256 of `rust-analyzer-preview/bin/rust-analyzer` in the official `rust-analyzer-1.99.1-<target>.tar.xz` component from `static.rust-lang.org` (`dist/2026-10-15`). Each tarball was checked against its published `.sha256` and the `xz_hash` of `channel-rust-1.99.1.toml`. The `aarch64-apple-darwin` result equals the binary of a rustup-installed 1.99.1 toolchain. As in Amendment 6, the Linux hashes come from the distribution only: those binaries were not run.

| Target | `rust-analyzer` binary SHA-256 | Component `.tar.xz` SHA-256 |
|---|---|---|
| `aarch64-apple-darwin` | `c49b740c47bab39f8bb088737d5b53816909f503fd1dfecc3d4ebc6d815e9abf` | `c1ee8a54e685e13414e53fc46029d46db12613bc45c081f1a49020f1674ad6b4` |
| `x86_64-unknown-linux-gnu` | `e800226d398f8f8f501319b887bf04da8e14da877a2df382dc1bf6e4748b9839` | `5f2613d62003fc8cbe788d4ae409359c91c241ba248adbefe032df8bb77357bf` |
| `aarch64-unknown-linux-gnu` | `8b04261f15b2967c5bd1b3060e1ddc39c6e29c5f45ae7b389b05e4c0237aa446` | `b626351402eb9ea16af2ebc2b2cd02ec6f6ca6f0c18fa74b41243eb42996e2b1` |

3. **Fixtures.** No committed conformance corpus is captured with rust-analyzer, so nothing is re-captured. The five rust-analyzer SCIP test inputs under `tests/fixtures/scip-rust-analyzer*` were captured with 1.98.1; 1.99.1 writes byte-identical document units for each of their workspaces, so they stay as they are.
