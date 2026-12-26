# Synthetic cohorts

Deterministic synthetic multi-language workspaces (`java`, `rust`, `python`, `javascript`) for benchmark and performance-gate runs, pinned by `tools/synthetic-cohorts/manifest-v2.json` (seed `trellis-synthetic-cohorts-v1`).

## Generate and test

Run from the repository root (`--out` must not exist and must come before `--size`):

```sh
node tools/synthetic-cohorts/generate.mjs --out /tmp/trellis-cohorts
node --test tools/synthetic-cohorts/test/cohorts.test.mjs
```

Pass `--size small`, `--size medium`, or `--size large` after `--out` to write only one tier; its files are byte-identical to the full run, and `manifest.json` lists only that tier's files and totals. Exit code is `1` on invalid arguments or an existing destination.

## Cohort sizes and pinned structure

`manifest-v2.json` records every file path, byte length, and SHA-256 hash (`11,100` files total). Manifest version 2 replaced only `large`; `small`, `medium`, and the seed stay unchanged (earlier cohorts live in Git history, not a second mode).

| Tier | Total files | Files per language | Rust module roots | Total source bytes | Ordinary-file callable bodies | Max Java signatures/file |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `small` | 100 | 25 | 1 | 1,677,722 | 64–80 | 72 |
| `medium` | 1,000 | 250 | 5 | 16,777,216 | 64–80 | 72 |
| `large` | 10,000 | 2,500 | 40 | 134,217,728 | 38–40 | 40 |

## `large` cohort layout and density acceptance

- Each ordinary `large` file has `36` worker functions, the exported `f0` leaf, and the standard type/relationship scaffold (with `40` Rust module roots inside Rust's `2,500`-file budget).
- Seeded numeric terms are distributed across call-bearing return expressions to hit the exact `134,217,728`-byte budget without adding declarations, repeated calls, comments, or call-free padding. Both imported peers stay called, and the `f0`, `f1`, `f2`, and class edit markers stay intact for warm-edit measurements.
- Callable-body counts are not graph-symbol counts. Measure symbol density with the production native indexer (including module roots, locals, and parameters). The `large` acceptance range is `115–120` graph symbols per source file across all `10,000` files (`maximumLargeIndexedDeclarationNodes: 1,200,000` in `docs/semantic-evidence/cohorts-v1.json`); record per-language means as well, since individual languages need not fall inside that aggregate band.
- Run parser/indexer tests and performance measurements under the project's shared verification-lease policy (see [tools/README.md](../README.md)).
