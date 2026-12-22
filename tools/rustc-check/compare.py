"""Compare what rustc compiled with what Trellis answered. Pure functions over parsed rows.

`truth` reads the hand-written cases and checks them against the probe's ledgers, so a mistake in
either one shows. `judge` then compares one Trellis answer with the calls, in both directions.
Places are exact: a call's name token, or the macro invocation it came from. Nothing joins by line
or by overlap.

Evidence that is missing, contradictory or about something else raises `Broken`. README.md lists
every way it can be wrong; test_compare.py and test_check.py break each one.
"""

import collections
import hashlib
import json
import re

Place = collections.namedtuple("Place", "file start end")
# A place an answer must tell of. `counts`: {build: calls there}, empty when it only could be a call.
# `limit`: the limit Trellis states for such a call, or None.
Spot = collections.namedtuple("Spot", "place counts limit")

# What a caller row says of its target. Only `boundHere` is proof; `pointsHere` names this
# function without proof, and the other two don't name it.
BINDINGS = ("boundHere", "pointsHere", "noTarget", "pointsElsewhere")
# What typeck resolved a callee to. Only the first two are calls of a named function.
CLASSES = ("function", "slot", "constructor", "value", "implicit")
# The fields the comparison reads. The probe also writes some for a person to read.
FIELDS = {
    "context": {"package", "manifest", "crate", "root", "types", "test", "triple", "rustc", "cfg"},
    "file": {"id", "path", "hash"},
    "def": {"id", "at"},
    "call": {"class", "target", "to", "at", "source"},
    "impl": {"slot", "item"},
    "trigger": {"at", "cfg"},
    "unread": {"file", "name", "at"},
    "sealed": set(),
}
# `cfg` names the compiler sets and `rustc --print cfg` leaves out on a stable toolchain.
UNPRINTED = re.compile(r"fmt_debug|overflow_checks|relocation_model|ub_checks|target_\w+")
CASE = {"name", "why", "ask", "declared", "calls", "dispatch", "resolved", "implicit", "uncompiled", "unloaded",
        "dropped", "nothing", "shares", "complete"}


class Broken(Exception):
    """The run proves nothing: evidence is missing, stale or contradictory."""


def ledger(lines, where="ledger"):
    """One build's rows, checked whole."""
    rows = [json.loads(line) for line in lines if line.strip()]
    if not rows or rows[0].get("row") != "context":
        raise Broken(f"{where}: no context row")
    if rows[-1].get("row") != "sealed" or sum(r.get("row") == "sealed" for r in rows) != 1:
        raise Broken(f"{where}: not sealed, so the compile or the probe didn't finish")
    out = {"context": rows[0], "file": {}, "def": {}, "call": [], "impl": [], "trigger": [], "unread": []}
    for i, row in enumerate(rows):
        kind = row.get("row")
        if kind not in FIELDS or (kind == "context") != (i == 0):
            raise Broken(f"{where}: unknown row {kind!r}")
        if lacks := FIELDS[kind] - row.keys():
            raise Broken(f"{where}: a {kind} row without {sorted(lacks)}")
        if kind in ("file", "def"):
            if row["id"] in out[kind]:
                raise Broken(f"{where}: two {kind} rows have the ID {row['id']}")
            out[kind][row["id"]] = row
        elif kind not in ("context", "sealed"):
            out[kind].append(row)

    def link(kind, key, row):
        if key not in out[kind]:
            raise Broken(f"{where}: no {kind} {key} for {row}")

    def span(at, row):
        if at is not None:
            link("file", at[0], row)
            if not 0 <= at[1] <= at[2]:
                raise Broken(f"{where}: a range that ends before it starts: {row}")

    for row in out["def"].values():
        span(row["at"], row)
    for row in out["call"]:
        if row["class"] not in CLASSES:
            raise Broken(f"{where}: unknown class {row['class']!r}")
        if row["class"] in ("function", "slot") and row["target"] is None:
            raise Broken(f"{where}: a call the compiler didn't resolve: {row}")
        for key in ("target", "to"):
            if row[key] is not None:
                link("def", row[key], row)
        for key in ("at", "source"):
            span(row[key], row)
    for row in out["impl"]:
        link("def", row["slot"], row)
        link("def", row["item"], row)
    for row in out["trigger"]:
        span(row["at"], row)
    for row in out["unread"]:
        link("file", row["file"], row)
    return out


def identity(expected):
    """What one hand-written `[contexts]` entry says a build is."""
    if extra := expected.keys() - {"package", "crate", "root", "types", "test", "features", "repeats"}:
        raise Broken(f"unknown fields {sorted(extra)} in {expected}")
    test, package = expected.get("test", False), expected.get("package", expected["root"].split("/")[0])
    return (package, expected.get("crate", package), expected["root"],
            tuple(expected.get("types", ["executable"] if test else ["rlib"])), test,
            tuple(sorted(expected.get("features", []))))


def builds(ledgers, expected, name, toolchain):
    """The ledgers by build name, each one a build that was expected, on the toolchain that was.

    `name` turns a path the compiler wrote into the fixture's own. `toolchain` holds the `triple`,
    `rustc` and `cfg` that the compiler itself prints.
    """
    wanted = {identity(c): k for k, c in expected.items()}
    if not wanted or len(wanted) != len(expected):
        raise Broken("no expected build, or two that can't be told apart")
    found = collections.defaultdict(list)
    for led in ledgers:
        c = led["context"]
        cfg = set(c["cfg"])
        features = tuple(sorted(m[1] for x in cfg if (m := re.fullmatch(r'feature="(.*)"', x))))
        key = (c["package"], c["crate"], name(c["root"]), tuple(c["types"]), c["test"], features)
        if key not in wanted:
            raise Broken(f"a build that isn't expected: {key}")
        build = wanted[key]
        if name(c["manifest"]) != c["package"]:
            raise Broken(f"{build}: built from {c['manifest']}")
        if (c["triple"], c["rustc"]) != (toolchain["triple"], toolchain["rustc"]):
            raise Broken(f"{build}: compiled for {c['triple']} by {c['rustc']}")
        own = {f'feature="{f}"' for f in features} | ({"test"} if c["test"] else set())
        own |= {"proc_macro"} if c["types"] == ["procmacro"] else set()
        extra = {x for x in cfg - toolchain["cfg"] - own if not UNPRINTED.fullmatch(x.split("=")[0])}
        if extra or (toolchain["cfg"] | own) - cfg:
            raise Broken(f"{build}: other cfgs than its own: {sorted(extra or (toolchain['cfg'] | own) - cfg)}")
        if not led["file"]:
            raise Broken(f"{build}: an empty ledger")
        found[build].append(led)
    for build, entry in expected.items():
        # Cargo compiles a proc macro once to check it and once to run it: the same facts twice.
        # `repeats` says so; any other build comes once.
        if len(found[build]) != entry.get("repeats", 1):
            raise Broken(f"{len(found[build])} ledgers for {build}, not {entry.get('repeats', 1)}")
        if any(led != found[build][0] for led in found[build]):
            raise Broken(f"{build}: two builds with one description and different facts")
    return {build: found[build][0] for build in expected}


def outside(path):
    """Whether a named path is no source of the fixture: the toolchain's, a dependency's, or a macro's text."""
    return path.startswith(("/", "<"))


def check_sources(led_by_build, sources, name):
    """Every source of the fixture a build read must be there, and be the one Trellis indexed."""
    for build, led in led_by_build.items():
        for row in led["file"].values():
            path = name(row["path"])
            if outside(path):
                continue
            if path not in sources:
                raise Broken(f"{build}: no bytes to check {path} by")
            algorithm, _, digest = row["hash"].partition("=")
            if algorithm not in ("md5", "sha1", "sha256") or hashlib.new(algorithm, sources[path]).hexdigest() != digest:
                raise Broken(f"{build}: {path} changed after it was compiled")


def words(text, word):
    return [m.start() for m in re.finditer(rb"(?<!\w)" + re.escape(word.encode()) + rb"(?!\w)", text)]


def find(sources, file, at, case):
    """The place `[text]` or `[text, name]` spells."""
    if file not in sources:
        raise Broken(f"{case}: no file {file}")
    data = sources[file]
    text = at[0].encode()
    if data.count(text) != 1:
        raise Broken(f"{case}: {at[0]!r} occurs {data.count(text)} times in {file}")
    start = data.index(text)
    if len(at) == 1:
        return Place(file, start, start + len(text))
    names = words(text, at[1])
    if not names:
        raise Broken(f"{case}: {at[1]!r} isn't in {at[0]!r}")
    return Place(file, start + names[-1], start + names[-1] + len(at[1].encode()))


def declared(case, sources):
    """Where the function a case asks about is declared, read from the sources and not from Trellis."""
    path, _, inner = case["ask"].partition("::")
    name = inner.split("::")[-1]
    if "declared" in case:
        return find(sources, path, [case["declared"], name], case["name"])
    hits = list(re.finditer(rb"\bfn\s+(" + re.escape(name.encode()) + rb")\b", sources.get(path, b"")))
    if len(hits) != 1:
        raise Broken(f"{case['name']}: {len(hits)} functions are named {name} in {path}: `declared` must say which")
    return Place(path, *hits[0].span(1))


def inventory(cases, known, expected):
    """The cases and findings a fixture must have, so that a dropped or added one shows by itself."""
    names = [case["name"] for case in cases["case"]]
    if twice := [n for n, c in collections.Counter(names).items() if c > 1]:
        raise Broken(f"two cases are named {twice}")
    here = (len(names), len(cases["contexts"]), sum(known.values()))
    if here != expected:
        raise Broken(f"{here} cases, builds and known findings, not {expected}: check.py must say so too")


def spec(entry, file):
    if isinstance(entry, list):
        entry = {"at": entry}
    if extra := entry.keys() - {"file", "at", "n", "in", "limit", "kept"}:
        raise Broken(f"unknown fields {sorted(extra)} in {entry}")
    return {"file": file, "n": 1, "in": None, "limit": None, "kept": False, **entry}


def probe_place(led, span, name):
    return Place(name(led["file"][span[0]]["path"]), span[1], span[2])


def joined(led_by_build, asked, name):
    """What each build says of the function declared at `asked`: {relation: {place: {build: count}}}.

    - `calls`: the compiler's target is this function, and an expression names a callee. For a
      trait's own declaration, those are the calls no implementation is known for.
    - `dispatch`: a call through a trait that could run it.
    - `resolved`: a call of this trait method that the compiler resolves to one implementation.
    - `implicit`: an operator or a desugaring that runs it, or could. It is no direct call.

    Also whether other functions are at the same place, and whether any build has this one.
    """
    out = {k: collections.defaultdict(collections.Counter) for k in ("calls", "dispatch", "resolved", "implicit")}
    shared = compiled = False
    for build, led in led_by_build.items():
        targets = {i for i, d in led["def"].items() if d["at"] and probe_place(led, d["at"], name) == asked}
        shared |= len(targets) > 1
        compiled |= bool(targets)
        slots = {r["slot"] for r in led["impl"] if r["item"] in targets}
        for call in led["call"]:
            target, to = call["target"], call["to"]
            could = target in slots and to is None
            if call["class"] == "implicit":
                relation = "implicit" if to in targets or target in targets or could else None
            elif call["class"] == "function":
                relation = "calls" if target in targets else None
            elif call["class"] == "slot":
                relation = ("calls" if to in targets or target in targets and to is None else
                            "resolved" if target in targets else "dispatch" if could else None)
            else:
                relation = None
            if relation:
                span = call["at"] or call["source"]
                if span is None:
                    raise Broken(f"{build}: a call of {asked} without a place: {call}")
                out[relation][probe_place(led, span, name)][build] += 1
    return out, shared, compiled


def truth(case, asked, led_by_build, sources, name, repaired=None):
    """What the answer for one case must hold. `asked` is where the function's name is declared.

    `repaired` holds the builds of the workspaces that don't load, made loadable in a copy.
    """
    who = case["name"]
    if extra := case.keys() - CASE:
        raise Broken(f"{who}: unknown fields {sorted(extra)}")
    kinds = [k for k in ("calls", "dispatch", "resolved", "implicit", "uncompiled", "unloaded", "nothing") if case.get(k)]
    if not kinds or ("nothing" in kinds and len(kinds) > 1):
        raise Broken(f"{who}: a case must expect something, or say why nothing")
    own, word = asked.file, sources[asked.file][asked.start:asked.end].decode()
    reads = {b: {name(f["path"]) for f in led["file"].values()} for b, led in led_by_build.items()}
    limits = {}

    def by_hand(entries, reads):
        out = collections.defaultdict(collections.Counter)
        for entry in (spec(e, own) for e in entries):
            place = find(sources, entry["file"], entry["at"], who)
            limits[place] = entry["limit"]
            where = entry["in"] or [b for b in reads if entry["file"] in reads[b]]
            if not where:
                raise Broken(f"{who}: no build compiles {entry['file']}")
            for build in where:
                out[place][build] += entry["n"]
        return out

    # The compiler's own: every call of a function whose name is declared where `asked` is.
    seen, shared, compiled = joined(led_by_build, asked, name)
    hand = {k: by_hand(case.get(k, []), reads) for k in seen}
    for label in seen:
        if hand[label] != seen[label]:
            raise Broken(f"{who}: {label} by hand {show(hand[label])} but rustc compiled {show(seen[label])}")
    if shared != bool(case.get("shares")):
        raise Broken(f"{who}: `shares` must say whether other functions are at the same place")

    never = unread_everywhere(led_by_build, name)
    uncompiled = []
    for entry in (spec(e, own) for e in case.get("uncompiled", [])):
        place = find(sources, entry["file"], entry["at"], who)
        uncompiled.append(place)
        limits[place] = entry["limit"]
        check_uncompiled(who, word, place, entry["kept"], led_by_build, never, sources, name)
    unloaded = []
    if case.get("unloaded"):
        if any(own in r for r in reads.values()):
            raise Broken(f"{who}: a build loads {own}, so the case can't be about a workspace that failed")
        there = {b: {name(f["path"]) for f in led["file"].values()} for b, led in (repaired or {}).items()}
        would, _, compiled = joined(repaired or {}, asked, name)
        hers = by_hand(case["unloaded"], there)
        if hers != would["calls"]:
            raise Broken(f"{who}: unloaded by hand {show(hers)} but the repaired workspace has {show(would['calls'])}")
        unloaded = list(hers)
    if not compiled:
        raise Broken(f"{who}: no build has a function declared at {asked}")
    dropped = [find(sources, e["file"], e["at"], who) for e in (spec(e, own) for e in case.get("dropped", []))]
    inside = lambda place, file, at: place.file == file and place.start <= at < place.end
    for place in dropped:
        if not any(spelled == word and inside(place, file, at) for file, spelled, at in never):
            raise Broken(f"{who}: {place} doesn't drop {word}")
    for file, spelled, at in never:
        if spelled == word and not any(inside(p, file, at) for p in [*hand["calls"], *uncompiled, *dropped]):
            raise Broken(f"{who}: no build compiles {spelled} at {file}:{at}, and the case doesn't say so")
    spots = [Spot(p, dict(c), limits[p]) for p, c in sorted(hand["calls"].items())]
    spots += [Spot(p, {}, "dynamicDispatch") for p in sorted([*hand["dispatch"], *hand["resolved"]])]
    spots += [Spot(p, {}, "implicitCalls") for p in sorted(hand["implicit"])]
    spots += [Spot(p, {}, limits[p]) for p in uncompiled]
    spots += [Spot(p, {}, None) for p in unloaded]
    return {"case": who, "word": word, "spots": spots, "resolved": set(hand["resolved"]),
            "complete": case.get("complete", False)}


def check_uncompiled(who, word, place, kept, led_by_build, never, sources, name):
    """No build may compile the call a case says is left out at `place`."""
    readers = [led for led in led_by_build.values() if place.file in {name(f["path"]) for f in led["file"].values()}]
    if not readers:
        return
    gone = {at for file, _, at in never if file == place.file and place.start <= at < place.end}
    text = sources[place.file][place.start:place.end]
    spelled = {place.start + at for at in words(text, word)}
    if kept:
        # The token is still there, for another use. Then a macro that a `cfg` can cut must hold it.
        cut = all(any(t["cfg"] and probe_place(led, t["at"], name) == place for t in led["trigger"]) for led in readers)
        if not cut or not spelled or spelled & gone:
            raise Broken(f"{who}: {place} isn't a macro with a `cfg` in reach that keeps {word}")
    elif not (spelled & gone if spelled else {place.start + m.start() for m in re.finditer(rb"\b[A-Za-z_]\w*", text)} <= gone):
        raise Broken(f"{who}: some build compiles {place}")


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
    return sorted((f"{p.file}:{p.start}-{p.end}", dict(c)) for p, c in calls.items())


def line_of(sources, place):
    return sources[place.file].count(b"\n", 0, place.start) + 1


def judge(want, answer, led_by_build, sources, name):
    """The findings for one answer: `(kind, place)` strings, each stable from run to run.

    `answer` holds `status`, its `limits`, `candidates` and `gaps` (both `(path, line, cause)`),
    `rows` and `references`. A row is `{"place", "binding"}`; a reference is a `Place`.
    """
    found = collections.Counter()
    status, word = answer["status"], want["word"]
    if status not in ("complete", "textual", "partial"):
        raise Broken(f"{want['case']}: status {status!r}")
    rows = collections.defaultdict(collections.Counter)
    for row in answer["rows"]:
        if row["binding"] not in BINDINGS:
            raise Broken(f"{want['case']}: binding {row['binding']!r}")
        rows[row["place"]][row["binding"]] += 1
    at_place = lambda place: rows.get(place, collections.Counter())
    references = collections.Counter(answer["references"])

    def at(place):
        text = sources[place.file][place.start:place.end].decode(errors="replace").split("\n")[0]
        return f"{place.file}:{line_of(sources, place)} `{text if len(text) < 60 else text[:57] + '...'}`"

    def text_on(path, line):
        return dict(enumerate(sources.get(path, b"").split(b"\n"), 1)).get(line, b"")

    def told(place):
        """Does a `textual` answer say that a call could be at this place, which no row proves?"""
        text = sources[place.file][place.start:place.end]
        spelled = [Place(place.file, place.start + i, place.start + i + len(word.encode())) for i in words(text, word)]
        # `textual` promises only the places that spell the name.
        if not spelled:
            return True
        # Its document is named as spelling it unmeasured, at a line that does.
        if any(path == place.file and cause == "literal" and words(text_on(path, line), word)
               for path, line, cause in answer["candidates"]):
            return True
        # An include of generated code is outside the promise, and its own line is named.
        if place.file.startswith("OUT_DIR/") and any(
                cause == "unverifiedInclude" and b"OUT_DIR" in text_on(path, line)
                and place.file.removeprefix("OUT_DIR/").encode() in text_on(path, line)
                for path, line, cause in answer["gaps"]):
            return True
        # Or each spelling is listed as a caller whose target isn't proven.
        return all(at_place(p).total() > at_place(p)["boundHere"] for p in spelled)

    for spot in want["spots"]:
        place, counts = spot.place, set(spot.counts.values())
        here, n = at_place(place), max(counts, default=0)
        bound = here["boundHere"]
        if n and bound != n:
            kind = ("extra" if bound > n else f"{bound} of {n}" if bound else
                    "unproven" if here["pointsHere"] else
                    "points elsewhere" if here["pointsElsewhere"] else "unbound" if here["noTarget"] else
                    "reference only" if references[place] else "missing")
            found[f"{kind}: {at(place)}"] += 1
        if len(counts) > 1 and (bound or status == "complete"):
            # A row names no build, so no number of rows is right for all of them.
            found[f"builds differ ({', '.join(f'{b} {c}' for b, c in sorted(spot.counts.items()))}): {at(place)}"] += 1
        # `complete` rules out all but proven calls. A row in code no build compiled proves nothing.
        if status == "partial" or (n and bound == n):
            continue
        if status == "textual" and (n and here.total() or told(place)):
            continue
        if spot.limit in answer["limits"]:
            # Allowed today, and still recorded: a promoted answer shows as a new finding.
            found[f"{status} but for {spot.limit}: {at(place)}"] += 1
        else:
            found[f"false {status}: {at(place)}"] += 1

    if want["complete"] and status != "complete":
        found[f"{status}, where it was complete"] += 1

    # The other direction: a row that names this function must be a call of it in every build that
    # compiles the place, and some build must.
    calls = {s.place: s.counts for s in want["spots"] if s.counts}
    unread = {b: {(name(led["file"][r["file"]]["path"]), o) for r in led["unread"] for o in r["at"]}
              for b, led in led_by_build.items()}
    for place in sorted(rows):
        bound, hinted = rows[place]["boundHere"], rows[place]["pointsHere"]
        n = max(calls.get(place, {}).values(), default=0)
        if rows[place].total() > max(n, 1) and bound <= n:
            found[f"repeated: {at(place)}"] += 1
        if not n and not bound and not hinted and sources[place.file][place.start:place.end].decode() != word:
            found[f"another name: {at(place)}"] += 1
        if not bound and not hinted or place in want["resolved"]:
            continue
        compiled = {b for b, led in led_by_build.items()
                    if place.file in {name(f["path"]) for f in led["file"].values()} and (place.file, place.start) not in unread[b]}
        others = sorted(compiled - calls.get(place, {}).keys())
        claim = "wrong" if bound else "wrong hint"
        if others:
            found[f"{claim} in {', '.join(others)}: {at(place)}"] += 1
        elif not compiled:
            found[f"{'uncheckable' if bound else 'uncheckable hint'}: {at(place)}"] += 1
    return found


def listed(want, answer):
    """How many of the places that hold calls the answer proves in full, and how many there are."""
    bound = collections.Counter(r["place"] for r in answer["rows"] if r["binding"] == "boundHere")
    calls = [spot for spot in want["spots"] if spot.counts]
    return sum({bound[s.place]} == set(s.counts.values()) for s in calls), len(calls)


def settle(found, known):
    """What changed: (findings that aren't known, known ones that are gone)."""
    return sorted((found - known).elements()), sorted((known - found).elements())
