#!/usr/bin/env python3
"""Join the results of one qualification split by `harness.py --shard K/N` (#1533) into one
record, shaped as an unsplit run's.

Every shard must be there once, for the same driver, rust-analyzer, harness version and corpora.
Each corpus passes its full and final checks only when every shard did, its order counts are the
shards' sums and must cover every document, and its steps are the shards' rows, which must cover
every planned step. Each shard's failures and kept mismatches carry its index. Measurements made
once per run (warm-up, CLI, full emissions, resident sizes, cancel) are shard 0's; the peak
resident size is the largest, and the delta summary is recomputed from the joined steps. The
record also names the target and the shard count. It fails, and exits 1, when anything is
missing, inconsistent or failed.

usage:
  merge.py --target TRIPLE --out RECORD.json SHARD.json ...
"""
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness import summary  # noqa: E402

SAME = ("harnessVersion", "rustAnalyzerVersion", "driverSha256", "corpora")
ONCE = ("warmupSecs", "rssAfterLoadMiB", "cliSecs", "firstFullSecs", "documents", "warmFullSecs",
        "rssAfterFullMiB")


def merge(shards, target):
    """The joined record, and the reasons it cannot be made (then the record is None)."""
    problems = []
    counts = {tuple(shard.get("shard") or ())[1:] for shard in shards}
    if len(counts) != 1 or not next(iter(counts)):
        return None, ["the results are not shards of one split"]
    (count,) = next(iter(counts))
    indexes = sorted(shard["shard"][0] for shard in shards)
    if indexes != list(range(count)):
        return None, ["shards {0} of {1}, expected each of 0..{2} once".format(indexes, count, count - 1)]
    shards = sorted(shards, key=lambda shard: shard["shard"][0])
    for key in SAME:
        if len({json.dumps(shard.get(key)) for shard in shards}) != 1:
            problems.append("the shards differ in {0}".format(key))
    if problems:
        return None, problems
    first = shards[0]
    details = [merge_corpus(name, [shard["details"][at] for shard in shards])
               for at, name in enumerate(first["corpora"])]
    failures = sum(len(corpus["failures"]) for corpus in details)
    record = {
        "harnessVersion": first["harnessVersion"],
        "rustAnalyzerVersion": first["rustAnalyzerVersion"],
        "driverSha256": first["driverSha256"],
        "recordedOn": max(shard["recordedOn"] for shard in shards),
        "target": target,
        "shards": count,
        "corpora": first["corpora"],
        "steps": sum(len(corpus["steps"]) for corpus in details),
        "result": "passed" if failures == 0 and details else "failed",
        "details": details,
    }
    return record, []


def merge_corpus(name, parts):
    out = {"corpus": name, "checks": {}, "steps": [], "failures": [], "mismatches": []}
    for index, part in enumerate(parts):
        if part.get("corpus") != name:
            out["failures"].append("shard {0}: corpus {1}, expected {2}".format(index, part.get("corpus"), name))
            return out
        out["failures"] += ["shard {0}: {1}".format(index, failure) for failure in part["failures"]]
        out["mismatches"] += [dict(mismatch, shard=index) for mismatch in part["mismatches"]]
        out["steps"] += part["steps"]
    checks = [part["checks"] for part in parts]
    out["checks"]["fullBytesEqual"] = all(check.get("fullBytesEqual") is True for check in checks)
    for key in ("aloneEqual", "aloneEscalated", "aloneReloaded"):
        out["checks"][key] = sum(check.get(key, 0) for check in checks)
    out["checks"]["finalFullBytesEqual"] = all(check.get("finalFullBytesEqual") is True for check in checks)
    # A shard that failed before a check records no value for it; its failure is already listed.
    if all("documents" in part for part in parts):
        documents = {part["documents"] for part in parts}
        covered = sum(out["checks"][key] for key in ("aloneEqual", "aloneEscalated", "aloneReloaded"))
        if len(documents) != 1:
            out["failures"].append("the shards saw {0} documents".format(sorted(documents)))
        elif covered != next(iter(documents)):
            out["failures"].append("the order check covered {0} of {1} documents".format(
                covered, next(iter(documents))))
    planned = {part.get("plannedSteps") for part in parts}
    ids = [step.get("id") for step in out["steps"]]
    if len(planned) != 1 or None in planned:
        out["failures"].append("the shards planned {0} steps".format(sorted(planned, key=str)))
    elif len(ids) != len(set(ids)) or len(ids) != next(iter(planned)):
        out["failures"].append("the steps cover {0} of {1} planned".format(len(set(ids)), next(iter(planned))))
    out["steps"].sort(key=lambda step: (step.get("id") is None, step.get("id")))
    for key in ONCE:
        if key in parts[0]:
            out[key] = parts[0][key]
    timings = [step["secs"] for step in out["steps"] if step.get("mode") == "delta"]
    if timings:
        out["delta"] = summary(timings)
    if "cancel" in parts[0]:
        out["cancel"] = parts[0]["cancel"]
    peaks = [part["peakRssMiB"] for part in parts if "peakRssMiB" in part]
    if peaks:
        out["peakRssMiB"] = max(peaks)
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("shards", nargs="+")
    args = parser.parse_args()
    shards = [json.loads(Path(path).read_text()) for path in args.shards]
    record, problems = merge(shards, args.target)
    if record is None:
        for problem in problems:
            print("merge: " + problem, file=sys.stderr)
        sys.exit(1)
    Path(args.out).write_text(json.dumps(record, indent=1) + "\n")
    print(json.dumps({k: v for k, v in record.items() if k != "details"}))
    for corpus in record["details"]:
        for failure in corpus["failures"]:
            print("FAIL {0}: {1}".format(corpus["corpus"], failure))
    sys.exit(0 if record["result"] == "passed" else 1)


if __name__ == "__main__":
    main()
