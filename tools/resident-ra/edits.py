#!/usr/bin/env python3
"""Generate body-only edits for the resident rust-analyzer harness (#1419) from a base SCIP index.

usage: edits.py <corpus> <base.scip> <out.json> [count]

Each edit is a byte-offset splice into the base text of one function body. Kinds:
  ext      add an external call (std::mem::size_of)
  inrepo   add a call to a free function of the same module, args todo!()
  duplet   duplicate the body's first single-line `let` statement (shifts locals)
  closure  add a closure with a method call on a parameter
  remove   delete a single-line call statement
  ctor     add an external variant constructor (Some)
  macro    add an in-repo call inside a format! token tree
  two      two files in one step (ext in one, inrepo in another)
Eligibility follows design §4 conservatively (no const/async fn, no `-> impl`, only inert
attributes on the fn and its enclosing items, no items in the body)."""
import json, random, re, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import scip_read as scip_lib  # noqa: E402

INERT = {"allow", "warn", "deny", "expect", "inline", "cold", "must_use", "track_caller", "deprecated",
         "doc", "test", "cfg"}
ITEM_RE = re.compile(r"(^|[;{}])\s*(pub(\([^)]*\))?\s+)?(fn|impl|struct|enum|trait|mod|static|const|use|union|macro_rules!)\b", re.M)


def line_starts(b):
    s = [0]
    for i, c in enumerate(b):
        if c == 10:
            s.append(i + 1)
    return s


def off(ls, line, col):
    return ls[line] + col


def rng(r):
    return (r[0], r[1], r[0], r[2]) if len(r) == 3 else tuple(r)


def scan_body(t):
    """Find the body `{` of a fn text whose last char is the matching `}`. Returns index or None."""
    i, n, depth_paren, opened = 0, len(t), 0, None
    stack = []
    while i < n:
        c = t[i]
        if t.startswith("//", i):
            j = t.find("\n", i)
            i = n if j < 0 else j
            continue
        if t.startswith("/*", i):
            j = t.find("*/", i + 2)
            i = n if j < 0 else j + 2
            continue
        m = re.match(r'r(#*)"', t[i:]) if c == "r" and (i == 0 or not (t[i - 1].isalnum() or t[i - 1] == "_")) else None
        if m:
            end = '"' + m.group(1)
            j = t.find(end, i + len(m.group(0)))
            i = n if j < 0 else j + len(end)
            continue
        if c == '"':
            j = i + 1
            while j < n and t[j] != '"':
                j += 2 if t[j] == "\\" else 1
            i = j + 1
            continue
        if c == "'":
            m = re.match(r"'(\\.|[^\\'])'", t[i:]) or re.match(r"'\\u\{[0-9a-fA-F]+\}'", t[i:])
            if m:
                i += len(m.group(0))
                continue
        if c in "([":
            depth_paren += 1
        elif c in ")]":
            depth_paren -= 1
        elif c == "{":
            if opened is None and depth_paren == 0:
                opened = i
            stack.append(i)
        elif c == "}":
            if not stack:
                return None
            o = stack.pop()
            if o == opened:
                return opened if i == n - 1 else None
        i += 1
    return None


def attrs_ok(prefix):
    for a in re.findall(r"#\s*!?\[\s*([A-Za-z_][\w:]*)", prefix):
        if a not in INERT:
            return False
    return True


def arity(sig, name):
    m = re.search(r"\bfn\s+" + re.escape(name) + r"\b", sig)
    if not m:
        return None
    i = sig.find("(", m.end())
    if i < 0:
        return None
    depth, j, parts, cur = 0, i, [], ""
    while j < len(sig):
        c = sig[j]
        if c in "([{<" and not (c == "<" and False):
            depth += 1
        elif c in ")]}" or (c == ">" and sig[j - 1] != "-"):
            depth -= 1
            if depth == 0:
                break
        if depth == 1 and c == ",":
            parts.append(cur)
            cur = ""
        elif j > i:
            cur += c
        j += 1
    parts.append(cur)
    parts = [p for p in parts if p.strip()]
    return len(parts)


def main():
    corpus, base, outp = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    count = int(sys.argv[4]) if len(sys.argv) > 4 else 20
    order, docs, _, _ = scip_lib.load(base)
    cands = []  # (path, fn_symbol, start, body_open, end, text_bytes)
    free_fns = {}  # module prefix -> [(name, arity, path)]
    for p in order:
        d = scip_lib.document(docs[p])
        src = (corpus / p).read_bytes()
        ls = line_starts(src)
        siginfo = {s["symbol"]: s for s in d["sym"]}
        defs = [o for o in d["occ"] if o["roles"] & 1 and o["enclosing"] and not o["symbol"].startswith("local ")]
        containers = [(off(ls, *rng(o["enclosing"])[:2]), off(ls, *rng(o["enclosing"])[2:]), o["symbol"]) for o in defs]
        for o in defs:
            sym = o["symbol"]
            if not sym.endswith(")."):
                continue
            r = rng(o["enclosing"])
            s, e = off(ls, r[0], r[1]), off(ls, r[2], r[3])
            try:
                t = src[s:e].decode()
            except UnicodeDecodeError:
                continue
            name = sym.rsplit(" ", 1)[-1]
            desc = name
            m = re.search(r"([A-Za-z_]\w*)\(\)\.$", desc)
            if not m:
                continue
            fname = m.group(1)
            # module-level free fn: descriptor ends with "/name()."
            mod_prefix = desc[: desc.rfind("/") + 1]
            is_free = re.search(r"/[\w]+\(\)\.$", desc) is not None
            info = siginfo.get(sym, {})
            sig = info.get("signature", "")
            if is_free and sig:
                a = arity(sig, fname)
                if a is not None and "self" not in sig.split("(", 1)[-1][:8]:
                    free_fns.setdefault(mod_prefix, []).append((fname, a, p))
            body = scan_body(t)
            if body is None:
                continue
            head = t[:body]
            if re.search(r"\bconst\s+(unsafe\s+)?fn\b|\basync\b|->\s*impl\b|\bextern\b", head):
                continue
            if not attrs_ok(head):
                continue
            enclosing_ok = True
            for cs, ce, csym in containers:
                if cs < s and e <= ce and csym != sym:
                    ctext = src[cs:ce].decode(errors="replace")
                    kw = re.search(r"\b(impl|mod|trait|fn)\b", ctext)
                    if kw is None or not attrs_ok(ctext[:kw.start()]) or kw.group(1) in ("trait", "fn"):
                        enclosing_ok = False
            if not enclosing_ok:
                continue
            btxt = t[body + 1:-1]
            if ITEM_RE.search(btxt) or "macro_rules" in btxt or len(btxt.strip()) == 0:
                continue
            cands.append({"path": p, "symbol": sym, "fname": fname, "mod": mod_prefix, "start": s,
                          "open": s + len(head.encode()), "end": e, "body": btxt})
    rnd = random.Random(1419)
    by_file = {}
    for c in cands:
        by_file.setdefault(c["path"], []).append(c)
    files = sorted(by_file)
    rnd.shuffle(files)
    # prefer variety: big files first in the mix
    big = sorted(files, key=lambda f: -len(by_file[f]))[:4]
    files = big + [f for f in files if f not in big]
    kinds = ["ext", "inrepo", "duplet", "closure", "remove", "ctor", "macro", "ext", "inrepo", "two"]
    steps, used = [], set()

    def indent_after(src, pos):
        ls_ = src[pos:pos + 200].decode(errors="replace").split("\n")
        nxt = ls_[1] if len(ls_) > 1 else ""
        return re.match(r"\s*", nxt).group(0) or "    "

    def make(kind, c, src):
        o = c["open"] + 1
        ind = indent_after(src, c["open"])
        if kind == "ext":
            return [o, o, f"\n{ind}let _trellis_ext = std::mem::size_of::<u64>();"]
        if kind in ("inrepo", "macro"):
            fns = [f for f in free_fns.get(c["mod"], []) if f[2] == c["path"] and f[0] != c["fname"]]
            if not fns:
                return None
            name, a, _ = rnd.choice(fns)
            call = f"{name}({', '.join(['todo!()'] * a)})"
            if kind == "inrepo":
                return [o, o, f"\n{ind}if false {{ let _trellis_in = {call}; }}"]
            return [o, o, f"\n{ind}if false {{ let _trellis_mac = format!(\"{{:?}}\", {call}); }}"]
        if kind == "duplet":
            body = c["body"]
            first = body.lstrip("\n").split("\n", 1)[0]
            if first.strip().startswith("let ") and first.rstrip().endswith(";"):
                at = o + len(body[: body.find(first) + len(first)].encode())
                return [at, at, "\n" + first]
            return None
        if kind == "closure":
            return [o, o, f"\n{ind}let _trellis_cl = |s: &str| s.trim().len();"]
        if kind == "ctor":
            return [o, o, f"\n{ind}let _trellis_ct = Some(0u8);"]
        if kind == "remove":
            pos = 0
            for line in c["body"].split("\n"):
                st = line.strip()
                if (re.match(r"^[A-Za-z_][\w:.<>]*(\.[\w]+)*\(.*\);$", st) and "!" not in st
                        and not st.startswith(("let ", "return"))):
                    at = o + len(c["body"][:pos].encode())
                    return [at, at + len(line.encode()) + 1, ""]
                pos += len(line) + 1
            return None
        return None

    ki = 0
    attempts = 0
    while len(steps) < count and attempts < 5000:
        attempts += 1
        kind = kinds[ki % len(kinds)] if attempts % 5 else rnd.choice(kinds)
        f = files[len(steps) % len(files)] if attempts < 200 else rnd.choice(files)
        pool = [c for c in by_file[f] if c["symbol"] not in used] or (by_file[f] if attempts > 300 else [])
        if not pool:
            continue
        c = rnd.choice(pool)
        src = (corpus / c["path"]).read_bytes()
        if kind == "two":
            g = rnd.choice([x for x in files if x != f])
            c2s = [x for x in by_file[g] if x["symbol"] not in used] or by_file[g]
            if not c2s:
                continue
            c2 = rnd.choice(c2s)
            e1 = make("ext", c, src)
            e2 = make("inrepo", c2, (corpus / c2["path"]).read_bytes()) or make("closure", c2, (corpus / c2["path"]).read_bytes())
            if not (e1 and e2):
                continue
            steps.append({"id": len(steps), "kind": "two", "functions": [c["symbol"], c2["symbol"]],
                          "files": {c["path"]: [e1], c2["path"]: [e2]}})
            used |= {c["symbol"], c2["symbol"]}
            ki += 1
            continue
        e = make(kind, c, src)
        if not e:
            continue
        steps.append({"id": len(steps), "kind": kind, "functions": [c["symbol"]], "files": {c["path"]: [e]}})
        used.add(c["symbol"])
        ki += 1
    json.dump(steps, open(outp, "w"), indent=1)
    print(f"candidates {len(cands)} in {len(by_file)} files; steps {len(steps)}")
    for st in steps:
        print(st["kind"], list(st["files"]), st["functions"][0][-80:])


if __name__ == "__main__":
    main()
