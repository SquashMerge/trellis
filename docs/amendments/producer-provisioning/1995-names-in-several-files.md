# Amendment (#1995): names in several files

- **Issue:** [#1995](https://github.com/SquashMerge/trellis/issues/1995)
- **Owner ruling:** "yes" to this text (owner, 2026-12-27)
- **Date:** 2026-12-27
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [names that scip-typescript makes up (#1979)](1979-numbered-names.md#amendment-1979-names-that-scip-typescript-makes-up), [Project settings](../../semantic-evidence/producer-provisioning.md#project-settings), [Coverage reasons (#520)](../../semantic-evidence/contract-v1.md#coverage-reasons-520), [the header of the other uses (#1966)](../mcp-readonly-pilot-contract/1966-uses-in-callers.md#the-header), [Searched documents and gaps (#1688)](../mcp-readonly-pilot-contract/1688-reference-completeness.md#searched-documents-and-gaps)

**Names in several files.** scip-typescript builds a name from the package's name and version and the file's path in
the package. So files in two packages can share a name if both packages have the same name and version, or no name in
`package.json`. If the output that Trellis kept for a run defines a scip-typescript name in several files, and Trellis
has a measured declaration that fits it in some of them but not in all, the name neither proves a target nor rules
one out. The same holds if Trellis dropped a definition of the name because the file is over a limit, has an invalid
position or couldn't be read. Its uses then follow the rules and counts for
[names that scip-typescript makes up](1979-numbered-names.md). If every file has a declaration that fits, and no
definition was dropped, this rule changes nothing: a use keeps all of them as candidates. The usual rules for later
edits still apply.

This also costs correct targets: with mirrored folders whose packages share a name and version, or have no name, one
copy that Trellis can't measure is enough for the uses in every copy to lose theirs. The rule doesn't cover local
names, names of whole files, or quoted module names; names with a `Meta` part already follow #1979. It also can't see
a definition that scip-typescript didn't write, or one that is only in a later copy of a file that belongs to several
projects, because Trellis keeps the first copy. And it compares files, not single definitions: if one file defines a
name twice and Trellis can measure only one of the two, a use can point at the wrong one, for example with
`static accessor f` beside `f` in one class.
