# Amendment (#1498): a target pin records the version its binary reports

- **Issue:** [#1498](https://github.com/SquashMerge/trellis/issues/1498)
- **Owner ruling:** none new; this implements the existing per-target pin rule (Decision 0017, Amendment 6) and the recorded-version rule (Amendment 8) for the Linux texts ([#1498](https://github.com/SquashMerge/trellis/issues/1498))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it applies Decision 0017 Amendments 6 and 8 to the Linux targets and adds no new rule.
- **Amends:** [Decision 0017, Amendment 6](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-6-2026-10-31-one-rust-analyzer-pin-per-target), items 1 and 2, and [Amendment 8](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-8-2026-11-15-a-run-records-the-version-its-verified-binary-reports), items 2 and 3

Amendment 6 pinned one rust-analyzer hash per target but kept one version text, the one the
`aarch64-apple-darwin` binary reports. Amendment 8 let a Trellis run on a hash-verified binary
record the text it reported, but every other batch (an owner pickup, an external batch) still
recorded the reference host's text. The Linux binaries of the same release report another text,
and their artifacts carry it in `ToolInfo.version`, so those batches were refused on Linux as
`invalid_artifact: tool binding`.

1. **Shape.** Each `targetPins` entry is `{target, executableHash, version}`. `version` is
   required and non-empty: the text `rust-analyzer --version` prints on that target, without the
   `rust-analyzer ` prefix. The entry's own `version` stays the reference host's text, and the
   `aarch64-apple-darwin` pin equals it. The closed shape check accepts exactly these keys.
2. **Selection.** Trellis selects the host target's pin for the version as for the hash. Every
   descriptor that records the pin's text (Amendment 8, item 3) records the host target's, and
   admission compares it, and the artifact's `ToolInfo.version`, with that target's text. On a
   target with no pin, the reference host's text and hash apply, as before.
3. **Amendment 8 still applies.** A Trellis run on a hash-verified executable records the text
   that binary reported, with no further check of that text against the pin. (For the 1.99.1
   binaries recorded below, the reported text and the target's pin agree; that is an observation,
   not an admission check.)
4. **Values.** The 1.99.1 texts were recorded by running each target's binary on 2026-12-03:
   `rustup run 1.99.1 rust-analyzer --version` on `aarch64-apple-darwin`, and
   `rustup component add rust-analyzer && rust-analyzer --version` in the `rust:1.99.1`
   container on `aarch64-unknown-linux-gnu` and, under emulation, on `x86_64-unknown-linux-gnu`.
   The Linux binaries abbreviate the commit hash to seven characters.

| Target | `version` |
|---|---|
| `aarch64-apple-darwin` | `1.99.1 (58cf8f9c 2026-10-13)` |
| `aarch64-unknown-linux-gnu` | `1.99.1 (58cf8f9 2026-10-13)` |
| `x86_64-unknown-linux-gnu` | `1.99.1 (58cf8f9 2026-10-13)` |

5. **Other producers.** scip-java, scip-typescript and scip-python are pinned by one hash, for
   the same bytes on every target, and report their package version: `0.12.3`, `0.4.0` and
   `0.6.6` on `aarch64-apple-darwin` and in an `aarch64-unknown-linux-gnu` container alike. They
   keep one version and need no `targetPins`.
6. **Re-pins.** The `targetPins` entries a rust-analyzer re-pin updates (Amendment 9, item 1)
   now include `version`, recorded from that target's binary.
