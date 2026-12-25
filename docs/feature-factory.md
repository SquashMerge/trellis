# Feature Factory operations

How maintainers run Prime Agent's Feature Factory against GitHub Issues in `SquashMerge/trellis` using [`.factory.json`](../.factory.json) and [`tools/ci-verify.sh`](../tools/ci-verify.sh).

## Start a run

From a clean Trellis checkout on the target PR base, pass one recognized issue reference to Feature Factory:

```text
/feature #123
```

[`.factory.json`](../.factory.json) recognizes exactly three issue reference forms (`resolve` runs `gh issue view` in `SquashMerge/trellis`, uses the issue number as `run_id`, and treats title/body as untrusted input):

- `123`
- `#123`
- `https://github.com/SquashMerge/trellis/issues/123`

Any other text is handled as a normal free-text feature request. A canonical-looking issue reference that cannot be fetched fails launch rather than falling back to free text.

The factory creates a private sandbox under `.factory-sandboxes/`, keeps its control plane under `.factory/`, splits the issue into tested slices, and opens a draft PR (`pr_draft: true`) after all gates pass. Both directories are gitignored and must never be committed.

**Changing requirements mid-run:** Issue intake reads the issue body once when the run is created; put requirement changes in the issue body, not comments. Resuming (`/feature #123` while the sandbox exists) reuses the old manifest and story and is meant only for transient external blockers. To pick up changed requirements, save anything worth keeping, remove the retained sandbox, and launch the issue again.

## Operator prerequisites and environment

Required tools: Prime Agent with `prime-agent-feature-factory`, Node.js `22+`, Git, Rust (`rust-toolchain.toml`), and GitHub CLI (`gh`).

Before launching Prime Agent, verify that `GH_TOKEN` is inherited and nonempty, bind Git transport to that token in memory, declare `FACTORY_PUBLISHING_IDENTITY` matching the intended publishing GitHub login, and confirm `gh` authenticates as that exact account without printing the token:

```sh
if [ -z "${GH_TOKEN:-}" ]; then
  printf '%s\n' 'GH_TOKEN must be inherited and nonempty' >&2
  exit 1
fi
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=credential.helper \
  GIT_CONFIG_VALUE_0='!f() { echo username=x-access-token; echo "password=$GH_TOKEN"; }; f'
export FACTORY_PUBLISHING_IDENTITY="<your-github-login>"
gh api --method GET /user --jq .login
```

The printed login must match `FACTORY_PUBLISHING_IDENTITY`. Trellis's own factory runs publish as `jasoncarreira`. Keep this environment on the Prime Agent process so guarded `gh` calls and `git push` share one identity.

- Do not run persistent `gh auth setup-git`.
- Never commit `GH_TOKEN`, derive `FACTORY_PUBLISHING_IDENTITY` from the active credential, or store credentials or logins in `.factory.json`. Feature Factory records the inherited declaration in the run and checks it against the authenticated GitHub login before publishing.

## Repository configuration (`.factory.json` and `tools/ci-verify.sh`)

`.factory.json` defines four operational boundaries (`max_retries: 5`, `pr_draft: true`):

- **`resolve`:** parses a recognized issue reference, runs `gh issue view <n> --repo SquashMerge/trellis`, and emits the canonical JSON payload.
- **`bootstrap`:** runs `npm ci --prefix tests/mcp --ignore-scripts` in a fresh sandbox (`bootstrap_timeout_ms: 900000`, 15 minutes).
- **`verify`:** runs `sh tools/ci-verify.sh` once on the integrated top (`verify_scope: "integration"`, `verify_timeout_ms: 5400000`, 90 minutes), never locally.
- **`mcp_servers`:** enables `["trellis"]` so specialists query their own worktree over MCP.

`.factory.json` has no `publish` key; the factory performs its guarded Git and GitHub publication directly. Both `.factory.json` and `.gitignore` are privileged paths—feature runs cannot edit them, and changes require a separate reviewed maintenance PR.

### How `tools/ci-verify.sh` works

`tools/ci-verify.sh` pushes `HEAD` to `refs/heads/qualify/factory-<sha>` on GitHub, polls `rust.yml`'s `6` required matrix check runs (`browser`, `tests`, and `checks` on both `ubuntu-latest` and `macos-latest`) every `30` seconds (`60`-second per-call watchdog), and deletes the temporary branch on exit. `GH_TOKEN` must have permission to push branches and read check runs. There is no fallback to a local verify run.

| Exit code | Meaning |
| --- | --- |
| `0` | All `6` required check runs concluded `success`. |
| `1` | Any required check run concluded `failure` or `timed_out`. |
| `75` (`verify_unavailable_exit`) | CI could not answer: non-GitHub `origin` push URL, `HEAD`/push failure, GitHub unreachable for `15` minutes (`900` s), a check not started after `20` minutes (`1200` s), a check concluded `cancelled`/`startup_failure`/`stale`/`action_required`/`skipped`/`neutral`, the `85`-minute script deadline (`5100` s, safely under the `90`-minute factory timeout) elapsed, or an interrupt/script error. The factory parks the slice instead of reviewing or retrying it; resume once CI can answer. |

## Writing factory issues and stage policy

A factory-ready issue specifies:

1. Concrete outcome and user value.
2. Explicit scope and exclusions.
3. Testable acceptance criteria.
4. Dependencies on earlier issues.
5. Security, provenance, and compatibility constraints.
6. Required validation evidence.

The semantic-index program is tracked in [#8](https://github.com/SquashMerge/trellis/issues/8) with dependency-ordered stage epics [#9–#18](https://github.com/SquashMerge/trellis/milestone/1) (labelled `epic`, `semantic-index`, and where relevant `mcp`). Run one stage at a time after its dependencies close; do not fold later stages or unrelated UI work into one run.
