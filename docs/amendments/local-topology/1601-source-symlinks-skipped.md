# Amendment (#1601): a symlink is never a source

- **Issue:** [#1601](https://github.com/SquashMerge/trellis/issues/1601)
- **Owner ruling:** none; supervisor ruling on #1601 (2026-12-08): a symlink is skipped by the source walker with no diagnostic, as an ignored path is, which satisfies #1601's "indexed or skipped per file" (T00: untrusted repository content gets bounded handling)
- **Date:** 2026-12-07
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08): it implements T05's existing "no symlink traversal" and T00's bounded handling of repository content. Skipping a link with no diagnostic, rather than a typed per-file reason, is ratified explicitly. Text reviewed with Prime2's wording correction at 843d16ee (PR #1606)
- **Amends:** [#64 one-capture admission boundary](../../local-topology.md#64-one-capture-admission-boundary-intermediate-not-a-rebuild-lifecycle), [T05 — Watch, capture, reassembly and publication](../../local-topology.md#t05--watch-capture-reassembly-and-publication)

The #64 boundary says that "nonregular eligible sources such as FIFOs refuse admission rather
than disappear from the inventory". Read with T05's "no symlink traversal", a symlink whose
name has a source extension was a nonregular eligible source, so one such link anywhere in
the checkout failed the whole index. Effect-TS/effect, for example, links test helpers between
packages (`packages/cluster/test/fixtures/utils-mysql.ts` is a link to
`../../../sql-mysql2/test/utils.ts`), and could not be indexed at all.

A symlink is not an eligible source. The walk skips it, as it skips an ignored path, whatever
it points to:

| The link points to | Outcome |
| --- | --- |
| a file inside the checkout | skipped; the target, when it is itself an admitted source, is indexed at its own path |
| a directory, inside or outside the checkout | skipped and not walked, whatever its name |
| a file outside the checkout | skipped |
| nothing (a dangling link) | skipped |

The source walker neither opens nor follows a skipped link. The link is not in the admitted
inventory and contributes no source and no diagnostic, so the indexed sources are the same as
for the checkout without the link, and the rest of the checkout indexes. The watcher may
reconcile on link events, as T05 says for any event it cannot classify, and publish changed
directory observations (a parent directory's stamp changes when a link is added or removed);
the link itself does not change the indexed sources. The no-follow rule is the source
walker's; the watcher may canonicalize event paths.

This was already the walk's outcome for a symlinked directory without a source extension and
for a symlinked `tsconfig.<name>.json`, and what [`java-python-support.md`](../../java-python-support.md)
states ("symlinks are excluded"); this makes it the rule for every source. It supersedes, for
symlinks only, the #64 sentence above, and #64's "fail closed on unsafe path/symlink" for
sources. Everything else stands:

- A nonregular source that is not a symlink, such as a FIFO, still refuses admission.
- A symlinked `.gitignore` or `.ignore` still fails the index, as
  [`daemon-v1.md`](../../daemon-v1.md) says, and so does a symlinked root config input such as
  `package.json`. Neither is a source; changing them is a separate decision.
- A path that was a regular file when the walk met it and is a symlink when it is read is
  drift, and fails that capture as before.
