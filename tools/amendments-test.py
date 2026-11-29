#!/usr/bin/env python3
"""Offline checks of tools/amendments.py on small synthetic trees (#1388)."""
import importlib.util
import tempfile
import textwrap
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "amendments", Path(__file__).with_name("amendments.py"))
AM = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AM)

CONTRACT = """\
# Contract

## Tools

The tool list.

*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*

## Failures — codes

Every failure is typed.

<a id="limits"></a>
## Limits

Bounds.
"""

AMENDMENT = """\
# Amendment (#1400): a new tool

- **Issue:** [#1400](https://github.com/SquashMerge/trellis/issues/1400)
- **Owner ruling:** option A ([ruling](https://github.com/SquashMerge/trellis/issues/1400#issuecomment-1))
- **Date:** 2026-11-28
- **Ratification:** proposed, for ratification
- **Amends:** [Tools](../../spec/contract.md#tools)

The body, which may cite [failures](../../spec/contract.md#failures--codes).
"""

PATH = "docs/amendments/contract/1400-new-tool.md"


class Tree:
    made = []

    def __init__(self, files):
        self.dir = tempfile.TemporaryDirectory()
        Tree.made.append(self.dir)
        self.root = Path(self.dir.name)
        for rel, text in files.items():
            path = self.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(textwrap.dedent(text))

    def errors(self):
        return AM.check(self.root)[1]


def tree(contract=CONTRACT, amendment=AMENDMENT, path=PATH, extra=None):
    files = {"docs/spec/contract.md": contract, path: amendment}
    files.update(extra or {})
    return Tree(files)


class Amendments(unittest.TestCase):
    def assertOneError(self, errors, *parts):
        self.assertEqual(len(errors), 1, errors)
        for part in parts:
            self.assertIn(part, errors[0])

    def test_a_well_formed_amendment_linked_from_its_section_passes(self):
        t = tree()
        self.assertEqual(AM.check(t.root), (1, []))

    def test_a_missing_or_empty_header_field_is_named(self):
        for field in AM.REQUIRED:
            with self.subTest(field=field):
                lines = [l for l in AMENDMENT.splitlines() if not l.startswith(f"- **{field}:**")]
                self.assertOneError(tree(amendment="\n".join(lines) + "\n").errors(),
                                    PATH, f"lacks '- **{field}:** ...'")
        empty = AMENDMENT.replace("- **Ratification:** proposed, for ratification",
                                  "- **Ratification:**")
        self.assertOneError(tree(amendment=empty).errors(), "Ratification")

    def test_the_title_date_and_issue_are_checked(self):
        cases = {
            "first line": AMENDMENT.replace("# Amendment (#1400): a new tool", "# A new tool"),
            "Date must be YYYY-MM-DD": AMENDMENT.replace("2026-11-28", "2026-11-31"),
            "Issue must link": AMENDMENT.replace(
                "[#1400](https://github.com/SquashMerge/trellis/issues/1400)", "#1400"),
            "not among the Issue links": AMENDMENT.replace(
                "[#1400](https://github.com/SquashMerge/trellis/issues/1400)",
                "[#1401](https://github.com/SquashMerge/trellis/issues/1401)"),
        }
        for message, text in cases.items():
            with self.subTest(message=message):
                self.assertOneError(tree(amendment=text).errors(), message)

    def test_an_amendment_not_linked_from_the_section_it_amends_fails(self):
        moved = CONTRACT.replace(
            "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*\n\n", ""
        ).replace("Bounds.", "Bounds. [#1400](../amendments/contract/1400-new-tool.md)")
        self.assertOneError(tree(contract=moved).errors(),
                            "docs/spec/contract.md#tools does not link to this amendment")

    def test_a_pointer_inside_a_code_block_is_not_a_link(self):
        fenced = CONTRACT.replace(
            "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*",
            "```\n[#1400](../amendments/contract/1400-new-tool.md)\n```")
        self.assertOneError(tree(contract=fenced).errors(), "does not link to this amendment")

    def test_a_back_link_inside_an_html_comment_does_not_count(self):
        pointer = "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*"
        for hidden in (f"<!-- {pointer} -->", f"<!--\n{pointer}\n-->",
                       f"Kept. <!-- note\n{pointer} --> Kept too."):
            with self.subTest(hidden=hidden):
                self.assertOneError(tree(contract=CONTRACT.replace(pointer, hidden)).errors(),
                                    "docs/spec/contract.md#tools does not link to this amendment")
        # A comment mark inside a code span is text, so the pointer after it counts.
        coded = CONTRACT.replace(pointer, "Write `<!--` to open a comment. " + pointer)
        self.assertEqual(tree(contract=coded).errors(), [])

    def test_reference_style_links_resolve_through_their_definitions(self):
        pointer = "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*"
        cite = "[failures](../../spec/contract.md#failures--codes)"
        full = CONTRACT.replace(pointer, "*Amended by [#1400: a new tool][a1400].*") + (
            "\n[a1400]: ../amendments/contract/1400-new-tool.md\n")
        short = CONTRACT.replace(pointer, "*Amended by [#1400].*") + (
            "\n[#1400]: ../amendments/contract/1400-new-tool.md\n")
        cited = AMENDMENT.replace(cite, "[failures][]") + (
            "\n[Failures]: ../../spec/contract.md#failures--codes\n")
        self.assertEqual(tree(contract=full, amendment=cited).errors(), [])
        self.assertEqual(tree(contract=short).errors(), [])
        cases = {
            "reference link [failures][gone] has no definition": dict(
                amendment=AMENDMENT.replace(cite, "[failures][gone]")),
            "link ../../spec/contract.md#missing: no anchor #missing": dict(
                amendment=cited.replace("#failures--codes\n", "#missing\n")),
            "link ../amendments/contract/1401-gone.md: no such file": dict(
                contract=full + "[old]: ../amendments/contract/1401-gone.md\n"),
        }
        for message, args in cases.items():
            with self.subTest(message=message):
                self.assertOneError(tree(**args).errors(), message)
        # A pointer whose definition is missing is no back-link.
        undefined = CONTRACT.replace(pointer, "*Amended by [#1400: a new tool][a1400].*")
        self.assertOneError(tree(contract=undefined).errors(), "does not link to this amendment")

    def test_an_image_is_no_back_link_but_its_target_must_resolve(self):
        pointer = "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*"
        for image, extra in (("![#1400](../amendments/contract/1400-new-tool.md)", ""),
                             ("![#1400][a1400]", "\n[a1400]: ../amendments/contract/1400-new-tool.md\n")):
            with self.subTest(image=image):
                self.assertOneError(tree(contract=CONTRACT.replace(pointer, image) + extra).errors(),
                                    "docs/spec/contract.md#tools does not link to this amendment")
        broken = CONTRACT.replace("Bounds.", "Bounds. ![x](../amendments/contract/1401-gone.png)")
        self.assertOneError(tree(contract=broken).errors(),
                            "link ../amendments/contract/1401-gone.png: no such file")

    def test_a_definition_may_wrap_its_target_onto_the_next_line(self):
        pointer = "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*"
        cite = "[failures](../../spec/contract.md#failures--codes)"
        uses = CONTRACT.replace(pointer, "*Amended by [#1400: a new tool][a1400].*")
        for definition in ("[a1400]:\n  ../amendments/contract/1400-new-tool.md\n",
                           "[a1400]:\n  <../amendments/contract/1400-new-tool.md> \"Title\"\n",
                           "[a1400]: ../amendments/contract/1400-new-tool.md\n  'Title'\n"):
            with self.subTest(definition=definition):
                cited = AMENDMENT.replace(cite, "[failures][]") + (
                    "\n[Failures]:\n    ../../spec/contract.md#failures--codes 'Title'\n")
                self.assertEqual(tree(contract=uses + "\n" + definition, amendment=cited).errors(), [])
        broken = uses + "\n[a1400]:\n  ../amendments/contract/1400-new-tool.md\n" + (
            "[old]:\n  ../amendments/contract/1401-gone.md\n")
        self.assertOneError(tree(contract=broken).errors(),
                            "link ../amendments/contract/1401-gone.md: no such file")

    def test_an_html_anchor_names_the_heading_below_it(self):
        t = tree(contract=CONTRACT.replace(
            "*Amended by [#1400: a new tool](../amendments/contract/1400-new-tool.md).*\n\n", ""
        ).replace("Bounds.", "Bounds.\n\n*Amended by [#1400](../amendments/contract/1400-new-tool.md).*"),
            amendment=AMENDMENT.replace("contract.md#tools", "contract.md#limits"))
        self.assertEqual(t.errors(), [])

    def test_broken_links_fail(self):
        cases = {
            "no anchor #missing": dict(amendment=AMENDMENT.replace(
                "contract.md#failures--codes", "contract.md#missing")),
            "no such file": dict(amendment=AMENDMENT.replace(
                "../../spec/contract.md#failures--codes", "../../spec/gone.md")),
            "contract.md:9: link ../amendments/contract/1401-gone.md: no such file": dict(
                contract=CONTRACT.replace(
                    "## Failures", "[#1401](../amendments/contract/1401-gone.md)\n\n## Failures")),
        }
        for message, args in cases.items():
            with self.subTest(message=message):
                self.assertOneError(tree(**args).errors(), message)

    def test_an_amends_link_to_a_missing_section_fails_once(self):
        errors = tree(amendment=AMENDMENT.replace("contract.md#tools", "contract.md#tool")).errors()
        self.assertOneError(errors, "link ../../spec/contract.md#tool: no anchor #tool")

    def test_an_amends_link_must_name_a_section(self):
        errors = tree(amendment=AMENDMENT.replace("contract.md#tools", "contract.md")).errors()
        self.assertOneError(errors, "must name a Markdown section")

    def test_the_file_lives_under_its_contracts_stem(self):
        cases = {
            "docs/amendments/rules/1400-new-tool.md": "belongs in docs/amendments/contract/",
            "docs/amendments/contract/new-tool.md": "<contract>/<issue>-<slug>.md",
            "docs/amendments/1400-new-tool.md": "<contract>/<issue>-<slug>.md",
        }
        for path, message in cases.items():
            with self.subTest(path=path):
                pointer = "../" + path[len("docs/"):]
                errors = tree(contract=CONTRACT.replace(
                    "../amendments/contract/1400-new-tool.md", pointer),
                    amendment=AMENDMENT.replace("../../", "../" * (path.count("/") - 1)),
                    path=path).errors()
                self.assertOneError(errors, message)

    def test_a_readme_is_not_an_amendment(self):
        t = tree(extra={"docs/amendments/README.md": "# Amendments\n\n```\n[x](missing.md)\n```\n"})
        self.assertEqual(AM.check(t.root), (1, []))

    def test_the_index_is_generated_from_the_files(self):
        second = AMENDMENT.replace("1400", "1399").replace("a new tool", "an older one")
        t = tree(contract=CONTRACT.replace(
            "The tool list.", "The tool list. [#1399](../amendments/contract/1399-older.md)"),
            extra={"docs/amendments/contract/1399-older.md": second})
        self.assertEqual(t.errors(), [])
        self.assertEqual(AM.Checker(t.root).index().splitlines()[2:6], [
            "## contract", "",
            "- [Amendment (#1399): an older one](contract/1399-older.md): proposed, for ratification",
            "- [Amendment (#1400): a new tool](contract/1400-new-tool.md): proposed, for ratification",
        ])


if __name__ == "__main__":
    unittest.main()
