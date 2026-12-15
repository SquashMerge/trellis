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
    with open(path, "rb") as stream:
        b = stream.read()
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


def signed(v):
    """A varint as the signed int32/int64 protobuf wrote."""
    return v - (1 << 64) if v >= 1 << 63 else v


def typed_range(b, multi):
    """A `SingleLineRange` (line, start, end) or `MultiLineRange` (start line, start character,
    end line, end character) message, tagged with its variant."""
    values = [0, 0, 0, 0] if multi else [0, 0, 0]
    for f, v in fields(b):
        if 1 <= f <= len(values) and isinstance(v, int):
            values[f - 1] = signed(v)
    return ("multiLine" if multi else "singleLine",) + tuple(values)


def int_list(target, v):
    """A repeated int32 field: packed (bytes) or one unpacked value."""
    if isinstance(v, int):
        target.append(signed(v))
    else:
        target.extend(packed(v))


def occurrence(b):
    """An Occurrence's fields: the legacy `range` and `enclosing_range`, the typed range and
    typed enclosing range (the oneof's variant and coordinates; the last one written wins, as a
    protobuf oneof does). `check` has refused any field this reader does not know."""
    o = {"range": [], "typed": None, "symbol": "", "roles": 0, "syntax": 0, "enclosing": [],
         "typedEnclosing": None}
    for f, v in fields(b):
        if f == 1:
            int_list(o["range"], v)
        elif f == 2:
            o["symbol"] = bytes(v).decode()
        elif f == 3:
            o["roles"] = signed(v)
        elif f == 5:
            o["syntax"] = v
        elif f == 7:
            int_list(o["enclosing"], v)
        elif f in (8, 9):
            o["typed"] = typed_range(v, f == 9)
        elif f in (10, 11):
            o["typedEnclosing"] = typed_range(v, f == 11)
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
    d = {"path": "", "language": "", "encoding": 0, "occ": [], "sym": []}
    for f, v in fields(b):
        if f == 1:
            d["path"] = bytes(v).decode()
        elif f == 2:
            d["occ"].append(occurrence(v))
        elif f == 3:
            d["sym"].append(symbol_info(v))
        elif f == 4:
            d["language"] = bytes(v).decode()
        elif f == 6:
            d["encoding"] = v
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


# The fields of every message a Document holds, as SCIP 0.10.0 (the pinned decoder) defines
# them: field number -> (the wire types it may have, the message it holds, if any). Range fields
# are packed (2) or not (0).
SCHEMA = {
    "Document": {1: ((2,), None), 2: ((2,), "Occurrence"), 3: ((2,), "SymbolInformation"),
                 4: ((2,), None), 5: ((2,), None), 6: ((0,), None)},
    "Occurrence": {1: ((0, 2), None), 2: ((2,), None), 3: ((0,), None), 4: ((2,), None),
                   5: ((0,), None), 6: ((2,), "Diagnostic"), 7: ((0, 2), None),
                   8: ((2,), "SingleLineRange"), 9: ((2,), "MultiLineRange"),
                   10: ((2,), "SingleLineRange"), 11: ((2,), "MultiLineRange")},
    "SingleLineRange": {1: ((0,), None), 2: ((0,), None), 3: ((0,), None)},
    "MultiLineRange": {1: ((0,), None), 2: ((0,), None), 3: ((0,), None), 4: ((0,), None)},
    "Diagnostic": {1: ((0,), None), 2: ((2,), None), 3: ((2,), None), 4: ((2,), None),
                   5: ((0, 2), None)},
    "SymbolInformation": {1: ((2,), None), 3: ((2,), None), 4: ((2,), "Relationship"),
                          5: ((0,), None), 6: ((2,), None), 7: ((2,), "Document"),
                          8: ((2,), None)},
    "Relationship": {1: ((2,), None), 2: ((0,), None), 3: ((0,), None), 4: ((0,), None),
                     5: ((0,), None)},
}


def wire_fields(b):
    """(field number, wire type, value) of a message's fields."""
    i, n = 0, len(b)
    while i < n:
        k, i = varint(b, i)
        f, w = k >> 3, k & 7
        if w == 0:
            v, i = varint(b, i)
        elif w == 2:
            ln, i = varint(b, i)
            if i + ln > n:
                raise ValueError("truncated SCIP field")
            v, i = b[i:i + ln], i + ln
        elif w in (1, 5):
            size = 8 if w == 1 else 4
            v, i = b[i:i + size], i + size
        else:
            raise ValueError("SCIP wire type {0}".format(w))
        yield f, w, v


def check(b, message="Document", where=""):
    """Refuse any field `SCHEMA` does not name for its message, or with another wire type, in
    the message and every message it holds, presentation ones included. Decision 0002 rejects
    unknown fields recursively, so the comparator fails closed on them rather than skipping
    them."""
    fields_of = SCHEMA[message]
    for f, w, v in wire_fields(b):
        known = fields_of.get(f)
        if known is None or w not in known[0]:
            raise ValueError("unknown SCIP field {0}{1}.{2} (wire type {3})".format(where, message, f, w))
        if known[1] is not None:
            check(v, known[1], "{0}{1}.{2}/".format(where, message, f))


def evidence(b):
    """A Document's admitted evidence (#1417 A5): its language and position encoding, and its
    occurrences, symbols and relationships in canonical order, with the fields Decision 0002
    digests (an occurrence's legacy and typed ranges, the range variant included, symbol, roles,
    syntax kind and enclosing ranges), and without the presentation text it keeps out of every
    fact digest (documentation, signature documentation, override documentation, diagnostics).
    A field SCIP 0.10.0 does not define, anywhere in the document, raises (`check`)."""
    check(b)
    d = document(b)
    occ = sorted((tuple(o["range"]), o["typed"] or (), o["symbol"], o["roles"], o["syntax"],
                  tuple(o["enclosing"]), o["typedEnclosing"] or ())
                 for o in d["occ"])
    sym = sorted((s["symbol"], s["kind"], s["display"], s["enclosing"], tuple(sorted(s["relationships"])))
                 for s in d["sym"])
    return d["path"], d["language"], d["encoding"], occ, sym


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
