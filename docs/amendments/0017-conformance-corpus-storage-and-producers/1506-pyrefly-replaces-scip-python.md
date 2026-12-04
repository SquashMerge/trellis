# Amendment (#1506): Pyrefly replaces scip-python as the Python producer

- **Issue:** [#1506](https://github.com/SquashMerge/trellis/issues/1506)
- **Owner ruling:** replace scip-python with Pyrefly's native SCIP output, in full batches, if the comparison holds (owner decision, 2026-12-03, recorded on [#1506](https://github.com/SquashMerge/trellis/issues/1506))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 decision to replace scip-python with Pyrefly and the 2026-12-04 decision (A) on the large-project comparison, with the module-root and identity rules confirmed in review.
- **Amends:** [Decision 0017, Mechanics](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#mechanics), [Amendment 1](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-1-2026-10-23-outcome-floors) item 6, [Amendment 6](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-6-2026-10-31-one-rust-analyzer-pin-per-target) and [Amendment 8](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-8-2026-11-15-a-run-records-the-version-its-verified-binary-reports) item 1; [contract v1, Generated batches](../../semantic-evidence/contract-v1.md#generated-batches-21-amendment-owner-ruling-2026-10-30-21) and [per-document invalid ranges](../../semantic-evidence/contract-v1.md#per-document-invalid-range-652)

1. **The producer.** `pyrefly` (Meta's Pyrefly, MIT) is the pinned Python producer. It runs as
   `pyrefly check --report-scip <out>` in the run's worktree. The pin is **1.6.0-dev.2**, a
   prerelease: 1.5.2, the latest release, panics on a 1,100-file private project
   (`Exports of hypothesis.core changed in a transaction that does not track dependencies`),
   and 1.6.0-dev.2 fixes it. A re-pin to a release that includes the fix follows item 5.
2. **Identity.** Pyrefly is one native executable, pinned like rust-analyzer: `executableHash`
   is the SHA-256 of the executable and equals `artifactDigest`, and `targetPins` records each
   target's hash and version text (Amendment 6, as amended by #1498). Each hash is that of the
   `pyrefly` member of the official GitHub release archive `pyrefly-<asset>.tar.gz` of tag
   `1.6.0-dev.2` (`pyrefly-org/pyrefly`); the archives' SHA-256 equal the digests GitHub
   publishes for them. The `macos-arm64` binary is byte-identical to the one in the PyPI wheel
   `pyrefly-1.6.0.dev2-py3-none-macosx_11_0_arm64.whl`. Every binary was run, the Linux ones in
   `debian:bookworm-slim` containers (`linux/arm64`, and `linux/amd64` under emulation), and
   each reports `pyrefly 1.6.0-dev.2`, so each target's version text is `1.6.0-dev.2`, which is
   also its artifacts' `ToolInfo.version`.

   | Target | Asset | `pyrefly` SHA-256 | Archive SHA-256 |
   |---|---|---|---|
   | `aarch64-apple-darwin` | `macos-arm64` | `baf21ab611c4789657726cb76219afa9ed86bef0592691142957b792d90cf97d` | `9c235b4fe39414bc8a568926a8d6151d6f9c2b9ac928caaea8ebf653d12d10f4` |
   | `aarch64-unknown-linux-gnu` | `linux-arm64` | `7b8c8fdecb7ffc7bfeffa4b20ecdea00721fb85277f0c84062795c8f8951ad1e` | `cdfc96bbd2668a1cbd165e7c73f31b68d7ec3fdae9504a453b6beb8032f54ea9` |
   | `x86_64-unknown-linux-gnu` | `linux-x86_64` | `3c25a9e09291c322886a56e62669c252f2c43f6ac3ecc2e8cc1cd7c6c6801e8c` | `06efe88dc48918a028e0f4810397f0d9107f039c603a9db0472b38d0b6f539db` |

3. **Install.** The row's `installMethod` is the release URL with `{asset}` for the host
   target's asset. `trellis producer install pyrefly` fetches it with `curl` (https only,
   bounded) into a private directory beside `~/.local/bin`, extracts `pyrefly` with `tar`
   (which needs `gzip` on the PATH; a missing one is `prerequisite_missing`),
   and moves it to `~/.local/bin/pyrefly` only when its SHA-256 is the host target's pin; any
   other bytes install nothing (`install_failed`). Python needs no Node.
4. **What its artifacts carry.** Pyrefly names its SCIP writer `scip-pyrefly` in
   `ToolInfo.name`; admission binds that name to the producer id `pyrefly`, and every other
   producer's to its id, as before. Its symbols keep the `scip-python` scheme and form,
   module markers included, so the Python marker's shape and symbol scheme are unchanged; the
   root a marker is bound to changes, as item 5 says. Each `Document` declares
   `UTF32CodeUnitOffsetFromLineStart`, so the pin's `positionEncoding` is `unicodeScalar`
   (amends Amendment 1 item 6 for Python). It sets no `Import` or `WriteAccess` role and no
   `SymbolInformation.kind`, as scip-python did not either, so the import's Python roles are
   unchanged. It sets no `ReadAccess` role, which scip-python set on every reference and Trellis
   never reads. It sets the `Test` role, which admission accepts and the import does not read.
   Index-level `external_symbols`, whose hover Pyrefly takes from the earliest use, are
   validated and discarded as for every producer (Decision 0002).
5. **Module roots and names.** Pyrefly names a module by its path below an import root, so
   the Python marker rule binds a marker to a verified root, not to the checkout alone: a
   document's marker must name its path below the longest source root the captured root
   `pyproject.toml` declares that contains it (uv workspace `members`, setuptools `package-dir`
   `""` and `packages.find.where`, the parent of each hatch wheel `packages` entry, Poetry
   `packages` `from`, and uv's build-backend `module-root`; the same roots the native Python
   references use, #771); else below `src` when the document is an importable package or module
   directly under a top-level `src/` (`src/<identifier>/…` or `src/<identifier>.py`, not
   `src/__init__.py`), the conventional root pyright adds by default (supervisor ruling on
   #1514, 2026-12-04); else below the checkout root; and nothing else. The rule reads only the
   document's path and the captured `pyproject.toml`, so the plan derives the same roots from
   the captured inventory and the same retained file, in either profile, through the same
   function, and passes them to Pyrefly as `--search-path`: the declared roots that hold a
   source, longest first, then `src` when the convention applies, then the checkout root, with
   Pyrefly's own search-path heuristics off, so Pyrefly's names and the rule agree. A source
   below `src` that the convention does not root there is named from the checkout through
   `--module-names` (item 5's names below). A declared root that holds a document wins over
   the convention.

   Pyrefly names a source no import can name `__unknown__`, so such documents share symbols
   and their marker names no document. The plan passes `--module-names` with a generated file:
   a source with a module path component that is not an identifier (and no `.` in it) gets its
   dotted module path, which no importable module can have. Sources whose module paths meet
   (Pyrefly names a dotted basename `pkg/foo.bar.py` as `pkg.foo.bar`, the module of
   `pkg/foo/bar.py`; or a source under a root, `src` included, and one at the top with the same
   path below it)
   would name one module: when exactly one of them, with its `.pyi` stub, is importable, every
   other gets its path-bound identity, `trellis-ambiguous/` and the first 32 hex digits of the
   SHA-256 of its path; otherwise all of them do. A `/` can be in no path component, so no
   import and no name derived from any path can be that identity. Admission accepts it as a
   Python marker only for the document whose path it is derived from, so the document is
   admitted under an identity nothing else has, its symbols are its own, and nothing aliases.
   A source below `src` that the convention roots at the checkout always gets an override,
   since Pyrefly would name it from `src`: its checkout-relative name, or its path-bound
   identity when a component holds a `.` (`src/foo.bar.py`, which Pyrefly would name
   `foo.bar`).
   (Excluding such documents instead would leave a source with no claims, and the import then
   asserts no external target for any document of the language: on a 1,100-file project, eight
   colliding test files would have turned every external Python use into an unresolved one.)
6. **Generation.** A Trellis run observes `producerVersion` and `producerExecutable`, with no
   runtime, as for scip-java and rust-analyzer; Amendment 8's recorded version applies to it.
7. **Exit status.** `pyrefly check` exits 1 after writing its index when the check finds type
   errors. A run that exits 1 is a success only when the index exists and names a document;
   Pyrefly also exits 1 on an error of its own, which leaves no index or only its metadata, and
   that is `producer_failed`. Every other non-zero exit is `producer_failed`, as before.
8. **Accepted gap, since closed.** Before item 5's declared roots, Pyrefly on a 1,100-file
   project admitted more internal and external uses than scip-python and left far fewer
   unresolved, but resolved 2.9% fewer internal calls, because it could not resolve imports of
   an uninstalled uv workspace member; the owner accepted that gap on 2026-12-04, with the
   follow-up in [#1516](https://github.com/SquashMerge/trellis/issues/1516). With the
   workspace members as module roots, the same tree admits 11% more internal calls than
   scip-python (90,707 against 81,745), so the gap no longer occurs there.
9. **scip-python is retired.** Its hardware-profile row, producer id, install command and
   profile rows are removed. Pre-release, nothing is migrated: Python evidence is produced by
   Pyrefly from the next run, and a `producers.toml` table for `scip-python` names an unknown
   producer.
