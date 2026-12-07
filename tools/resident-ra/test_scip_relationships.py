"""Relationships are admitted evidence (#1545): Decision 0002 digests one envelope per
`SymbolInformation.relationships` entry, with its target symbol and all four flags, so a
relationship added, removed, retargeted or with a flag flipped is never equal, and the fields of a
relationship are held to the SCIP 0.10.0 field check. Run with
`python3 -m unittest discover -s tools/resident-ra -p 'test_*.py'`."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import scip_read  # noqa: E402
from test_scip_read import field, number, packed  # noqa: E402

# The flags' field numbers: is_reference, is_implementation, is_type_definition, is_definition.
FLAGS = (2, 3, 4, 5)


def relationship(target=b"rust-analyzer cargo t 1 Trait#", flags=(3,)):
    return field(1, target) + b"".join(number(f, 1) for f in flags)


def symbol(name, *relationships, kind=None):
    out = field(1, name)
    out += b"".join(field(4, r) for r in relationships)
    if kind is not None:
        out += number(5, kind)
    return field(3, out)


def document(*symbols):
    occurrence = field(1, packed(0, 1, 2)) + field(2, b"s") + number(3, 1)
    return field(1, b"src/lib.rs") + field(2, occurrence) + b"".join(symbols)


IMPLEMENTOR = b"rust-analyzer cargo t 1 S#"


class RelationshipTests(unittest.TestCase):
    def differs(self, a, b):
        self.assertNotEqual(scip_read.evidence(a), scip_read.evidence(b))

    def same(self, a, b):
        self.assertEqual(scip_read.evidence(a), scip_read.evidence(b))

    def test_a_relationship_added_or_removed_is_not_equal(self):
        none = document(symbol(IMPLEMENTOR))
        one = document(symbol(IMPLEMENTOR, relationship()))
        two = document(symbol(IMPLEMENTOR, relationship(), relationship(b"rust-analyzer cargo t 1 Other#")))
        self.differs(none, one)
        self.differs(one, none)
        self.differs(one, two)
        # The same relationship twice is two envelopes.
        self.differs(one, document(symbol(IMPLEMENTOR, relationship(), relationship())))

    def test_a_relationship_moved_to_another_symbol_is_not_equal(self):
        other = b"rust-analyzer cargo t 1 U#"
        self.differs(document(symbol(IMPLEMENTOR, relationship()), symbol(other)),
                     document(symbol(IMPLEMENTOR), symbol(other, relationship())))

    def test_a_retargeted_relationship_is_not_equal(self):
        self.differs(document(symbol(IMPLEMENTOR, relationship(b"rust-analyzer cargo t 1 A#"))),
                     document(symbol(IMPLEMENTOR, relationship(b"rust-analyzer cargo t 1 B#"))))

    def test_each_flag_flipped_is_not_equal(self):
        for flag in FLAGS:
            with self.subTest(flag=flag):
                self.differs(document(symbol(IMPLEMENTOR, relationship(flags=()))),
                             document(symbol(IMPLEMENTOR, relationship(flags=(flag,)))))
                others = tuple(f for f in FLAGS if f != flag)
                self.differs(document(symbol(IMPLEMENTOR, relationship(flags=FLAGS))),
                             document(symbol(IMPLEMENTOR, relationship(flags=others))))

    def test_the_same_relationships_are_equal_in_any_order(self):
        """The control: equal relationship sets, written in another order, with an explicit
        false flag or with documentation changed, are the same admitted evidence."""
        a, b = relationship(b"rust-analyzer cargo t 1 A#"), relationship(b"rust-analyzer cargo t 1 B#")
        self.same(document(symbol(IMPLEMENTOR, a, b)), document(symbol(IMPLEMENTOR, b, a)))
        self.same(document(symbol(IMPLEMENTOR, relationship())),
                  document(symbol(IMPLEMENTOR, relationship() + number(2, 0))))
        self.same(document(symbol(IMPLEMENTOR, a)),
                  document(field(3, field(1, IMPLEMENTOR) + field(3, b"docs") + field(4, a))))
        self.same(document(symbol(IMPLEMENTOR, a, b)), document(symbol(IMPLEMENTOR, a, b)))

    def refused(self, data):
        with self.assertRaisesRegex(ValueError, "unknown SCIP field"):
            scip_read.evidence(data)

    def test_relationship_fields_are_checked(self):
        # A field SCIP 0.10.0 does not define in a Relationship.
        self.refused(document(symbol(IMPLEMENTOR, relationship() + number(6, 1))))
        self.refused(document(symbol(IMPLEMENTOR, relationship() + field(9, b"x"))))
        # The target symbol as a varint, and each flag as length-delimited bytes.
        self.refused(document(symbol(IMPLEMENTOR, number(1, 7) + number(3, 1))))
        for flag in FLAGS:
            with self.subTest(flag=flag):
                self.refused(document(symbol(IMPLEMENTOR, relationship(flags=()) + field(flag, b"\x01"))))
        # The relationships field itself must be a message.
        self.refused(document(field(3, field(1, IMPLEMENTOR) + number(4, 1))))


if __name__ == "__main__":
    unittest.main()
