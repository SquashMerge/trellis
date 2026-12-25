# Amendment (#1376): a rules check of a proposed change

- **Issue:** [#1376](https://github.com/SquashMerge/trellis/issues/1376)
- **Owner ruling:** part 2 is a `patch` input on `trellis_rules_diff` and `trellis rules diff --patch FILE|-`; design questions 2 to 12 as recommended: a git-format unified diff only; the 16 KiB MCP request line unchanged and the CLI up to 512 KiB; at most 64 files, 2,048 hunks and 8 MiB of proposed bytes; the admitted head as the only base; application with no fuzz and a new `patch_conflict`; the proposal under a patched rules file, modified captured manifests overlaid, added or deleted manifests refused; native extraction on the proposed bytes into an in-memory overlay revision, compared by #1373's identity; syntax-tier answers exact and semantic-tier ones only more conservative; the overlay built by the Architecture owner in a one-slot, digest-keyed cache with `building` retries; a full core build accepted per distinct proposal that adds or deletes a file; git-ignored new paths a documented limitation; nothing written (owner, 2026-12-03)
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1376 rulings (part 2 as a `patch` input on `trellis_rules_diff` and `trellis rules diff --patch`; design questions 2–12 as recommended), with the review-time refinements (base64 CLI transport, ignore-file refusal, server-owned diagnostics) confirmed in review, as confirmed in Prime's source review.
- **Amends:** [Inputs](1373-rules-diff.md#inputs), [Answer](1373-rules-diff.md#answer), [Computation and limits](1373-rules-diff.md#computation-and-limits), [One computation per revision](../../architecture-view.md#one-computation-per-revision-556)

The [#1373 rules diff](1373-rules-diff.md) says what a change did to the architecture once it
is indexed. A proposal asks it before the change is written: the later side is the admitted
head with a patch applied, evaluated in memory.

## Inputs

The input is a `patch` in place of `base`, on the MCP tool and the CLI:

```sh
git diff | trellis rules diff --format json --workspace /absolute/checkout --patch - [--pin GENERATION:REVISION] [--path GLOB]...
trellis rules diff --format json --workspace /absolute/checkout --patch FILE
```

- **The base is the admitted head.** Both sides are read at it. An `expectedBasis` (`--pin`)
  of any other revision fails `revision_conflict`, so the proposal needs no retention hold;
  an agent re-diffs after its checkout catches up.
- **The format is git's unified diff only:** `diff --git a/P b/P` sections with the `a/` and
  `b/` prefixes. The accepted headers are `new file mode`, `deleted file mode`, `index`,
  `old mode` and `new mode` beside content changes, `similarity index`,
  `dissimilarity index`, `rename from` and `rename to`, and `\ No newline at end of file`.
  A rename is the deletion of its old path and the addition of its new one, as the diff
  detects no renames. Git's C-quoted paths are decoded strictly and must be UTF-8 and
  well-formed checkout-relative paths. Binary patches, copies, mode-only changes, two
  sections that change one path, hunks out of order or overlapping, a hunk whose new-side
  start is not its old-side start moved by the earlier hunks' added and removed lines, hunk
  counts that disagree with the body, and any backslash line other than the exact `\ No newline at end of file` are
  refused as `invalid_request`, naming the patch line.
- **Bounds.** The patch is at most 16,384 bytes on the MCP tool, which the request line bounds
  too, and 524,288 (512 KiB) on the CLI, which reads no further. The CLI sends it to the
  daemon as base64 (at most 699,052 bytes), which the daemon decodes under the same bound,
  so JSON escaping cannot carry a patch within the bound past the daemon's 1 MiB request
  frame. It has at most 64 file
  sections and 2,048 hunks. The proposed files are at most 8 MiB together, once applied.
  Each bound is checked while the patch is parsed or applied, and nothing in a refusal
  echoes the patch's text.

## Application

The patch applies to bytes Trellis already holds, never to the disk. A source's base is its
selected stored text at the head; a manifest's is its retained bytes; the rules file's is
the live file the head side is evaluated under, read once. Each hunk applies at its stated
line, with exact context and removed lines: there is no fuzz and no offset search. A hunk
that does not match, an added path the head has, a changed or deleted path it does not, and a
deletion that leaves a line are each `patch_conflict`, naming the file section and the hunk.
Every hunk whose old bytes Trellis holds is applied to them, whatever the new path is: a
rename of a source to a path indexing ignores still fails on a hunk that does not match,
as `git apply --check` does.

What each path is:

- **A source** indexing admits (its extension, and no hidden, `.git`, `node_modules`,
  `.venv`, `.trellis`, or non-Java `target`, `dist` or `build` directory) is measured on its
  proposed bytes. Larger than the checkout's `max_file_bytes`, it is kept as its file module,
  as capture keeps one.
- **`.trellis/rules.toml`** puts the proposal under the patched file, parsed as `rules check`
  parses it: an invalid one is its located `invalid_rules`, with its kind and coordinates
  and a server-owned message, never the patch's text. This is [#1459](1459-base-workspace.md)'s
  "each side under its own file". Removing or renaming it is refused.
- **A build manifest the core reads** (`Cargo.toml`, `package.json`, `pyproject.toml`,
  `pom.xml`, `build.gradle` and `build.gradle.kts` at any depth; at the root also
  `pnpm-workspace.yaml`, `settings.gradle`, `settings.gradle.kts`, `tsconfig.json` and
  `jsconfig.json`) is overlaid when the head captured it. Adding, deleting or renaming one is
  refused in v1, as `invalid_request: proposal_unsupported`, because capture's manifest
  retention is not path-pure.
- **An ignore file** (`.gitignore` or `.ignore`, at any depth) is refused, as
  `invalid_request: proposal_unsupported`: changing one can drop or admit sources the head
  has, which the overlay cannot know without reading the disk.
- **Any other path** is `ignored`. It cannot change the answer. A patch of ignored paths
  only is answered from the head's core, with no build.

## Evaluation

The proposal is an overlay revision, built in memory and thrown away. The head's Read A and
Read B give every document, manifest and semantic row. Each proposed source is measured by
the native extractor, with indexing's structure validation and per-document budgets: the
#564 evidence budget keeps its file module with a `partialFiles` reason, and the #1282
parse-work budget leaves it unparsed. Its header is the head's stored source set and native
revision, never a live capture. The core is then computed from the overlay as any
revision's is, under the proposal's rules file, without metrics. Nothing is written to disk
or to the index.

Semantic evidence follows contract-v1's freshness rules, conservatively:

- A changed, added or removed document has no producer evidence, so its standing is `none`.
- An unchanged document keeps a binding or type relationship only when its target document
  is unchanged too. One that loses a binding stands no higher than `projected`.
- Every binding kept is labelled `possiblyStale` once the proposal changes a source or a
  manifest. Verdicts treat `fresh` and `possiblyStale` alike (#936), so this changes labels
  only. A patch of the rules file alone changes no label.

**What this supports.** Except for the manifest discovery and stored-total cases under
[Limitations](#limitations), a `new` or `fixed` change of the syntax tier (layer assignment
and `$unassigned`; `$layers`, access rules and `$external` on native sites; manifests and
declarations; endpoints) equals what applying the patch and running the #1373 diff gives at
the first native publication. A change that rests on semantic evidence is only more
conservative: the #1373 guards make it `unconfirmed` (`semanticEvidence`) rather than `new` or
`fixed`, because each binding that touches a changed file is gone and its source's standing
fell. The proposal cannot show deviations that only a producer's new run would find.

## Answer

The answer is the #1373 answer, with these differences:

- `base`, `indexGeneration` and `indexRevision` are the head's.
- `rulesFile` is the live file the head side was evaluated under.
- `head` in each change means the proposal.
- A change carries a `nextCall` only when the head has the instance, and the call explains
  it at the head. A change the proposal alone has, such as every `new` one, has none.
  *Amended by [#1744: usage text for Explore, search and show](../mcp-readonly-pilot-contract/1744-usage-text.md): the call is `trellis_explore` on the rule.*
- `proposal:{digest:Hash,files:{path,language|null,change:"added"|"modified"|"deleted",evaluated:"source"|"manifest"|"rules"|"ignored"}[]}`
  is added. `digest` is the SHA-256 of the patch's text, and `files` follows the patch's
  section order, a rename's deletion before its addition.
- The first limitation says what the proposal side is, in place of the one-checkout rules
  file's, and one more says that a new path Git would ignore is still evaluated: the
  overlay reads no `.gitignore` or `.ignore` file.

The CLI fails when `new` is not empty, as it does for any diff.

## Limitations

- **Ignored new paths.** A new path is evaluated as indexing would admit it, without the
  checkout's `.gitignore` and `.ignore` files, so a path Git would ignore is still
  evaluated. The answer says so.
- **Manifest discovery.** Capture keeps a nested manifest only while its directory, or a
  directory below it, holds a source of a language it serves. Adding the first such source
  can make a manifest the head did not capture appear once the change is applied, and
  removing the last can make a captured one disappear. The overlay reads no disk and keeps
  the head's manifests, so its answer can differ from the applied change's there.
- **The stored total.** Read A's 2 GiB stored-input total counts each document's source
  bytes, its decoded native rows and the retained inputs. The overlay is not charged again
  against it, and its proposed text does not bound what the applied revision would add, so a
  head near that total can answer a proposal whose applied change would be refused.
- **Edits are full builds too.** Every proposal, an edit of existing files included, is one
  full core build (see [Computation and limits](#computation-and-limits)). It is not routed
  through the incremental planner, whose second read selects semantic rows from the index.
  This is accepted until measurements call for it (owner, 2026-12-04).

## Computation and limits

- **The owner builds it.** The checkout's Architecture owner builds the proposal's core, after
  any head build, and a new head cancels it, as it cancels any build. A proposal is never a
  head and never an incremental base, and no read computes one.
- **One slot.** The owner holds one proposal slot: one queued request and one finished
  outcome, keyed by the head pin, the live rules file's hash and the patch digest. A newer
  request replaces a queued one, and a new head or rules file drops both. A deterministic
  failure (`patch_conflict`, a refusal, a bound) is kept for its key; any other fault is
  reported once. It is disposable in-memory state.
- **`building`.** A read that finds its proposal queued or building answers the #798
  `building` failure. The MCP read waits for it outside its read within the call deadline,
  and the CLI within its own. A retry, and each later page, sends the same patch and reads the
  finished outcome.
- **Cost.** The proposal's computation is bounded as a published revision of its shape
  would be: `reference_limit`, `rules_limit` and `bounded_work` from the overlay. Read A's
  stored-input total is the head's, not recharged for the overlay (see
  [Limitations](#limitations)). Every
  proposal is one full core build with no metrics: a fresh Read A and Read B of the head, the
  native extraction of the changed files, and transiently a third core in memory beside the
  owner's two. An added or deleted file would need a full build in the planner anyway
  (`DocumentSetChanged`). This is accepted for v1 and measured on this checkout (below);
  an additive document-set path and reuse of the owner's kept documents are follow-ups if the
  measurements call for them.

Measured on the Trellis checkout at main `f2b8fa49` (1,072 documents, 125,493 declarations,
382,961 calls, no producer evidence), with a release build on an Apple-silicon Mac: a
proposal that adds a file (and its module line) answered in 7.4 s and an edit of one file in
6.9 s, against 1.7 s and 1.8 s for the same calls answered from the slot. The proposal's core
costs about 5 to 6 s, beside about 15 s for the head's first rules read after indexing. The
10k cohort is not yet measured.

*Amends [One computation per revision](../../architecture-view.md#one-computation-per-revision-556):*
the owner also keeps one proposal slot beside its two places, and builds a proposal only
once the head's core is built.
