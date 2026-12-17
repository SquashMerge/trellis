#!/usr/bin/env python3
"""Join the results of one qualification split by `harness.py --shard K/N` (#1533) into one
record, shaped as an unsplit run's.

Every shard must be there once, for the same driver, rust-analyzer, harness version and corpora,
or no record is made. The record passes only on positive evidence from every shard, and any
missing field fails it:

- each shard's result is `passed`;
- for each corpus, each shard's full emission equals the CLI's at the start and at the end, its
  full expansion sidecar is the same bytes at the end as at the start (harness version 4, #1690;
  for a protocol-1 driver, which has none, the check is over nothing), and its cancel probe
  passed;
- every shard saw the same document manifest and the same step plan (their SHA-256s), and the
  indexes the shards checked cover each document and each planned step exactly once.

Each shard's failures and kept mismatches carry its index. Measurements made once per run
(warm-up, CLI, full emissions, resident sizes, cancel) are shard 0's; the peak resident size is
the largest, and the delta summary is recomputed from the joined steps. The record also names the
target, the shard count, and each corpus's manifest and plan fingerprints. It exits 1 unless the
record passes.

usage:
  merge.py --target TRIPLE --out RECORD.json SHARD.json ...
"""
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness import summary  # noqa: E402

SAME = ("harnessVersion", "driverProtocol", "rustAnalyzerVersion", "driverSha256", "corpora")
ONCE = ("warmupSecs", "rssAfterLoadMiB", "cliSecs", "firstFullSecs", "documents", "warmFullSecs",
        "rssAfterFullMiB", "sidecarBytes")
# What every shard must record for every corpus before its coverage can be checked.
COVERAGE = ("documents", "manifestSha256", "checkedDocuments", "plannedSteps", "planSha256", "checkedSteps")
ALONE = ("aloneEqual", "aloneEscalated", "aloneReloaded")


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
    failures = ["shard {0}: result {1}".format(k, shard.get("result"))
                for k, shard in enumerate(shards) if shard.get("result") != "passed"]
    details = []
    for at, name in enumerate(first["corpora"]):
        parts = [(shard.get("details") or [])[at:at + 1] for shard in shards]
        if not all(parts):
            failures.append("a shard has no record of corpus {0}".format(name))
            continue
        details.append(merge_corpus(name, [part[0] for part in parts]))
    passed = not failures and details and not any(corpus["failures"] for corpus in details)
    record = {
        "harnessVersion": first["harnessVersion"],
        "driverProtocol": first.get("driverProtocol"),
        "rustAnalyzerVersion": first["rustAnalyzerVersion"],
        "driverSha256": first["driverSha256"],
        "recordedOn": max(str(shard.get("recordedOn")) for shard in shards),
        "target": target,
        "shards": count,
        "corpora": first["corpora"],
        "steps": sum(len(corpus["steps"]) for corpus in details),
        "result": "passed" if passed else "failed",
        "failures": failures,
        "details": details,
    }
    return record, []


def cancel_passed(cancel):
    """The cancel probe passed: its last attempt was acknowledged `cancelled`, as harness.py
    records only for a pass."""
    attempts = cancel.get("attempts") if isinstance(cancel, dict) else None
    return (bool(attempts) and isinstance(attempts[-1], dict)
            and attempts[-1].get("outcome") == "cancelled" and "reason" not in cancel)


def cover(name, checked, length):
    """What is wrong with `checked` (every shard's indexes) as a cover of 0..length-1."""
    seen = sorted(checked)
    missing = sorted(set(range(length)) - set(seen))
    repeated = sorted({at for at in seen if seen.count(at) > 1})
    extra = sorted(set(seen) - set(range(length)))
    if missing or repeated or extra:
        return ["the shards checked {0} {1} of {2}: missing {3}, repeated {4}, out of range {5}".format(
            len(set(seen) & set(range(length))), name, length, missing[:10], repeated[:10], extra[:10])]
    return []


def merge_corpus(name, parts):
    out = {"corpus": name, "checks": {}, "steps": [], "failures": [], "mismatches": []}
    rows = []
    complete = True
    for k, part in enumerate(parts):
        fail = out["failures"].append
        if part.get("corpus") != name:
            fail("shard {0}: corpus {1}, expected {2}".format(k, part.get("corpus"), name))
            return out
        out["failures"] += ["shard {0}: {1}".format(k, failure) for failure in part.get("failures", [])]
        out["mismatches"] += [dict(mismatch, shard=k) for mismatch in part.get("mismatches", [])]
        checks = part.get("checks") or {}
        if checks.get("fullBytesEqual") is not True:
            fail("shard {0}: no equal full emission at the start".format(k))
        if checks.get("finalFullBytesEqual") is not True:
            fail("shard {0}: no equal full emission at the end".format(k))
        if checks.get("finalSidecarBytesEqual") is not True:
            fail("shard {0}: no equal full sidecar at the end".format(k))
        if not cancel_passed(part.get("cancel")):
            fail("shard {0}: no passing cancel probe".format(k))
        absent = [key for key in COVERAGE if key not in part]
        if absent:
            fail("shard {0}: no {1}".format(k, ", ".join(absent)))
            complete = False
            continue
        if sum(checks.get(key, 0) for key in ALONE) != len(part["checkedDocuments"]):
            fail("shard {0}: its order counts differ from the documents it checked".format(k))
        if len(part.get("steps", [])) != len(part["checkedSteps"]):
            fail("shard {0}: {1} step rows for {2} checked steps".format(
                k, len(part.get("steps", [])), len(part["checkedSteps"])))
        rows += zip(part["checkedSteps"], part.get("steps", []))
    out["checks"]["fullBytesEqual"] = all((p.get("checks") or {}).get("fullBytesEqual") is True for p in parts)
    for key in ALONE:
        out["checks"][key] = sum((p.get("checks") or {}).get(key, 0) for p in parts)
    out["checks"]["finalFullBytesEqual"] = all((p.get("checks") or {}).get("finalFullBytesEqual") is True
                                               for p in parts)
    out["checks"]["finalSidecarBytesEqual"] = all(
        (p.get("checks") or {}).get("finalSidecarBytesEqual") is True for p in parts)
    out["checks"]["sidecarAloneEqual"] = sum((p.get("checks") or {}).get("sidecarAloneEqual", 0) for p in parts)
    if complete:
        differ = [key for key in ("manifestSha256", "documents", "planSha256", "plannedSteps")
                  if len({json.dumps(part[key]) for part in parts}) != 1]
        out["failures"] += ["the shards differ in {0}".format(key) for key in differ]
        if "documents" not in differ:
            out["failures"] += cover("documents", [at for p in parts for at in p["checkedDocuments"]],
                                     parts[0]["documents"])
        if "plannedSteps" not in differ:
            out["failures"] += cover("steps", [at for p in parts for at in p["checkedSteps"]],
                                     parts[0]["plannedSteps"])
        out["manifestSha256"] = parts[0]["manifestSha256"]
        out["planSha256"] = parts[0]["planSha256"]
    out["steps"] = [row for _, row in sorted(rows, key=lambda pair: pair[0])]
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
    for failure in record["failures"]:
        print("FAIL: " + failure)
    for corpus in record["details"]:
        for failure in corpus["failures"]:
            print("FAIL {0}: {1}".format(corpus["corpus"], failure))
    sys.exit(0 if record["result"] == "passed" else 1)


if __name__ == "__main__":
    main()
