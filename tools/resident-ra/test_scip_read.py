"""The shared admitted-evidence comparator (#1508 review): a change to any field Decision 0002
digests is never equal, and a presentation-only change is. Run with
`python3 -m unittest discover -s tools/resident-ra -p 'test_*.py'`."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import scip_read  # noqa: E402


def varint(n):
    n &= (1 << 64) - 1
    out = bytearray()
    while True:
        byte = n & 0x7F
        n >>= 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


def field(number, payload):
    return varint(number << 3 | 2) + varint(len(payload)) + payload


def number(field_number, value):
    return varint(field_number << 3) + varint(value)


def packed(*values):
    return b"".join(varint(v) for v in values)


def single(line, start, end):
    return number(1, line) + number(2, start) + number(3, end)


def multi(start_line, start, end_line, end):
    return number(1, start_line) + number(2, start) + number(3, end_line) + number(4, end)


def occurrence(range_=b"", symbol=b"s", roles=1, extra=b""):
    return range_ + field(2, symbol) + number(3, roles) + extra


def document(occurrences, encoding=None, symbols=b"", extra=b""):
    out = field(1, b"a.py") + b"".join(field(2, o) for o in occurrences) + symbols
    if encoding is not None:
        out += number(6, encoding)
    return out + extra


class EvidenceTests(unittest.TestCase):
    def differs(self, a, b):
        self.assertNotEqual(scip_read.evidence(a), scip_read.evidence(b))

    def same(self, a, b):
        self.assertEqual(scip_read.evidence(a), scip_read.evidence(b))

    def test_a_position_encoding_change_is_evidence(self):
        occ = occurrence(field(1, packed(0, 1, 2)))
        self.differs(document([occ], encoding=1), document([occ], encoding=2))
        # An absent encoding is the default, 0, and differs from an explicit UTF-8.
        self.differs(document([occ]), document([occ], encoding=1))

    def test_typed_primary_ranges_are_evidence(self):
        a = document([occurrence(field(8, single(1, 2, 3)))])
        self.differs(a, document([occurrence(field(8, single(1, 2, 4)))]))
        self.differs(a, document([occurrence(field(9, multi(1, 2, 1, 3)))]))
        # The variant matters, not just the coordinates.
        self.differs(document([occurrence(field(1, packed(1, 2, 3)))]), a)
        self.same(a, document([occurrence(field(8, single(1, 2, 3)))]))

    def test_typed_enclosing_ranges_are_evidence(self):
        base = field(8, single(1, 2, 3))
        a = document([occurrence(base, extra=field(10, single(0, 0, 9)))])
        self.differs(a, document([occurrence(base, extra=field(10, single(0, 0, 8)))]))
        self.differs(a, document([occurrence(base, extra=field(11, multi(0, 0, 1, 9)))]))
        self.differs(a, document([occurrence(base)]))
        legacy = document([occurrence(base, extra=field(7, packed(0, 0, 9)))])
        self.differs(legacy, document([occurrence(base, extra=field(7, packed(0, 0, 8)))]))

    def test_unpacked_and_negative_legacy_ranges_are_read(self):
        unpacked = document([occurrence(number(1, 1) + number(1, 2) + number(1, 3))])
        self.same(unpacked, document([occurrence(field(1, packed(1, 2, 3)))]))
        self.differs(document([occurrence(field(1, packed(-1, 2, 3)))]),
                     document([occurrence(field(1, packed(1, 2, 3)))]))

    def test_syntax_kind_roles_and_relationships_are_evidence(self):
        r = field(1, packed(0, 1, 2))
        self.differs(document([occurrence(r, extra=number(5, 3))]),
                     document([occurrence(r, extra=number(5, 4))]))
        self.differs(document([occurrence(r, roles=1)]), document([occurrence(r, roles=8)]))
        symbol = lambda rel: field(3, field(1, b"s") + rel)
        a = document([occurrence(r)], symbols=symbol(field(4, field(1, b"t") + number(3, 1))))
        self.differs(a, document([occurrence(r)], symbols=symbol(field(4, field(1, b"t") + number(2, 1)))))

    def refused(self, data):
        with self.assertRaisesRegex(ValueError, "unknown SCIP field"):
            scip_read.evidence(data)

    def test_unknown_fields_are_refused_at_every_depth(self):
        r = field(1, packed(0, 1, 2))
        # In the document and in an occurrence.
        self.refused(document([occurrence(r)], extra=number(9, 1)))
        self.refused(document([occurrence(r, extra=number(15, 1))]))
        # #1521 review: one varint field added to a valid typed range, and to a valid relationship.
        self.refused(document([occurrence(field(8, single(1, 2, 3) + number(4, 1)))]))
        self.refused(document([occurrence(r, extra=field(11, multi(0, 0, 1, 9) + number(7, 1)))]))
        relationship = field(1, b"t") + number(3, 1) + number(6, 1)
        self.refused(document([occurrence(r)], symbols=field(3, field(1, b"s") + field(4, relationship))))
        # In presentation data too: a diagnostic, and a signature's document and its occurrence.
        self.refused(document([occurrence(r, extra=field(6, number(1, 1) + number(9, 1)))]))
        signature = field(1, b"sig") + field(2, occurrence(r, extra=number(12, 1)))
        self.refused(document([occurrence(r)], symbols=field(3, field(1, b"s") + field(7, signature))))
        self.refused(document([occurrence(r)], symbols=field(3, field(1, b"s") + number(2, 1))))

    def test_a_field_of_the_wrong_wire_type_is_refused(self):
        r = field(1, packed(0, 1, 2))
        self.refused(document([occurrence(r)], extra=field(6, b"utf8")))
        self.refused(document([occurrence(field(8, field(1, b"1")))]))
        self.refused(document([occurrence(r, extra=field(3, b"roles"))]))

    def test_valid_presentation_and_signature_data_is_accepted(self):
        r = field(1, packed(0, 1, 2))
        diagnostic = number(1, 1) + field(2, b"E1") + field(3, b"msg") + field(4, b"src") + field(5, packed(1, 2))
        signature = field(1, b"sig") + field(4, b"python") + field(5, b"def f()") + number(6, 1) + field(2, occurrence(r))
        data = document([occurrence(r, extra=field(6, diagnostic))],
                        symbols=field(3, field(1, b"s") + field(7, signature)))
        scip_read.evidence(data)

    def test_presentation_text_is_not_evidence(self):
        r = field(1, packed(0, 1, 2))
        documented = lambda text: field(3, field(1, b"s") + field(3, text))
        self.same(document([occurrence(r)], symbols=documented(b"old")),
                  document([occurrence(r)], symbols=documented(b"new")))
        self.same(document([occurrence(r, extra=field(4, b"hover"))]), document([occurrence(r)]))
        self.same(document([occurrence(r)], extra=field(5, b"text")), document([occurrence(r)]))


if __name__ == "__main__":
    unittest.main()
