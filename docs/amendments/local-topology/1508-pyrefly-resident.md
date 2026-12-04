# Amendment (#1508): Pyrefly's resident row runs the released driver

- **Issue:** [#1508](https://github.com/SquashMerge/trellis/issues/1508); spike [#1507](https://github.com/SquashMerge/trellis/issues/1507)
- **Owner ruling:** build the resident Pyrefly delta producer in 0.3, as #1419 did for rust-analyzer, under the #1507 spike's conditions: the three-hunk Pyrefly patch (C1), the confirmed reload triggers with site-packages fingerprinted by the driver (C2), admitted-evidence equality with a full run as the delta bar (C3 a), a full emission from a fresh state (C4), and a cancel that names its request (owner, 2026-12-03; recorded on [#1508](https://github.com/SquashMerge/trellis/issues/1508))
- **Date:** 2026-12-03
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [#64 one-capture admission boundary](../../local-topology.md#64-one-capture-admission-boundary-intermediate-not-a-rebuild-lifecycle)

This also amends the "Approval and trust" rule of [#1420: resident producer servers](1420-resident-producer-servers.md)
and [#1417: a resident run is approved by its batch row's template](1417-resident-template.md),
as [#1419: rust-analyzer's resident row runs the released driver](1419-rust-analyzer-resident.md)
did for rust-analyzer.

Pyrefly (the Python producer since [#1506](../0017-conformance-corpus-storage-and-producers/1506-pyrefly-replaces-scip-python.md))
has a resident row. It runs `trellis-pyrefly-driver`, which Trellis releases per target beside
`trellis`, built from the pinned Pyrefly release's source with a carried three-hunk patch
(`pub mod report`, a public `Transaction::discard_queued_steps`, and last-document-wins in
`ScipWriter::write_document`). The row has the trust profile of the batch row it serves, and a
resident run is approved by the batch row's template under #1417. The driver runs no
interpreter and executes nothing from the checkout. The driver and its SHA-256 are a
`generation.runtime` entry (`trellis-pyrefly-driver`), not part of `templateSha256`, so a
driver change needs no re-approval. The producer ID stays `pyrefly`: a full emission equals
`pyrefly check --report-scip`, which the equality harness checks for every pin.

- **Command.** The server runs `../driver/trellis-pyrefly-driver --driver-sha256 <hex> --
  <arguments>` in its worktree, with the batch row's environment. `<arguments>` are the batch
  command's `pyrefly check` arguments without `--report-scip <output>`: the same config, SCIP
  project name and version, generated module names and, in the trusted profile, site-packages
  and Python version. Its `driver/` holds a copy of the installed binary that Trellis wrote, and
  the copy must have the qualified hash. The ready line names the driver hash and the pinned
  Pyrefly version; both must match.
- **Qualified only.** The resident row is used only when the installed driver's SHA-256 is the
  one the pin's delta mode qualifies for the build's target
  ([#1508: Pyrefly's qualified delta mode](../0017-conformance-corpus-storage-and-producers/1508-pyrefly-delta-mode-pin.md)).
  Otherwise an automatic run keeps the batch command and records `resident: no driver` or
  `resident: not qualified`. `producer doctor` reports the driver as a `residentDelta`
  prerequisite, which does not change the producer's state.
- **Full emission.** A full emission drops the driver's state and checks every file in a fresh
  Pyrefly state, resolving the configuration and the file set again: Pyrefly re-solves nothing
  whose text is unchanged, so a warm state cannot reproduce a full run's output. It is the first
  use's emission, the reconciliation full and every escalation.
- **Echoed texts.** As for rust-analyzer's driver: each `done` reply names the SHA-256 of every
  document text the driver analysed for it, every document of its artifact included (a delta's
  retained outputs too), and each must be the captured revision's, as the server's
  `worktree.json` records it. Anything else fails the use, which falls back to the batch command.
- **Captured configs.** Capture admits eight more root project inputs, appended to the root
  config inputs in this order: `pyrefly.toml`, `.pyrefly.toml`, `mypy.ini`, `pytest.ini`,
  `.pytest.ini`, `pytest.toml`, `.pytest.toml` and `tox.ini`. Like every root config input, each is
  a revision header dependency, enters the config hash, and is written into a batch run's and a
  server's worktree, so a batch run and a resident one read the same files. Pyrefly reads them
  once, when a check and its SCIP writer are set up: its own configs, `mypy.ini` as a project-root
  marker, and pytest's configs, from which the writer marks test code. The restricted profile
  omits `pyrefly.toml`, `.pyrefly.toml` and `mypy.ini`, as it omits `pyproject.toml` and
  `pyrightconfig.json`, since each can name an interpreter or search paths; it supplies pytest's
  configs and `tox.ini`, which name neither.
- **Reload.** A change to a captured config input changes the server's inputs, so the run restarts
  the server, as for rust-analyzer. The driver also answers `reload`, applying nothing, when a
  delta's step names one of the files a check reads only at its start: Pyrefly's config files
  (`pyproject.toml`, `pyrefly.toml`, `.pyrefly.toml`) and every file a loaded config extends;
  `uv.lock`; the project-root markers `mypy.ini` and `pyrightconfig.json`; pytest's config files
  (`setup.cfg`, `tox.ini`, `pytest.ini`, `.pytest.ini`, `pytest.toml`, `.pytest.toml`); `.pth`
  files; a typeshed `VERSIONS`; and any file under a site-packages directory. In version 1 a step
  that adds, deletes or renames a document also reloads.
- **Site-packages.** The site-packages directories and a custom typeshed lie outside the
  worktree, and Trellis's dependency hash does not cover them, so the driver fingerprints them
  itself, as Pyrefly reads them, through symbolic links: each directory's top-level entries (name,
  the link it is if any, and the kind, size and modification time of what it names), the bytes of
  every `*.dist-info` `METADATA` and `RECORD` and of every `.pth` file, and a custom typeshed's
  `VERSIONS` bytes. It takes the fingerprint at every full emission and compares it at every
  delta; a difference answers `reload`. An edit inside an installed module that leaves its
  package's directory entry unchanged is not seen; the periodic full reconciliation corrects it.
- **Writer errors.** When the SCIP writer fails on a document, the driver drops the transaction
  uncommitted and answers `error`, in a full emission or a delta alike, so the run falls back to
  the batch command. A document the writer failed on is never reported as one with no output.
- **Cancel.** The protocol has `cancel`, so [#1419: a resident driver may acknowledge a cancel](1419-resident-cancel.md)
  applies. The cancel names its request: the driver cancels that request whether it is running
  or not yet started. A cancelled delta is dropped uncommitted, and the driver answers at the
  request's revision with the step pending; the next request applies it. A cancelled full
  emission leaves no emission.
