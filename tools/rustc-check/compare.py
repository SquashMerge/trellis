"""Compare what rustc compiled with what Trellis answered. Pure functions over parsed rows.

`truth` reads the hand-written cases and checks them against the probe's ledgers, so a mistake in
either one shows. `judge` then compares one Trellis answer with the calls, in both directions.
Places are exact: a call's name token, or the macro invocation it came from. Nothing joins by line
or by overlap.
"""

import collections
import hashlib
import json
import re

Place = collections.namedtuple("Place", "file start end")
# A place an answer must tell of. `counts`: {build: calls there}, empty when it only could be a call.
# `limit`: the limit Trellis states for such a call, or None.
Spot = collections.namedtuple("Spot", "place counts limit")


class Broken(Exception):
    """The run proves nothing: evidence is missing, stale or contradictory."""


def ledger(lines, where="ledger"):
    """One build's rows, checked whole."""
    rows = [json.loads(line) for line in lines if line.strip()]
    if not rows or rows[0]["row"] != "context":
        raise Broken(f"{where}: no context row")
    if rows[-1]["row"] != "sealed" or sum(r["row"] == "sealed" for r in rows) != 1:
        raise Broken(f"{where}: not sealed, so the compile or the probe didn't finish")
    out = {"context": rows[0], "file": {}, "def": {}, "call": [], "impl": [], "trigger": [], "unread": []}
    for row in rows[1:-1]:
        kind = row["row"]
        if kind in ("file", "def"):
            out[kind][row["id"]] = row
        elif kind in out and kind != "context":
            out[kind].append(row)
        else:
            raise Broken(f"{where}: unknown row {kind!r}")
    return out


def features(context):
    return sorted(m[1] for c in context["cfg"] if (m := re.fullmatch(r'feature="(.*)"', c)))


def builds(ledgers, expected, name):
    """The ledgers by build name. `name` turns a path the compiler wrote into the fixture's own."""
    wanted = {(c["root"], c.get("test", False), tuple(c.get("features", []))): k for k, c in expected.items()}
    if len(wanted) != len(expected):
        raise Broken("two expected builds can't be told apart")
    out = {}
    for led in ledgers:
        c = led["context"]
        key = (name(c["root"]), c["test"], tuple(features(c)))
        if key not in wanted:
            raise Broken(f"a build that isn't expected: {key}")
        if not led["file"]:
            raise Broken(f"{wanted[key]}: an empty ledger")
        # Cargo compiles a proc macro once to check it and once to run it: the same facts twice.
        if out.setdefault(wanted[key], led) != led:
            raise Broken(f"{wanted[key]}: two builds with one description and different facts")
    if missing := expected.keys() - out.keys():
        raise Broken(f"no build for {sorted(missing)}")
    return out


def check_sources(led_by_build, sources, name):
    """Every file a build read must be the one Trellis indexed."""
    for build, led in led_by_build.items():
        for row in led["file"].values():
            path = name(row["path"])
            if path not in sources:
                continue
            algorithm, digest = row["hash"].split("=")
            if hashlib.new(algorithm, sources[path]).hexdigest() != digest:
                raise Broken(f"{build}: {path} changed after it was compiled")


def find(sources, file, at, case):
    """The place `[text]` or `[text, name]` spells."""
    data = sources[file]
    text = at[0].encode()
    if data.count(text) != 1:
        raise Broken(f"{case}: {at[0]!r} occurs {data.count(text)} times in {file}")
    start = data.index(text)
    if len(at) == 1:
        return Place(file, start, start + len(text))
    names = list(re.finditer(rb"(?<![\w])" + re.escape(at[1].encode()) + rb"(?![\w])", text))
    if not names:
        raise Broken(f"{case}: {at[1]!r} isn't in {at[0]!r}")
    return Place(file, start + names[-1].start(), start + names[-1].end())


def spec(entry, file):
    if isinstance(entry, list):
        entry = {"at": entry}
    if extra := entry.keys() - {"file", "at", "n", "in", "limit"}:
        raise Broken(f"unknown fields {sorted(extra)} in {entry}")
    return entry.get("file", file), entry["at"], entry.get("n", 1), entry.get("in"), entry.get("limit")


def probe_place(led, span, name):
    return Place(name(led["file"][span[0]]["path"]), span[1], span[2])


def call_place(led, call, name):
    span = call["at"] or call["source"]
    return probe_place(led, span, name) if span else None


def truth(case, asked, led_by_build, sources, name):
    """What the answer for one case must hold. `asked` is where the function's name is declared."""
    who = case["name"]
    kinds = [k for k in ("calls", "dispatch", "uncompiled", "unloaded", "nothing") if case.get(k)]
    if not kinds or ("nothing" in kinds and len(kinds) > 1):
        raise Broken(f"{who}: a case must expect something, or say why nothing")
    own = asked.file
    reads = {b: {name(f["path"]) for f in led["file"].values()} for b, led in led_by_build.items()}

    limits = {}

    def by_hand(entries):
        out = collections.defaultdict(collections.Counter)
        for entry in entries:
            file, at, n, only, limit = spec(entry, own)
            place = find(sources, file, at, who)
            limits[place] = limit
            where = only or [b for b in reads if file in reads[b]]
            if not where:
                raise Broken(f"{who}: no build compiles {file}")
            for build in where:
                out[place][build] += n
        return out

    calls, dispatch = by_hand(case.get("calls", [])), by_hand(case.get("dispatch", []))
    # The compiler's own: every call of a function whose name is declared where `asked` is.
    seen = collections.defaultdict(collections.Counter)
    maybe = collections.defaultdict(collections.Counter)
    shared = False
    for build, led in led_by_build.items():
        targets = {i for i, d in led["def"].items() if d["at"] and probe_place(led, d["at"], name) == asked}
        shared |= len(targets) > 1
        slots = {r["slot"] for r in led["impl"] if r["item"] in targets}
        for call in led["call"]:
            hit = call["target"] in targets if call["class"] == "function" else call["to"] in targets
            opened = call["class"] == "slot" and call["target"] in slots and call["to"] is None
            if hit or opened:
                (seen if hit else maybe)[call_place(led, call, name)][build] += 1
    for label, hand, found in (("calls", calls, seen), ("dispatch", dispatch, maybe)):
        if hand != found:
            raise Broken(f"{who}: {label} by hand {show(hand)} but rustc compiled {show(found)}")
    if shared != bool(case.get("shares")):
        raise Broken(f"{who}: `shares` must say whether other functions are at the same place")

    uncompiled = []
    for entry in case.get("uncompiled", []):
        file, at, _, _, limit = spec(entry, own)
        uncompiled.append(find(sources, file, at, who))
        limits[uncompiled[-1]] = limit
    never = unread_everywhere(led_by_build, name)
    for place in uncompiled:
        if any(place.file in r for r in reads.values()) and not any(
                f == place.file and place.start <= at < place.end for f, _, at in never):
            raise Broken(f"{who}: some build compiles all of {place}")
    unloaded = [find(sources, *spec(e, own)[:2], who) for e in case.get("unloaded", [])]
    if unloaded and any(own in r for r in reads.values()):
        raise Broken(f"{who}: a build loads {own}, so the case can't be about a workspace that failed")
    dropped = [find(sources, *spec(e, own)[:2], who) for e in case.get("dropped", [])]
    word = sources[own][asked.start:asked.end].decode()
    for file, spelled, at in never:
        covered = any(p.file == file and p.start <= at < p.end for p in [*calls, *uncompiled, *dropped])
        if spelled == word and not covered:
            raise Broken(f"{who}: no build compiles {spelled} at {file}:{at}, and the case doesn't say so")
    spots = [Spot(p, dict(c), limits[p]) for p, c in sorted(calls.items())]
    spots += [Spot(p, {}, "dynamicDispatch") for p in sorted(dispatch)]
    spots += [Spot(p, {}, limits[p]) for p in uncompiled]
    spots += [Spot(p, {}, None) for p in unloaded]
    return {"case": who, "word": word, "spots": spots, "complete": case.get("complete", False)}


def unread_everywhere(led_by_build, name):
    """(file, name, offset) of each name no build that read the file holds."""
    per = collections.defaultdict(list)
    for led in led_by_build.values():
        found = {(name(led["file"][r["file"]]["path"]), r["name"], at) for r in led["unread"] for at in r["at"]}
        for row in led["file"].values():
            path = name(row["path"])
            per[path].append({x for x in found if x[0] == path})
    return set().union(*(set.intersection(*sets) for sets in per.values())) if per else set()


def show(calls):
    return sorted((p and f"{p.file}:{p.start}-{p.end}", dict(c)) for p, c in calls.items())


def judge(want, answer, led_by_build, sources, name):
    """The findings for one answer: `(kind, place)` strings, each stable from run to run.

    `answer` holds `status`, its `limits`, `candidates` (files), `unverified` (a count), `rows` and
    `references`.
    A row is `{"place", "binding"}`; a reference is a `Place`.
    """
    found = collections.Counter()
    status = answer["status"]
    if status not in ("complete", "textual", "partial"):
        raise Broken(f"{want['case']}: status {status!r}")
    rows = collections.defaultdict(collections.Counter)
    for row in answer["rows"]:
        rows[row["place"]][row["binding"]] += 1
    claims = {p: c["boundHere"] + c["pointsHere"] for p, c in rows.items() if c["boundHere"] + c["pointsHere"]}
    references = collections.Counter(answer["references"])

    def at(place):
        data = sources[place.file]
        line = data.count(b"\n", 0, place.start) + 1
        text = data[place.start:place.end].decode(errors="replace").split("\n")[0]
        return f"{place.file}:{line} `{text}`" if len(text) < 60 else f"{place.file}:{line} `{text[:57]}...`"

    def told(spot):
        """Does an answer that isn't `partial` still say that a call could be here?"""
        place = spot.place
        if status == "partial":
            return True
        if rows.get(place):
            return status == "textual" or claims.get(place, 0) > 0
        if status == "complete":
            return False
        spelled = re.search(rb"(?<!\w)" + want["word"].encode() + rb"(?!\w)", sources[place.file][place.start:place.end])
        # `textual` promises only the places that spell the name.
        return not spelled or place.file in answer["candidates"] or answer["unverified"] > 0

    for spot in want["spots"]:
        n, listed = max(spot.counts.values(), default=0), claims.get(spot.place, 0)
        if n and listed != n:
            kind = ("extra" if listed > n else f"{listed} of {n}" if listed else
                    "unbound" if rows.get(spot.place) else
                    "reference only" if references[spot.place] else "missing")
            found[f"{kind}: {at(spot.place)}"] += 1
        if told(spot) and not (listed and listed < n and status == "complete"):
            continue
        if spot.limit in answer["limits"]:
            # Allowed today, and still recorded: a promoted answer shows as a new finding.
            found[f"{status} but for {spot.limit}: {at(spot.place)}"] += 1
        else:
            found[f"false {status}: {at(spot.place)}"] += 1

    if want["complete"] and status != "complete":
        found[f"{status}, where it was complete"] += 1

    # The other direction: a row that names this function must be a call of it in every build that
    # compiles the place. A row in code no build compiles claims nothing the compiler can check.
    calls = {s.place: s.counts for s in want["spots"] if s.counts}
    unread = {b: {(name(led["file"][r["file"]]["path"]), o) for r in led["unread"] for o in r["at"]}
              for b, led in led_by_build.items()}
    for place, n in claims.items():
        where = calls.get(place, {})
        others = sorted(b for b, led in led_by_build.items()
                        if b not in where and place.file in {name(f["path"]) for f in led["file"].values()}
                        and (place.file, place.start) not in unread[b])
        if others:
            found[f"wrong in {', '.join(others)}: {at(place)}"] += 1
        elif n > 1 and place not in calls:
            found[f"extra: {at(place)}"] += 1
    return found


def listed(want, answer):
    """How many of the places that hold calls the answer lists in full, and how many there are."""
    claims = collections.Counter(r["place"] for r in answer["rows"] if r["binding"] in ("boundHere", "pointsHere"))
    calls = [spot for spot in want["spots"] if spot.counts]
    return sum(claims[s.place] == max(s.counts.values()) for s in calls), len(calls)


def settle(found, known):
    """What changed: (findings that aren't known, known ones that are gone)."""
    return sorted((found - known).elements()), sorted((known - found).elements())
