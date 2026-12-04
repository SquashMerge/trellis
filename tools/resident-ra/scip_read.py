"""Minimal SCIP protobuf reader for the resident drivers' harnesses (#1419, #1508; no dependencies).

Documents are compared as the exact bytes of each Document message inside the Index, so
"equal" means byte-identical per document."""


def varint(b, i):
    r = s = 0
    while True:
        c = b[i]
        i += 1
        r |= (c & 0x7F) << s
        s += 7
        if c < 0x80:
            return r, i


def fields(b):
    i = 0
    n = len(b)
    while i < n:
        k, i = varint(b, i)
        f, w = k >> 3, k & 7
        if w == 0:
            v, i = varint(b, i)
            yield f, v
        elif w == 2:
            ln, i = varint(b, i)
            yield f, b[i:i + ln]
            i += ln
        elif w == 1:
            yield f, b[i:i + 8]
            i += 8
        elif w == 5:
            yield f, b[i:i + 4]
            i += 4
        else:
            raise ValueError(w)


def packed(b):
    out, i = [], 0
    while i < len(b):
        v, i = varint(b, i)
        if v >= 1 << 63:
            v -= 1 << 64
        out.append(v)
    return out


def load(path):
    """Return (order, {path: document bytes}, external_symbol_bytes list, metadata bytes)."""
    b = open(path, "rb").read()
    order, docs, ext, meta = [], {}, [], b""
    for f, v in fields(b):
        if f == 1:
            meta = bytes(v)
        elif f == 2:
            d = bytes(v)
            p = next(bytes(x).decode() for g, x in fields(d) if g == 1)
            order.append(p)
            docs[p] = d
        elif f == 3:
            ext.append(bytes(v))
    return order, docs, ext, meta


def occurrence(b):
    o = {"range": [], "symbol": "", "roles": 0, "syntax": 0, "enclosing": []}
    for f, v in fields(b):
        if f == 1:
            o["range"] = packed(v)
        elif f == 2:
            o["symbol"] = bytes(v).decode()
        elif f == 3:
            o["roles"] = v
        elif f == 5:
            o["syntax"] = v
        elif f == 7:
            o["enclosing"] = packed(v)
    return o


def symbol_info(b):
    s = {"symbol": "", "doc": [], "relationships": [], "kind": 0, "display": "", "signature": "",
         "enclosing": ""}
    for f, v in fields(b):
        if f == 1:
            s["symbol"] = bytes(v).decode()
        elif f == 3:
            s["doc"].append(bytes(v).decode())
        elif f == 4:
            s["relationships"].append(relationship(v))
        elif f == 5:
            s["kind"] = v
        elif f == 6:
            s["display"] = bytes(v).decode()
        elif f == 7:
            for g, x in fields(v):
                if g == 5:
                    s["signature"] = bytes(x).decode()
        elif f == 8:
            s["enclosing"] = bytes(v).decode()
    return s


def relationship(b):
    """(target symbol, is_reference, is_implementation, is_type_definition, is_definition)."""
    r = ["", 0, 0, 0, 0]
    for f, v in fields(b):
        if f == 1:
            r[0] = bytes(v).decode()
        elif 2 <= f <= 5:
            r[f - 1] = v
    return tuple(r)


def document(b):
    d = {"path": "", "occ": [], "sym": []}
    for f, v in fields(b):
        if f == 1:
            d["path"] = bytes(v).decode()
        elif f == 2:
            d["occ"].append(occurrence(v))
        elif f == 3:
            d["sym"].append(symbol_info(v))
    return d


def explain(a, b):
    """A short description of how two Document byte strings differ."""
    if a == b:
        return "equal"
    da, db = document(a), document(b)
    out = []
    if len(da["occ"]) != len(db["occ"]):
        out.append(f"occurrences {len(da['occ'])} vs {len(db['occ'])}")
    else:
        for i, (x, y) in enumerate(zip(da["occ"], db["occ"])):
            if x != y:
                out.append(f"occ[{i}] {x} vs {y}")
                break
    sa = {s["symbol"]: s for s in da["sym"]}
    sb = {s["symbol"]: s for s in db["sym"]}
    only_a = sorted(set(sa) - set(sb))
    only_b = sorted(set(sb) - set(sa))
    if only_a or only_b:
        out.append(f"symbols only-left {only_a[:3]} only-right {only_b[:3]}")
    for k in sorted(set(sa) & set(sb)):
        if sa[k] != sb[k]:
            diff = {f: (sa[k][f], sb[k][f]) for f in sa[k] if sa[k][f] != sb[k][f]}
            out.append(f"symbol {k} differs {str(diff)[:400]}")
            break
    if not out and [s["symbol"] for s in da["sym"]] != [s["symbol"] for s in db["sym"]]:
        out.append("symbol order differs")
    return "; ".join(out) or "bytes differ (field order/encoding)"


def evidence(b):
    """A Document's admitted evidence (#1417 A5): its occurrences, symbols and relationships in
    canonical order, with the fields Decision 0002 digests, and without the presentation text it
    keeps out of every fact digest (documentation, signature documentation, diagnostics)."""
    d = document(b)
    occ = sorted((tuple(o["range"]), o["symbol"], o["roles"], o["syntax"], tuple(o["enclosing"]))
                 for o in d["occ"])
    sym = sorted((s["symbol"], s["kind"], s["display"], s["enclosing"], tuple(sorted(s["relationships"])))
                 for s in d["sym"])
    return d["path"], occ, sym


def metadata(b):
    """An index Metadata message's fields, for a mismatch report."""
    m = {"version": 0, "tool": None, "toolVersion": None, "arguments": [], "projectRoot": None,
         "encoding": 0}
    for f, v in fields(b):
        if f == 1:
            m["version"] = v
        elif f == 2:
            for g, x in fields(v):
                if g == 1:
                    m["tool"] = bytes(x).decode(errors="replace")
                elif g == 2:
                    m["toolVersion"] = bytes(x).decode(errors="replace")
                elif g == 3:
                    m["arguments"].append(bytes(x).decode(errors="replace"))
        elif f == 3:
            m["projectRoot"] = bytes(v).decode(errors="replace")
        elif f == 4:
            m["encoding"] = v
    return m
