#!/usr/bin/env python3
"""Check Trellis's "who calls X" answers against rustc, on the fixtures here. See README.md."""

import argparse
import collections
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
import traceback

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare
from compare import Broken, Place

# What each fixture holds: cases, builds, and findings in its `known.txt`. Changing one takes a change here.
INVENTORY = {"macros": (67, 9, 45), "contexts": (41, 24, 55)}
FIXTURES = tuple(INVENTORY)
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
# The one fixture crate that uses unstable features. The probe allows them in the process that compiles it.
UNSTABLE = "app"
DRIVER = "trellis-rust-analyzer-driver"
PRODUCER = "rust-analyzer"
PAGE = 2
# The reasons a binding gives when its target is certain: a direct call, or one of another package.
PROVED = {"none", "external"}
# What `autoRun` says while a run is on its way. The daemon looks again every 60 seconds at least, so any other state
# that holds for longer than that is its last word.
COMING = {"scheduled", "deferred", "running"}
SETTLED = 90


def run(argv, env, cwd, log, timeout=2400):
    with open(log, "ab") as out:
        try:
            done = subprocess.run([str(a) for a in argv], env=env, cwd=cwd, stdout=subprocess.PIPE, stderr=out, timeout=timeout)
        except subprocess.TimeoutExpired:
            raise Broken(f"{argv[0]} {argv[1]} took more than {timeout}s") from None
        out.write(done.stdout)
    if done.returncode:
        tail = Path(log).read_text(errors="replace")[-3000:]
        raise Broken(f"{argv[0]} {argv[1]} failed ({done.returncode}):\n{tail}")
    return done.stdout.decode()


class Mcp:
    """One MCP session with the built Trellis, on one of its tool sets. Leaving it ends the process."""

    def __init__(self, argv, env, workspace, log, patience=300):
        self.next, self.patience, self.unread = 0, patience, b""
        with open(log, "ab") as errors:
            self.process = subprocess.Popen(argv, env=env, cwd=workspace, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                            stderr=errors)

    def __enter__(self):
        try:
            self.send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                     "clientInfo": {"name": "rustc-check", "version": "1"}}, time.monotonic() + self.patience)
            self.write({"jsonrpc": "2.0", "method": "notifications/initialized"})
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_):
        try:
            self.process.stdin.close()
        except OSError:
            pass
        for stop in (lambda: None, self.process.terminate, self.process.kill):
            stop()
            try:
                self.process.wait(15)
                break
            except subprocess.TimeoutExpired:
                continue
        self.process.stdout.close()

    def write(self, message):
        try:
            self.process.stdin.write(json.dumps(message).encode() + b"\n")
            self.process.stdin.flush()
        except OSError as problem:
            raise Broken(f"the MCP session ended: {problem}") from None

    def line(self, method, deadline):
        while b"\n" not in self.unread:
            left = deadline - time.monotonic()
            if left <= 0 or not select.select([self.process.stdout], [], [], left)[0]:
                raise Broken(f"no answer to {method}")
            more = os.read(self.process.stdout.fileno(), 1 << 16)
            if not more:
                raise Broken(f"the MCP session ended during {method}")
            self.unread += more
        line, _, self.unread = self.unread.partition(b"\n")
        return json.loads(line)

    def send(self, method, params, deadline):
        self.next += 1
        self.write({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})
        while (message := self.line(method, deadline)).get("id") != self.next:
            pass
        return message

    def call(self, tool, **arguments):
        """The tool's answer. It asks again while the tool says to, until the session's patience ends."""
        deadline = time.monotonic() + self.patience
        while True:
            message = self.send("tools/call", {"name": tool, "arguments": {"schemaVersion": 1, **arguments}}, deadline)
            if "error" in message:
                raise Broken(f"{tool} {arguments}: {message['error']}")
            answer = message["result"].get("structuredContent") or json.loads(message["result"]["content"][0]["text"])
            if "error" not in answer:
                return answer
            if not answer["error"].get("retryable") or time.monotonic() > deadline:
                raise Broken(f"{tool} {arguments}: {answer['error']}")
            time.sleep(1)


def token(document, span, text, sources):
    """The name token of a callee: the last identifier of the path it spells."""
    data = sources[document][span["start"]:span["end"]]
    if data.decode() != text:
        raise Broken(f"{document}: a row's text {text!r} isn't at its range")
    last = list(re.finditer(r"\w+", re.sub(r"::<.*>$", "", text, flags=re.S)))[-1]
    start = span["start"] + len(text[:last.start()].encode())
    return Place(document, start, start + len(last[0].encode()))


# What can stand between an attribute and its item: other attributes, with a bracket in them or in a string, and comments.
BETWEEN = rb'(?:\s|//[^\n]*\n|#\[(?:"(?:\\.|[^"\\])*"|\[[^\]]*\]|[^\]"\[])*\])*'
ITEM = re.compile(BETWEEN + rb"(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum|union|trait|mod|fn)\s+(\w+)")


def annotated(source, after):
    """The name of the item that an attribute or derive ending at `after` stands on."""
    if not (item := ITEM.match(source, after)):
        raise Broken(f"no item after {after}")
    return dict(zip(("start", "end"), item.span(1)))


def reference(item):
    return Place(item["document"]["path"], item["range"]["start"], item["range"]["end"])


# Every field of a caller row and of its binding. The check holds each of them to the others and to
# the page's evidence. `list` describes the caller's own list of calls, and says nothing of this one.
ROW = {"binding", "bindingMatch", "boundaryReason", "callId", "calleeRange", "calleeText", "callerDisplayKey", "callerRole",
       "disposition", "doc", "evidenceTier", "freshness", "historicalFreshness", "lines", "matchedBy", "ownerSyntaxId",
       "projection", "range", "semanticBasisRef", "staleBecause", "targetId"}
BINDING = {"callId", "candidates", "declaredTarget", "dispatch", "join", "possibleDispatch", "possibleDispatchComplete",
           "provenanceId", "resolution", "staleTarget"}
DISPLAY = {"list"}
# What a row of either kind says of where its call is written (#1852, #1855): `true`, or the field isn't there.
MARKS = {"inMacro", "inClosure"}
# Stands for a mark that a row doesn't have. No value of an answer is equal to it.
ABSENT = object()
# A call that rust-analyzer found in a macro, and Trellis has no call of its own for (#1690). It is listed and never counted.
CALL = {"calleeText", "callerLookupKey", "callerRole", "document", "evidenceTier", "expansion", "freshness", "lines", "origin",
        "ownerSyntaxId", "projection", "provenanceId", "range", "revisionId", "targetDocument", "targetSyntaxId", "use"}


def opening(source, end):
    """Where the bracket opens that closes just before `end`. The fixtures have no bracket in a string there."""
    pairs, depth = {b")": b"(", b"]": b"[", b">": b"<"}, 0
    close = source[end - 1:end]
    for i in range(end - 1, -1, -1):
        depth += {close: 1, pairs[close]: -1}.get(source[i:i + 1], 0)
        if not depth:
            return i
    raise Broken(f"no {pairs[close]} before {end}")


# What can stand right before an operand, and is no part of it.
KEYWORDS = set(b"as async await box break const do dyn else for if in let loop match move mut ref return static unsafe where while yield".split())


def call_start(source, at):
    """Where the call starts whose callee starts at `at`: with its receiver, or the path before its name."""
    back = lambda i: len(source[:i].rstrip())
    while True:
        end = back(at)
        if source[end - 2:end] == b"::":
            end = back(end - 2)
        elif source[end - 1:end] == b"." and source[end - 2:end] != b"..":
            end = back(end - 1)
            while source[end - 1:end] == b"?":
                end = back(end - 1)
        else:
            return at
        # One operand: a name or a literal, and any arguments, index or type arguments right after it.
        at = end
        while source[at - 1:at] in (b")", b"]", b">"):
            at = opening(source, at)
            at -= 2 * (source[at - 2:at] == b"::")
        word = re.search(rb'(?:"[^"]*"|(?:(?:r#)?\w+!?)?)$', source[:at])
        # `return(x)` calls nothing: a keyword before a bracket isn't part of the operand.
        if word[0].rstrip(b"!") not in KEYWORDS:
            at = word.start()
        apart = re.search(rb"([\w#]+)\s+$", source[:at])
        if at == end or word[0] == b"" and apart and apart[1] not in KEYWORDS:
            raise Broken(f"what is before {end} isn't an operand this check knows: {source[max(0, end - 40):end]}")


def call_end(source, at):
    """Where the first argument list from `at` on ends. The fixtures have no parenthesis in a string there."""
    depth = 0
    for i in range(at, len(source)):
        depth += {40: 1, 41: -1}.get(source[i], 0)
        if source[i] == 41 and not depth:
            return i + 1
        depth = max(depth, 0)
    return None


def in_macro(source, span):
    """Whether the call at `span` is written in the arguments of a macro call. The fixtures have no bracket in a string there."""
    for call in re.finditer(rb"((?:r#)?\w+)!\s*[(\[{]", source[:span["start"]]):
        # `if!(f())` negates a value, and calls no macro.
        if call[1] in KEYWORDS:
            continue
        depth = 0
        for i in range(call.end() - 1, len(source)):
            depth += (source[i] in b"([{") - (source[i] in b")]}")
            if not depth:
                break
        if depth:
            raise Broken(f"no end of the macro call at {call.start()}: {source[call.start():call.start() + 40]}")
        if span["end"] <= i:
            return True
    return False


# The causes that keep an answer below `textual` (#1795); any cause keeps it below `complete`.
BLOCKING = {"unread", "include", "alias", "name", "bounds"}
CAUSES = BLOCKING | {"literal", "unverifiedInclude", "included", "macroText"}


class Asker:
    """Reads both forms of an answer, every page at one pin, and checks each page's own numbers.

    `producer` is the run the answers must come from: its `producerId` and `revisionId`. The run by hand has the
    same two, so `by_hand` is what tells them apart: the hashes of the artifacts it imported.
    `expansions` are the compiler's own.
    """

    def __init__(self, mcp, explorer, basis, sources, producer, by_hand, expansions):
        self.mcp, self.explorer, self.basis, self.sources, self.producer, self.expansions = mcp, explorer, basis, sources, producer, expansions
        self.by_hand, self.artifact = by_hand, None
        self.asked, self.containers = {}, None

    def pinned(self, answer, documents):
        basis = answer.get("evidenceBasis") or answer.get("basis")
        if basis != self.basis or answer["catchingUp"]:
            raise Broken(f"an answer from {basis}, not from the checked {self.basis}")
        for doc in documents:
            path = doc["document"]["path"]
            if path not in self.sources:
                raise Broken(f"{path}: Trellis answered from a file the checkout doesn't have")
            if doc["contentHash"] != hashlib.sha256(self.sources[path]).hexdigest():
                raise Broken(f"{path}: Trellis answered from other bytes than rustc compiled")

    def produced(self, data):
        """The answer's semantic evidence comes from the checked run, and none of it is older."""
        for basis in data["semanticBases"]:
            here = {k: basis[k] for k in self.producer}
            if here != self.producer:
                raise Broken(f"evidence from {here}, not from the checked run's {self.producer}")
            self.imported(basis)
        if data["semanticDocuments"]:
            raise Broken(f"evidence from an older basis: {data['semanticDocuments']}")

    def imported(self, basis):
        """The evidence is of the one artifact that the driver's run imported, and not of one from the run by hand."""
        artifact = basis["artifactHash"]
        if artifact in self.by_hand:
            raise Broken(f"evidence from the batch of the run by hand, artifact {artifact}, not from the driver's")
        self.artifact = self.artifact or artifact
        if artifact != self.artifact:
            raise Broken(f"evidence from two artifacts, {self.artifact} and {artifact}")

    def declaration(self, case):
        """The function a case asks about: its ID, and where its name is declared, as the sources say."""
        asked = compare.declared(case, self.sources)
        answer = self.mcp.call("trellis_find_symbols", query=case["ask"].split("::")[-1], limit=50)
        documents = answer["data"]["documents"]
        self.pinned(answer, documents)
        hits = [s["symbolId"] for s in answer["data"]["symbols"] if s["stableLookupKey"] == case["ask"] and asked == Place(
                documents[s["doc"]]["document"]["path"], s["nameRange"]["start"], s["nameRange"]["end"])]
        if len(hits) != 1:
            raise Broken(f"{case['name']}: Trellis has {len(hits)} functions {case['ask']} at {asked}")
        self.asked[hits[0]] = asked.file
        return hits[0], asked

    def proven(self, symbol, row, data):
        """What a row says of its call must follow from the binding it shows, and that from its evidence.

        Each field is compared with what the others make it, so a row can't claim what its binding
        denies. A field that isn't in ROW, MARKS, BINDING or DISPLAY is one nobody has decided about.
        """
        binding, call, doc = row["binding"], row["callId"], data["documents"][row["doc"]]
        if row.keys() - DISPLAY - MARKS != ROW or binding is not None and binding.keys() != BINDING:
            raise Broken(f"a row with other fields than this check knows: {row}")
        path, source, span, callee = doc["document"]["path"], self.sources[doc["document"]["path"]], row["range"], row["calleeRange"]
        if span["start"] != call_start(source, callee["start"]) or span["end"] != call_end(source, callee["end"]):
            raise Broken(f"{call}: {span} isn't the extent of the call at {callee}")
        want = {"matchedBy": "name", "staleBecause": [], "projection": None, "freshness": "fresh",
                "lines": {k: source.count(b"\n", 0, span[k]) + 1 for k in ("start", "end")}}
        if binding is None:
            want |= {"bindingMatch": "noTarget", "boundaryReason": "missingEvidence", "disposition": "unresolved", "targetId": None,
                     "evidenceTier": "syntax", "historicalFreshness": None, "semanticBasisRef": None}
            return self.agree(call, row, want)

        target, resolution = binding["declaredTarget"], binding["resolution"]
        internal = target is not None and target["kind"] == "internal"
        if resolution != "resolved":
            reason = resolution
        else:
            reason = "none" if binding["dispatch"] in ("direct", "constructor") else "dispatch"
        names = internal and target["syntaxId"] == symbol
        tag = "noTarget" if target is None else "pointsElsewhere" if not names else "boundHere" if reason == "none" else "pointsHere"
        self.agree(call, row, want | {
            "bindingMatch": tag, "boundaryReason": reason, "disposition": resolution, "evidenceTier": "semantic",
            "historicalFreshness": "fresh", "targetId": target["syntaxId"] if internal else None})
        # The measured call that the producer's occurrence was joined to: by its name, or by the whole call.
        kind = binding["join"]["anchor"]["kind"]
        anchor = {"document": doc["document"], "contentHash": doc["contentHash"], "revisionId": self.producer["revisionId"],
                  "kind": kind, "range": {"callee": callee, "invocation": span}.get(kind)}
        want = {"callId": call, "join": {"anchor": anchor, "status": "exact", "candidateIds": [call], "diagnostic": None},
                "staleTarget": False if internal else None, "possibleDispatchComplete": False}
        if resolution != "ambiguous":
            want["candidates"] = []
        if reason == "none":
            want["possibleDispatch"] = []
        if names:
            want["declaredTarget"] = {"kind": "internal", "syntaxId": symbol, "revisionId": self.producer["revisionId"],
                                      "document": {**doc["document"], "path": self.asked[symbol]}}
        self.agree(call, binding, want)
        if ({"resolved": internal, "external": target is not None and not internal}.get(resolution, target is None) is not True
                or resolution == "ambiguous" and not binding["candidates"]):
            raise Broken(f"{call}: {resolution}, with the target {target} and candidates {binding['candidates']}")

        proofs = [p for p in data["provenance"] if p["id"] == binding["provenanceId"]]
        # `produced` has checked each basis that is there.
        bases = [b["ref"] for b in data["semanticBases"] if b["ref"] == row["semanticBasisRef"]]
        if len(proofs) != 1 or len(bases) != 1 or proofs[0]["basisRef"] != bases[0]:
            raise Broken(f"a {tag} row without its evidence: {call}")
        self.own(proofs[0], path)
        self.agree(call, proofs[0], {"document": doc["document"], "evidenceKind": "semanticReference"})

    @staticmethod
    def agree(call, has, want):
        if odd := {k: (has[k], v) for k, v in want.items() if has[k] != v or type(has[k]) is not type(v)}:
            raise Broken(f"{call}: what a row says doesn't agree with the rest of it, as (is, must be): {odd}")

    def marked(self, call, row, macro, caller):
        """A row says that its call is in a macro call, or runs in a closure, exactly when it does."""
        want = {"inMacro": macro, "inClosure": caller["kind"] == "anonymousFunction"}
        self.agree(call, {k: row.get(k, ABSENT) for k in want}, {k: is_so or ABSENT for k, is_so in want.items()})

    def scopes(self):
        """Every declaration of the index that can run code, by ID.

        No tool lists a whole file. A search matches a part of an ID too, so each prefix is asked for
        until its answer isn't cut.
        """
        if self.containers is None:
            self.containers, ask = {}, ["sid:v1:"]
            while ask:
                prefix = ask.pop()
                answer = self.mcp.call("trellis_find_symbols", query=prefix, limit=50, expectedBasis=self.basis)
                documents = answer["data"]["documents"]
                self.pinned(answer, documents)
                if answer["truncated"]:
                    ask += [prefix + digit for digit in "0123456789abcdef"]
                    continue
                self.containers |= {s["symbolId"]: {**s, "path": documents[s["doc"]]["document"]["path"]}
                                    for s in answer["data"]["symbols"] if s["kind"] in compare.CONTAINERS}
        return self.containers

    def owner(self, row, path):
        """The caller a row names is the innermost declaration around the call that can run code."""
        call, call_id, named = row["range"], row["callId"], self.scopes().get(row["ownerSyntaxId"])
        around = lambda outer, inner: outer["start"] <= inner["start"] and inner["end"] <= outer["end"]
        if (named is None or (named["path"], named["displayKey"], named["role"]) != (path, row["callerDisplayKey"], row["callerRole"])
                or not around(named["range"], call)):
            raise Broken(f"{call_id}: the caller {row['callerDisplayKey']}, {row['ownerSyntaxId']}, isn't one around the call: {named}")
        here = [s for s in self.scopes().values() if s["path"] == path and around(s["range"], call)]
        if nearer := [s["displayKey"] for s in here if s["range"] != named["range"] and around(named["range"], s["range"])]:
            raise Broken(f"{call_id}: the caller is {row['callerDisplayKey']}, but {nearer} is nearer to the call")
        # A function in no other function, closure or method. Any other caller is also written by hand.
        plain = [s["symbolId"] for s in here if s["kind"] in ("function", "method", "constructor", "anonymousFunction")] == [
            named["symbolId"]] and named["kind"] in ("function", "method")
        return {"kind": named["kind"], **named["range"], "plain": plain}

    def lookup_key(self, named):
        """The key a producer call gives its caller: a closure has that of its nearest named function, if one is around it."""
        if named["kind"] != "anonymousFunction":
            return named["stableLookupKey"]
        around = [s for s in self.scopes().values() if s["path"] == named["path"] and s["kind"] in ("function", "method", "constructor")
                  and s["range"]["start"] <= named["range"]["start"] and named["range"]["end"] <= s["range"]["end"]]
        return max(around, key=lambda s: s["range"]["start"])["stableLookupKey"] if around else None

    def own(self, proof, path):
        """One proof is the checked run's, fresh, and of these bytes."""
        if ({k: proof[k] for k in self.producer} != self.producer or proof["freshness"] != "fresh"
                or proof["document"]["path"] != path or proof["contentHash"] != hashlib.sha256(self.sources[path]).hexdigest()):
            raise Broken(f"evidence that isn't the checked run's for {path}: {proof}")

    def rows(self, symbol, data, native, rows):
        """Adds one page's caller rows, whose tags the page also counts."""
        tags, documents = collections.Counter(), data["documents"]
        for row in native:
            path = documents[row["doc"]]["document"]["path"]
            self.proven(symbol, row, data)
            tags[row["bindingMatch"]] += 1
            if row["callId"] in rows:
                raise Broken(f"one row twice: {row}")
            caller = self.owner(row, path)
            self.marked(row["callId"], row, in_macro(self.sources[path], row["range"]), caller)
            rows[row["callId"]] = {"place": token(path, row["calleeRange"], row["calleeText"], self.sources),
                                   "binding": row["bindingMatch"], "reason": row["boundaryReason"], "call": row["callId"],
                                   "caller": caller}
        return tags

    def produced_calls(self, symbol, items, provenance, calls):
        """Adds one page's producer calls: each of this function, by its evidence, and by its innermost caller."""
        for row in items:
            path, source, said = row["document"]["path"], self.sources[row["document"]["path"]], f"a producer call {row['range']}"
            if row.keys() - DISPLAY - MARKS != CALL or row["targetSyntaxId"] != symbol:
                raise Broken(f"{said}: other fields than this check knows, or another function: {row}")
            proofs = [p for p in provenance if p["id"] == row["provenanceId"]]
            if len(proofs) != 1:
                raise Broken(f"{said}: without its evidence: {row}")
            self.own(proofs[0], path)
            self.own({**proofs[0], **proofs[0]["basis"]}, path)
            self.imported(proofs[0]["basis"])
            self.agree(said, proofs[0], {"document": row["document"], "evidenceKind": "semanticReference"})
            self.agree(said, row, {
                "evidenceTier": "producer", "use": "call", "freshness": "fresh", "projection": None, "origin": "trellisRun",
                "revisionId": self.producer["revisionId"], "targetDocument": {**row["document"], "path": self.asked[symbol]},
                "lines": {k: source.count(b"\n", 0, row["range"][k]) + 1 for k in ("start", "end")}})
            expansion = row["expansion"]
            kind, trigger, origin = expansion["trigger"]["kind"], expansion["trigger"]["range"], expansion["origin"]
            place, at = (Place(path, r["start"], r["end"]) for r in (row["range"], trigger))
            macros, written = self.expansions.get(at, set()), origin == "source"
            bang = {m for m in macros if m.endswith("!") and re.match(rb"[\w:]+!", source[at.start:at.end])}
            ran = {"macroInvocation": bang, "attribute": macros - bang - {"derive"}, "derive": macros - bang - {"derive"}}.get(kind)
            # A name that the source writes is in what expanded. A call without one is at what expanded: the macro, the
            # attribute, or all of `#[derive(...)]`, where the trigger is the one trait.
            there = (at.start <= place.start < place.end <= at.end if written else place == at if kind != "derive" else
                     place.start < at.start < at.end < place.end and "derive" in self.expansions.get(place, ()))
            if not ran or not there or origin not in ("source", "definitionBody", "generated") or not written and row["calleeText"] is not None:
                raise Broken(f"{said}: not where the compiler expanded a {kind}, or not as such a row is: {row}")
            key = json.dumps([row["document"], row["range"]], sort_keys=True)
            if key in calls:
                raise Broken(f"one producer call twice: {row}")
            named = self.scopes().get(row["ownerSyntaxId"], {})
            # An attribute isn't in the item it stands on, which is the caller.
            of_item = not written and kind != "macroInvocation"
            near = annotated(source, row["range"]["end"]) if of_item else row["range"]
            caller = self.owner({**row, "range": near, "callId": said, "callerDisplayKey": named.get("displayKey")}, path)
            self.marked(said, row, written and kind == "macroInvocation", caller)
            if row["callerLookupKey"] != (called := self.lookup_key(named)):
                raise Broken(f"{said}: the caller {row['callerLookupKey']} isn't {called}")
            calls[key] = {"binding": "producerCall", "call": key, "caller": caller, "line": row["lines"]["start"] if written else None}
            if written:
                calls[key]["place"] = token(path, row["range"], row["calleeText"], self.sources)
                continue
            # The source says which item it is, so nobody has to.
            caller["plain"] |= of_item
            calls[key] |= {"place": place, "made": {
                "at": at, "for": Place(path, caller["start"], caller["end"]) if kind == "derive" else None}}

    @staticmethod
    def counted(symbol, tags, meta):
        said = {tag: meta["bindingMatches"][tag] for tag in compare.BINDINGS}
        said["pointsElsewhere"] -= meta.get("pointsElsewhereOmitted", 0)
        if said != {tag: tags[tag] for tag in compare.BINDINGS}:
            raise Broken(f"{symbol}: a page counts {said} and lists {dict(tags)}")

    def references(self, symbol, items, provenance, references):
        for item in items:
            proofs = [p for p in provenance if p["id"] == item["provenanceId"]]
            if item["targetSyntaxId"] != symbol or len(proofs) != 1:
                raise Broken(f"a reference to another function, or without its evidence: {item}")
            self.own(proofs[0], item["document"]["path"])
            self.agree(f"a reference {item['range']}", proofs[0], {"document": item["document"], "evidenceKind": "semanticReference"})
            self.own({**proofs[0], **proofs[0]["basis"]}, item["document"]["path"])
            self.imported(proofs[0]["basis"])
            key = json.dumps([item["document"], item["range"], item["provenanceId"]], sort_keys=True)
            if key in references:
                raise Broken(f"one reference twice: {item}")
            references[key] = reference(item)

    @staticmethod
    def steady(before, completeness, total):
        """What each page says of the whole relation. The answer takes it from the last page."""
        now = {k: completeness[k] for k in ("gapDocuments", "causes", "gaps", "gapCandidates", "unverifiedIncludes", "limits")}
        now["total"] = total
        if before not in (None, now):
            raise Broken(f"two pages of one answer say {before} and {now}")
        return now

    @staticmethod
    def following(offset, page, size, more):
        """The next page's offset. Pages must follow each other without a gap. `more`: what the page says."""
        after = page["nextOffset"]
        if page["offset"] != offset or after is not None and (after != offset + size or not size):
            raise Broken(f"a page of {size} rows from {page['offset']} to {after}, asked for {offset}")
        if more and after is None:
            raise Broken("a last page that says there are more calls")
        return after

    def standalone(self, symbol):
        rows, calls, references, offset, whole = {}, {}, {}, 0, None
        while offset is not None:
            answer = self.mcp.call("trellis_incoming_calls", symbolId=symbol, limit=PAGE, offset=offset,
                                   expectedBasis=self.basis)
            data, more = answer["data"], answer["data"]["completeness"]["truncated"]
            if data["symbolId"] != symbol:
                raise Broken(f"asked for {symbol}, answered for {data['symbolId']}")
            self.pinned(answer, data["documents"])
            self.produced(data)
            items = data["references"]["items"]
            made = [row for row in data["callers"] if row["evidenceTier"] == "producer"]
            native = [row for row in data["callers"] if row["evidenceTier"] != "producer"]
            if data["callers"] != native + made or data["producerCalls"]["omitted"] != data["producerCalls"]["total"] - len(made):
                raise Broken(f"{symbol}: producer calls before others, or miscounted: {data['producerCalls']}")
            self.counted(symbol, self.rows(symbol, data, native, rows), data)
            self.produced_calls(symbol, made, data["producerCalls"]["provenance"], calls)
            self.references(symbol, items, data["references"]["provenance"], references)
            total = data["producerCalls"]["total"], data["references"]["total"]
            whole = self.steady(whole, data["completeness"], total)
            offset = self.following(offset, data["page"], len(data["callers"]) + len(items), more)
            if offset is not None and not more:
                raise Broken(f"a page that says nothing follows, and goes on at {offset}")
        if total != (len(calls), len(references)):
            raise Broken(f"{symbol}: {total} producer calls and references, and its pages hold {len(calls)} and {len(references)}")
        return self.answer(symbol, rows, calls, references, data, data["completeness"], sum(total))

    def explore(self, symbol):
        """The same relation as an Explore section."""
        rows, made, references, offset, whole = {}, {}, {}, 0, None
        while offset is not None:
            answer = self.explorer.call("trellis_explore", target=symbol, aspects=["callers"], detail="full", limit=PAGE,
                                        offset=offset, expectedBasis=self.basis)
            [section] = answer["data"]["sections"]
            native, tagged = section["meta"]["native"], section["rows"]
            if native["root"]["symbolId"] != symbol:
                raise Broken(f"asked for {symbol}, and Explore answered for {native['root']['symbolId']}")
            if odd := {t["type"] for t in tagged} - {"incoming_call", "producerCalls", "references"}:
                raise Broken(f"{symbol}: Explore lists rows of an unknown type, {sorted(odd)}")
            self.pinned(answer, native["documents"])
            self.produced(native)
            calls = [t["row"] for t in tagged if t["type"] == "incoming_call"]
            meta, completeness = native["incoming"], native["incoming"]["completeness"]
            self.counted(symbol, self.rows(symbol, native, calls, rows), meta)
            self.produced_calls(symbol, [t["row"] for t in tagged if t["type"] == "producerCalls"],
                                section["meta"]["referenceProvenance"] or [], made)
            self.references(symbol, [t["row"] for t in tagged if t["type"] == "references"], section["meta"]["referenceProvenance"] or [], references)
            whole = self.steady(whole, completeness, section["page"]["total"])
            more = completeness["truncated"]
            offset = self.following(offset, section["page"], len(tagged), more)
            if offset is not None and not more:
                raise Broken(f"a page that says nothing follows, and goes on at {offset}")
        return self.answer(symbol, rows, made, references, meta, completeness, section["page"]["total"] - len(rows))

    @staticmethod
    def answer(symbol, rows, calls, references, meta, completeness, total):
        """One answer from all its pages. The last page's own counts and status must agree with them."""
        bound = sum(row["binding"] == "boundHere" for row in rows.values())
        unproven, omitted = len(rows) - bound, meta.get("pointsElsewhereOmitted", 0)
        causes = {c["cause"]: c["count"] for c in completeness["causes"]}
        if (completeness["boundSites"], total) != (bound, len(calls) + len(references)):
            raise Broken(f"{symbol}: the answer counts {completeness['boundSites']} bound calls and {total} producer rows, "
                         f"but its pages hold {bound} and {len(calls) + len(references)}")
        if not unproven <= completeness["unprovenSites"] <= unproven + omitted:
            raise Broken(f"{symbol}: the answer counts {completeness['unprovenSites']} unproven calls, lists {unproven} "
                         f"and leaves out {omitted}")
        if causes.keys() - CAUSES or len(causes) != len(completeness["causes"]) or sum(causes.values()) != completeness["gapDocuments"]:
            raise Broken(f"{symbol}: {completeness['gapDocuments']} documents with gaps, and causes {causes}")
        status = ("complete" if not completeness["unprovenSites"] and not completeness["gapDocuments"] else
                  "partial" if BLOCKING & causes.keys() else "textual")
        if completeness["status"] != status:
            raise Broken(f"{symbol}: its own counts make it {status}, and it says {completeness['status']}")
        # The sample names each document with such an include while it has room, which is three places.
        includes = completeness["unverifiedIncludes"]
        shown = sum(gap["cause"] == "unverifiedInclude" for gap in completeness["gaps"])
        if includes < causes.get("unverifiedInclude", 0) or shown != includes and (shown > includes or len(completeness["gaps"]) < 3):
            raise Broken(f"{symbol}: {includes} unverified includes, {shown} shown, and causes {causes}")
        lines = {(row["place"].file, row.pop("line")) for row in calls.values()}
        if odd := [g for g in completeness["gapCandidates"] if g.get("producerCall") and (g["path"], g["line"]) not in lines]:
            raise Broken(f"{symbol}: marked as a producer call, and none is listed there: {odd}")
        places = lambda kind: sorted((g["path"], g["line"], g["cause"], g.get("region")) for g in completeness[kind])
        return {"status": status, "limits": sorted(completeness["limits"]), "gaps": places("gaps"),
                "candidates": places("gapCandidates"), "left out": completeness["unprovenSites"] - unproven,
                "rows": sorted([*rows.values(), *calls.values()], key=str),
                "references": sorted(references.values())}


def same_relation(answer, explored):
    """Whether Explore lists what the classic answer does, and the callers that one counts and leaves out (#1783).

    Those are unproven callers that point elsewhere. Explore leaves out only the proven ones, so it has none left.
    """
    extra = [row for row in explored["rows"] if row not in answer["rows"]]
    as_classic = {**explored, "rows": [row for row in explored["rows"] if row in answer["rows"]], "left out": len(extra)}
    return (not explored["left out"] and as_classic == answer
            and all(row["binding"] == "pointsElsewhere" and row["reason"] not in PROVED for row in extra))


def materialize(fixture, into):
    """The fixture's workspace, as a Git checkout: each file here has `.in` after its real name."""
    for source in sorted((HERE / "fixtures" / fixture).rglob("*.in")):
        target = into / source.relative_to(HERE / "fixtures" / fixture).with_suffix("")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    git = ["git", "-c", "user.name=rustc-check", "-c", "user.email=rustc-check@localhost", "-c", "commit.gpgsign=false"]
    for argv in (["init", "-q", "."], ["add", "-A"], ["commit", "-qm", fixture]):
        subprocess.run([*git, *argv], cwd=into, check=True, stdout=subprocess.DEVNULL)


def compile_with_probe(tools, cwd, work, called, *how):
    """Compile every target with the probe and return the ledgers."""
    out = work / called
    out.mkdir()
    env = {**tools["env"], "RUSTC_WORKSPACE_WRAPPER": str(tools["probe"]), "RUSTC_CHECK_OUT": str(out),
           "RUSTC_CHECK_UNSTABLE": UNSTABLE, "CARGO_TARGET_DIR": str(work / "target"),
           tools["library path"]: str(tools["sysroot"] / "lib")}
    run(["cargo", "check", *how, "--workspace", "--all-targets"], env, cwd, work / "compile.log")
    return [compare.ledger(p.read_text().splitlines(), p.name) for p in sorted(out.iterdir())]


def repair(broken, tools, workspace, work):
    """The ledgers of a workspace that must not load, compiled in a copy that has what it lacks.

    It must fail for want of that one crate and nothing else, so the copy shows what it would compile.
    """
    metadata = ["cargo", "metadata", "--offline", "--format-version=1"]
    loads = subprocess.run(metadata, env=tools["env"], cwd=workspace / broken["workspace"], capture_output=True, text=True,
                           timeout=120)
    if loads.returncode == 0 or f"for dependency `{broken['lacks']}`" not in loads.stderr:
        raise Broken(f"{broken['workspace']}: it must fail to load for want of {broken['lacks']}: {loads.stderr}")
    copy = work / "repaired"
    shutil.copytree(workspace, copy, ignore=shutil.ignore_patterns(".git", ".trellis"))
    lacking = copy / broken["lacks"]
    (lacking / "src").mkdir(parents=True)
    (lacking / "Cargo.toml").write_text(f'[package]\nname = "{broken["lacks"]}"\nversion = "0.0.0"\nedition = "2024"\n')
    (lacking / "src" / "lib.rs").write_text("")
    return compile_with_probe(tools, copy / broken["workspace"], work, "repaired-ledgers", "--offline")


CONFIG = """[auto.rust-analyzer]
enabled = true
resident = true
quietSecs = 2
minIntervalSecs = 5
batteryGate = false
loadGate = false
"""


def index(tools, env, workspace, work):
    """Index the workspace and import what the driver emits for it: that run, and the artifacts of the one by hand."""
    log, trellis = work / "trellis.log", tools["trellis"]
    producer = ["--workspace", workspace, "--producer", "rust-analyzer", "--trust", "trusted"]
    run([trellis, "index", "--workspace", workspace], env, workspace, log)
    plan = json.loads(run([trellis, "producer", "plan", *producer], env, workspace, log))
    # A run by hand approves the producer and uses rust-analyzer's own command. The daemon follows its
    # import with one run of the driver on the same sources (#1834), so nothing is edited: an edit would
    # supersede that run.
    manual = json.loads(run([trellis, "producer", "run", *producer, "--plan-sha256", plan["planSha256"]], env, workspace, log))
    by_hand = {artifact["artifactHash"] for artifact in manual["import"]["report"]["artifacts"]}
    if not by_hand:
        raise Broken("the run by hand names no artifact, so its batch can't be told from the driver's")
    started = since = time.monotonic()
    state = None
    while time.monotonic() - started < 600:
        time.sleep(2)
        if latest := resident_run(tools, env, workspace, work):
            return latest, by_hand
        automatic = status(tools, env, workspace, work)[1]["autoRun"]
        if state != (state := (automatic["state"], automatic["reason"])):
            since = time.monotonic()
        if state[0] not in COMING and time.monotonic() - since > SETTLED:
            break
    raise Broken(f"the driver's run never came: automatic runs are {state[0]}, reason: {state[1]}")


def status(tools, env, workspace, work):
    """What `producer status` says of the whole checkout, and of rust-analyzer."""
    now = json.loads(run([tools["trellis"], "producer", "status", "--workspace", workspace], env, workspace, work / "trellis.log", 60))
    return now, next(p for p in now["producers"] if p["name"] == PRODUCER)


def resident_run(tools, env, workspace, work):
    """The driver's last run, once it is imported for the sources Trellis has now; None before that."""
    now, producer = status(tools, env, workspace, work)
    last = producer["lastRun"]
    if last["origin"] == "manual" or last["finishedAt"] is None:
        return None
    record = json.loads(run([tools["trellis"], "producer", "status", "--workspace", workspace, "--run", last["runId"]], env, workspace,
                            work / "trellis.log", 60))["run"]
    if record["outcome"] != "imported" or not re.match(r"resident: (full|delta)", record["resident"] or ""):
        raise Broken(f"the driver's run: {json.dumps(record, indent=1)}")
    if record["sourceRevision"] != now["head"]["sourceRevision"]:
        return None
    return {"runId": last["runId"], "sourceRevision": record["sourceRevision"]}


def read_sources(ledgers, workspace, name):
    """The bytes of every fixture source: those a build read, and every tracked file."""
    tracked = subprocess.run(["git", "ls-files", "-z"], cwd=workspace, check=True, capture_output=True).stdout
    paths = [workspace / p for p in filter(None, tracked.decode().split("\0"))]
    paths += [Path(row["path"]) for led in ledgers for row in led["file"].values() if not compare.outside(name(row["path"]))]
    called = {}
    for path in paths:
        if called.setdefault(name(str(path)), path) != path:
            raise Broken(f"two files are named {name(str(path))}")
    return {one: path.read_bytes() for one, path in called.items()}


def unchanged(before, after):
    """Nothing moved while the answers were read. One without rows names no document, so it can't show this."""
    if moved := [what for what in before if before[what] != after[what]]:
        raise Broken(f"changed while the answers were read: {', '.join(moved)}")


def check(fixture, tools, work):
    """The findings of one fixture."""
    started = time.monotonic()
    workspace = (work / "checkout").resolve()
    workspace.mkdir(parents=True)
    materialize(fixture, workspace)
    (workspace / ".trellis").mkdir()
    (workspace / ".trellis" / "producers.toml").write_text(CONFIG)
    cases = tomllib.loads((HERE / "fixtures" / fixture / "cases.toml").read_text())
    compare.inventory(cases, known(fixture), INVENTORY[fixture])
    output = re.compile(r".*/target/debug/build/[^/]+/out/")
    roots = f"{workspace}/", f"{work.resolve()}/repaired/"

    def name(path):
        for root in roots:
            path = path.removeprefix(root)
        return output.sub("OUT_DIR/", path)

    ledgers = compile_with_probe(tools, workspace, work, "ledgers", "--locked")
    by_build = compare.builds(ledgers, cases["contexts"], name, tools["toolchain"])
    sources = read_sources(ledgers, workspace, name)
    compare.check_sources(by_build, sources, name)
    repaired = {}
    if broken := cases.get("broken"):
        repaired = compare.builds(repair(broken, tools, workspace, work), broken["contexts"], name, tools["toolchain"])
        compare.check_sources(repaired, sources, name)
    compiled = time.monotonic()

    home = work / "home"
    home.mkdir()
    # A `test-support` build takes the driver this names, also one its pin doesn't.
    env = {**tools["env"], "HOME": str(home), "TRELLIS_TEST_RA_DRIVER": str(tools["driver"])}
    found, statuses, proved, places = collections.Counter(), collections.Counter(), 0, 0
    try:
        latest, by_hand = index(tools, env, workspace, work)
        indexed = time.monotonic()
        session = lambda which: Mcp([tools["trellis"], "mcp", "--tools", which, "--workspace", str(workspace)], env, workspace,
                                    work / "mcp.log")
        with session("all") as mcp, session("explore") as explorer:
            basis = mcp.call("trellis_workspace_describe")["evidenceBasis"]
            asker = Asker(mcp, explorer, basis, sources, {"producerId": PRODUCER, "revisionId": latest["sourceRevision"]},
                          by_hand, compare.expansions([*by_build.values(), *repaired.values()], name))
            for case in cases["case"]:
                symbol, asked = asker.declaration(case)
                want = compare.truth(case, asked, by_build, sources, name, repaired)
                answer, explored = asker.standalone(symbol), asker.explore(symbol)
                if not same_relation(answer, explored):
                    found[f"{case['name']}: Explore differs from trellis_incoming_calls"] += 1
                statuses[answer["status"]] += 1
                here = compare.listed(want, answer)
                proved, places = proved + here[0], places + here[1]
                judged = compare.judge(want, answer, by_build, sources, name)
                judged += compare.judge_callers(compare.callers(case, asked.file, sources), answer, sources)
                for finding, n in judged.items():
                    found[f"{case['name']}: {finding}"] += n
            after = mcp.call("trellis_workspace_describe")["evidenceBasis"]
        if asker.artifact is None:
            raise Broken("no answer has evidence, so none shows which run it comes from")
        unchanged({"index": basis, "producer run": latest, "sources": sources},
                  {"index": after, "producer run": resident_run(tools, env, workspace, work),
                   "sources": read_sources(ledgers, workspace, name)})
    finally:
        subprocess.run([tools["trellis"], "daemon", "stop"], env=env, cwd=workspace, capture_output=True, timeout=60)
    print(f"{fixture}: {len(cases['case'])} cases, {len(by_build)} builds; answers {dict(statuses)}; "
          f"{proved} of {places} places with calls listed; compile {compiled - started:.0f}s, index and producer {indexed - compiled:.0f}s, "
          f"read and compare {time.monotonic() - indexed:.0f}s")
    return found


def known(fixture):
    path = HERE / "fixtures" / fixture / "known.txt"
    lines = (line.strip() for line in path.read_text().splitlines()) if path.exists() else ()
    return collections.Counter(line for line in lines if line and not line.startswith("#"))


def prepare(args, work):
    version = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    keep = ("PATH", "HOME", "USER", "LANG", "RUSTUP_HOME", "CARGO_HOME", "SDKROOT", "DEVELOPER_DIR")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    env.update(RUSTUP_TOOLCHAIN=version, TMPDIR=str(work), CARGO_BUILD_JOBS=str(args.jobs))
    sysroot = Path(subprocess.run(["rustc", "--print", "sysroot"], env=env, check=True, capture_output=True,
                                  text=True).stdout.strip())
    if not list((sysroot / "lib" / "rustlib").glob("manifest-rustc-dev-*")):
        raise Broken(f"the probe needs rustc's own crates: rustup component add --toolchain {version} "
                     "rustc-dev llvm-tools")
    said = subprocess.run(["rustc", "-vV"], env=env, check=True, capture_output=True, text=True).stdout
    # On a stable toolchain the compiler sets some unstable `cfg`s without printing them.
    cfg, unstable = (set(subprocess.run(["rustc", "--print", "cfg"], env={**env, **more}, check=True, capture_output=True,
                                        text=True).stdout.splitlines()) for more in ({}, {"RUSTC_BOOTSTRAP": "1"}))
    triple = re.search(r"^host: (.*)$", said, re.M)[1]
    toolchain = {"triple": triple, "rustc": said.splitlines()[0].removeprefix("rustc "), "cfg": cfg, "unstable": unstable - cfg}
    target = args.probe_target or work / "probe"
    # Unstable features for the probe's own crate, by name.
    run(["cargo", "build", "--locked", "--manifest-path", HERE / "probe" / "Cargo.toml"],
        {**env, "RUSTC_BOOTSTRAP": "rustc_check_probe", "CARGO_TARGET_DIR": str(target)}, HERE, work / "probe.log")
    beside = work / "bin"
    beside.mkdir()
    for source, called in ((args.trellis, "trellis"), (args.driver, DRIVER)):
        shutil.copy2(source, beside / called)
    # What was checked. An override of the pin runs another driver, so its hash says which.
    pin = json.loads(run([sys.executable, "-I", ROOT / "tools" / "resident-ra" / "build.py", "pinned", "--target", triple],
                         env, ROOT, work / "pin.log", 60) or "{}")
    hashes = {called: hashlib.sha256((beside / called).read_bytes()).hexdigest() for called in ("trellis", DRIVER)}
    print(f"trellis {hashes['trellis']}\ndriver  {hashes[DRIVER]}, "
          f"{'the pinned one' if hashes[DRIVER] == pin.get('sha256') else 'NOT the pinned one'}\nrustc   {toolchain['rustc']}, {triple}")
    return {"env": env, "sysroot": sysroot, "probe": Path(target) / "debug" / "rustc-check-probe", "toolchain": toolchain,
            "library path": "DYLD_LIBRARY_PATH" if sys.platform == "darwin" else "LD_LIBRARY_PATH",
            "trellis": beside / "trellis", "driver": beside / DRIVER}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trellis", required=True, type=Path, help="the trellis binary to check")
    parser.add_argument("--driver", required=True, type=Path, help="the trellis-rust-analyzer-driver to run beside it")
    parser.add_argument("--fixture", choices=FIXTURES, help="only this one")
    parser.add_argument("--probe-target", type=Path, help="a Cargo target directory to keep the probe's build in")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--keep", action="store_true", help="keep the work directory")
    args = parser.parse_args()
    # Short, because the daemon's socket path must fit in about 100 bytes.
    work = Path(tempfile.mkdtemp(prefix="rc", dir="/tmp")).resolve()
    failed = False
    try:
        tools = prepare(args, work)
        for fixture in [args.fixture] if args.fixture else FIXTURES:
            found = check(fixture, tools, work / fixture[0])
            new, gone = compare.settle(found, known(fixture))
            for finding in new:
                print(f"  NEW   {finding}")
            for finding in gone:
                print(f"  GONE  {finding}")
            failed |= bool(new or gone)
            print(f"  {sum(found.values())} findings, {sum((found & known(fixture)).values())} of them known")
    except Exception as problem:
        # Exit code 1 says that the findings differ, so a crash must not end in it.
        if not isinstance(problem, Broken):
            traceback.print_exc()
        print(f"no result: {problem}", file=sys.stderr)
        return 2
    finally:
        if args.keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
