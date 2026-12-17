#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

if [ "${1-}" = --measurement-input ] && [ "$#" -eq 1 ]; then
    # The supervisor supplies the fixed corpus and the deduplicable observations
    # from each fresh rebuild. Use identities, not bounded MCP samples or counts.
    # Read JSON from stdin and write the comparison input to stdout; never run a
    # rebuild, the producers, or the verification lanes in this mode.
    exec python3 -c '
import json
import sys

capture = json.load(sys.stdin)
for key in ("sourceRevision", "producerInputs", "producerSettings", "queryCorpus", "scopes"):
    if not capture[key]:
        sys.exit(f"missing same-input measurement field: {key}")
for side in ("baseline", "candidate"):
    observation = capture[side]
    if not observation["binaryRevision"] or not observation["indexRevision"]:
        sys.exit(f"missing revision for {side}")
    for field in ("recoveredReferences", "callerResults", "uncoveredDocuments"):
        # recoveredReferences: [source document, source version, range, target]
        # callerResults: [caller subject, reference identity]
        # uncoveredDocuments: document identities under the fixed query corpus
        if not isinstance(observation[field], list):
            sys.exit(f"{side}.{field} must be a list of identities")
        identities = {json.dumps(row, sort_keys=True, separators=(",", ":"))
                      for row in observation[field]}
        observation[field] = [json.loads(row) for row in sorted(identities)]
json.dump(capture, sys.stdout, indent=2, sort_keys=True)
print()
'
fi

if [ "$#" -ne 0 ]; then
    echo "usage: $0 [--measurement-input < capture.json]" >&2
    exit 2
fi

head=$(git rev-parse --verify HEAD)
guard() {
    current=$(git rev-parse --verify HEAD)
    tracked=$(git status --porcelain --untracked-files=no)
    if [ "$current" != "$head" ] || [ -n "$tracked" ]; then
        echo "expected clean tracked tree at $head" >&2
        exit 1
    fi
}

lane() {
    guard
    printf '[%s] run:' "$head"
    printf ' %s' "$@"
    printf '\n'
    result=0
    "$@" || result=$?
    printf '[%s] exit %s:' "$head" "$result"
    printf ' %s' "$@"
    printf '\n'
    guard
    if [ "$result" -ne 0 ]; then
        exit "$result"
    fi
}

lane ./tools/verify --lane lint
lane ./tools/verify --lane checks
lane cargo test --locked --features test-support --lib
lane cargo test --locked --features test-support --test mcp
lane cargo test --locked --features test-support --test semantic
lane cargo test --locked --features test-support --test daemon
