# Amendment (#2183): a large folder answers with `declaration` unless aspects are named

- **Issue:** [#2183](https://github.com/SquashMerge/trellis/issues/2183)
- **Owner ruling:** "Yes" to this text (owner, 2027-01-02), version r4, SHA-256 `8d296a0fc991f938481929b7c00a0464037b161c960800b5be6f38fe9a6102e0` with the header it had then
- **Date:** 2027-01-02
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1584 applicability and defaults](1584-explore.md#applicability-and-defaults), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows), [#1852 metadata](1852-short-compact-answers.md#metadata)

## The default sections of a large folder

If a question on a directory has no `aspects`, and more than **120** files are selected, the answer has one section, `declaration`. This changes "files/directories declaration/references/rules" in #1584 for those directories only.

- **What counts:** the indexed files in the directory and all directories below it, at the answer's `basis`. If the question's `paths` has entries, only the files that match them; missing or empty `paths` leave out none. A file counts once.
- **`aspects` in the question:** all of them are read, as before, whatever the size.
- **Other targets:** files, symbols, endpoints, layers, apps, rules and the workspace keep their defaults.

## What the answer says

`references` and `rules` are in `data.omitted` with the existing reason `not_requested`, and a `note`:

> More than 120 files are selected, so only `declaration` was read. Ask for another section with `aspects`, one at a time, or select at most 120 files with `paths`.

- **`detail:"full"`:** the entries of `references` and `rules` both have the note: `{aspect, reason:"not_requested", note}`. The other entries stay.
- **Compact:** the one entry for everything that wasn't asked for has it: `{reason:"not_requested", aspects:[…], note}`.
- **No rules file:** `rules` is listed with the reason `rules_not_found`, as before ([#1940](1940-missing-rules-file.md)), and has no note.

No other `not_requested` entry has a `note`. The note counts toward the size of the answer.

## What follows from it

- **The same question at the same `basis`** always has the same count, and so the same result of this rule. At another basis, a folder can pass the limit in either direction.
- **Pages:** a request with an `offset` names exactly one aspect, so it is never changed by this rule. The `declaration` section pages as before.
- **`nextCall`** doesn't change. None asks for a directory without `aspects`.
- **Waiting for the architecture** doesn't change: `declaration` of a directory needs it too.
- **Errors** and the 5 s deadline don't change.

`docs/mcp-tools.md` follows. The descriptions and input schemas of the tools stay. So does the output schema, which leaves the fields of an `omitted` entry open.

`toolVersion` goes up by one.
