# Amendment (#1601): a symlink is never a source

- **Issue:** [#1601](https://github.com/SquashMerge/trellis/issues/1601)
- **Owner ruling:** none yet; #1601 asks that an in-repository symlink be indexed or skipped per file, never fail the whole index (T00: untrusted repository content gets bounded handling)
- **Date:** 2026-12-07
- **Ratification:** proposed, for ratification under the supervisor's delegation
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

A skipped link is never opened or followed, is not in the admitted inventory, and adds no
diagnostic: the index is the same as for the checkout without the link. The rest of the
checkout indexes. Adding or removing a link changes nothing that is published; the watcher may
still reconcile on its events, as T05 says for any event it cannot classify.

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
