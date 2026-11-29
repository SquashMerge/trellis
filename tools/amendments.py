#!/usr/bin/env python3
"""Checks contract amendments kept one per file under docs/amendments (#1388).

An amendment is docs/amendments/<contract>/<issue>-<slug>.md, where <contract> is
the stem of the file it amends. It starts with a title and a status header:

  # Amendment (#1400): short title

  - **Issue:** [#1400](https://github.com/SquashMerge/trellis/issues/1400)
  - **Owner ruling:** what the owner ruled, with a link to it
  - **Date:** 2026-11-28
  - **Ratification:** ratified 2026-11-28, or proposed, for ratification
  - **Amends:** [Section](../../contract.md#section)

The check fails when an amendment's header is missing or malformed, when the
section its Amends link names does not link back to the amendment file, or when
a link in an amendment file, or a link anywhere in docs/ into docs/amendments,
does not resolve (file, and heading or <a id> anchor in a Markdown file).
Reference-style links resolve through their definitions; text inside fenced
code or an HTML comment is not a link.

Usage: amendments.py [--root DIR] [--index]
  --index prints a Markdown index of the amendments instead of checking.
"""
import argparse
import datetime
import os
import re
import sys
from pathlib import Path
from urllib.parse import unquote

AMENDMENTS = Path("docs/amendments")
REQUIRED = ("Issue", "Owner ruling", "Date", "Ratification", "Amends")
NAME = re.compile(r"^(\d+)-[a-z0-9]+(?:-[a-z0-9]+)*\.md$")
TITLE = re.compile(r"^# Amendment \(([^)]*)\): \S")
FIELD = re.compile(r"^- \*\*([A-Za-z ]+):\*\*(.*)$")
DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
ISSUE_LINK = re.compile(
    r"\[#(\d+)\]\(https://github\.com/SquashMerge/trellis/issues/(\d+)(?:#[^)\s]*)?\)")
LINK = re.compile(
    r"(!?)\[(?:[^\[\]]|\[[^\]]*\])*\]\(<?([^()\s<>]+)>?(?:\s+(?:\"[^\"]*\"|'[^']*'))?\)")
IMAGE_REF = re.compile(r"!\[(?:[^\[\]]|\[[^\]]*\])*\](?:\[[^\]]*\])?")
INLINE_CODE = re.compile(r"(`+).*?\1")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*#*\s*$")
HTML_ANCHOR = re.compile(r"<a\s+(?:id|name)=\"([^\"]+)\"")
TITLE_OPT = r"(?:\s+(?:\"[^\"]*\"|'[^']*'|\([^)]*\)))?\s*$"
REF_DEF = re.compile(r"^\s{0,3}\[([^\]]+)\]:\s*<?([^\s<>]+)>?" + TITLE_OPT)
# CommonMark lets the destination start on the line after `[ref]:`.
REF_OPEN = re.compile(r"^\s{0,3}\[([^\]]+)\]:\s*$")
REF_DEST = re.compile(r"^\s*<?([^\s<>]+)>?" + TITLE_OPT)
REF_FULL = re.compile(r"\[((?:[^\[\]]|\[[^\]]*\])*)\]\[([^\]]*)\]")
REF_SHORT = re.compile(r"\[((?:[^\[\]]|\[[^\]]*\])*)\](?![(\[:])")
FENCE = re.compile(r"^\s{0,3}(```|~~~)")
EXTERNAL = re.compile(r"^[a-z][a-z0-9+.-]*:", re.I)


def without_comments(line, inside):
    """The line with HTML comments cut out, and whether a comment is still open."""
    # Find comment marks outside code spans; cut them from the line as written.
    masked = INLINE_CODE.sub(lambda m: " " * len(m.group(0)), line)
    out, pos = [], 0
    while True:
        if inside:
            end = masked.find("-->", pos)
            if end < 0:
                return "".join(out), True
            pos, inside = end + 3, False
        else:
            start = masked.find("<!--", pos)
            if start < 0:
                out.append(line[pos:])
                return "".join(out), False
            out.append(line[pos:start])
            pos, inside = start + 4, True


def prose_lines(text):
    """Yields (index, line) outside fenced code blocks, with HTML comments cut out."""
    fence = None
    comment = False
    for index, line in enumerate(text.splitlines()):
        opened = FENCE.match(line)
        if fence:
            if opened and opened.group(1) == fence:
                fence = None
            continue
        if opened and not comment:
            fence = opened.group(1)
            continue
        line, comment = without_comments(line, comment)
        yield index, line


def label(text):
    return " ".join(text.split()).lower()


def slug(heading):
    """GitHub's heading anchor: link text kept, punctuation dropped, spaces to '-'."""
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading).strip().lower()
    return re.sub(r"[^\w\- ]", "", text).replace(" ", "-")


class Doc:
    """A Markdown file's anchors, each with its section's line span, and its links."""

    def __init__(self, path):
        self.text = path.read_text(encoding="utf-8")
        all_lines = self.text.splitlines()
        lines = list(prose_lines(self.text))
        headings = [(i, len(m.group(1)), m.group(2))
                    for i, m in ((i, HEADING.match(line)) for i, line in lines) if m]
        spans = {}
        self.sections = {}
        seen = {}
        for n, (i, level, title) in enumerate(headings):
            stop = next((j for j, lv, _ in headings[n + 1:] if lv <= level), len(all_lines))
            spans[i] = (i, stop)
            base = slug(title)
            count = seen.get(base, 0)
            seen[base] = count + 1
            self.sections[base if count == 0 else f"{base}-{count}"] = spans[i]
        for i, line in lines:
            for anchor in HTML_ANCHOR.findall(line):
                after = next((h[0] for h in headings if h[0] > i), len(all_lines))
                # An anchor just above a heading names that heading's section;
                # elsewhere it runs to the next heading.
                above = after in spans and all(
                    not l.strip() or HTML_ANCHOR.search(l) for l in all_lines[i + 1:after])
                self.sections.setdefault(anchor, spans[after] if above else (i, after))
        # links: every target as written (inline links and reference definitions),
        # for resolving. uses: where each link appears, reference uses resolved to
        # their definition, for back-links. undefined: [text][ref] with no [ref]:.
        self.links, self.uses, self.undefined = [], [], []
        definitions = {}
        prose = []
        cleaned = [(i, INLINE_CODE.sub("", line)) for i, line in lines]
        n = 0
        while n < len(cleaned):
            i, line = cleaned[n]
            n += 1
            one = REF_DEF.match(line)
            opened = REF_OPEN.match(line)
            after = cleaned[n] if n < len(cleaned) and cleaned[n][0] == i + 1 else None
            wrapped = opened and after and REF_DEST.match(after[1])
            if wrapped:
                ref, target, i = opened.group(1), wrapped.group(1), after[0]
                n += 1
            elif one:
                ref, target = one.groups()
            else:
                prose.append((i, line))
                continue
            definitions.setdefault(label(ref), target)
            self.links.append((i, target))
        for i, line in prose:
            for m in LINK.finditer(line):
                # An image's target must resolve, but an image is no back-link.
                self.links.append((i, m.group(2)))
                if not m.group(1):
                    self.uses.append((i, m.group(2)))
            line = IMAGE_REF.sub(" ", LINK.sub(" ", line))
            for m in REF_FULL.finditer(line):
                ref = label(m.group(2) or m.group(1))
                if ref in definitions:
                    self.uses.append((i, definitions[ref]))
                else:
                    self.undefined.append((i, m.group(0)))
            for m in REF_SHORT.finditer(REF_FULL.sub(" ", line)):
                if label(m.group(1)) in definitions:
                    self.uses.append((i, definitions[label(m.group(1))]))


class Checker:
    def __init__(self, root):
        self.root = Path(os.path.abspath(root))
        self.docs = {}
        self.errors = []

    def doc(self, path):
        if path not in self.docs:
            self.docs[path] = Doc(path)
        return self.docs[path]

    def rel(self, path):
        return Path(os.path.relpath(path, self.root)).as_posix()

    def resolve(self, source, target):
        """(path, anchor) for a relative link, None for an external one."""
        if EXTERNAL.match(target):
            return None
        part, _, anchor = target.partition("#")
        part = unquote(part)
        if not part:
            path = source
        elif part.startswith("/"):
            path = self.root / part.lstrip("/")
        else:
            path = source.parent / part
        return Path(os.path.normpath(path)), anchor

    def broken(self, source, target):
        """Why a relative link does not resolve, or None."""
        resolved = self.resolve(source, target)
        if resolved is None:
            return None
        path, anchor = resolved
        if not path.exists():
            return "no such file"
        if anchor and path.suffix == ".md" and path.is_file():
            if anchor not in self.doc(path).sections:
                return f"no anchor #{anchor} in {self.rel(path)}"
        return None

    def fail(self, path, line, message):
        where = f"{self.rel(path)}:{line + 1}" if line is not None else self.rel(path)
        self.errors.append(f"{where}: {message}")

    def amendment_files(self):
        base = self.root / AMENDMENTS
        if not base.is_dir():
            return []
        return sorted(p for p in base.rglob("*") if p.is_file() and p.name != "README.md")

    def header(self, path):
        """The title's parenthesis and the header fields, or None after reporting."""
        lines = path.read_text(encoding="utf-8").splitlines()
        body = [(i, l) for i, l in enumerate(lines) if l.strip()]
        if not body or not TITLE.match(body[0][1]):
            self.fail(path, body[0][0] if body else None,
                      "the first line must be '# Amendment (#<issue>): <title>'")
            return None
        title = TITLE.match(body[0][1]).group(1)
        fields = {}
        for i, line in body[1:]:
            m = FIELD.match(line)
            if not m:
                break
            fields[m.group(1)] = (i, m.group(2).strip())
        missing = [f for f in REQUIRED if not fields.get(f, (0, ""))[1]]
        for field in missing:
            self.fail(path, None, f"status header lacks '- **{field}:** ...'")
        if missing:
            return None
        return title, fields

    def check_amendment(self, path):
        parts = path.relative_to(self.root / AMENDMENTS).parts
        name = NAME.match(path.name)
        if len(parts) != 2 or not name:
            self.fail(path, None, "an amendment is docs/amendments/<contract>/<issue>-<slug>.md")
            return
        parsed = self.header(path)
        if parsed is None:
            return
        title, fields = parsed
        line, issue = fields["Issue"]
        issues = [a for a, b in ISSUE_LINK.findall(issue) if a == b]
        if not issues:
            self.fail(path, line, "Issue must link [#N](https://github.com/SquashMerge/trellis/issues/N)")
        elif name.group(1) not in issues:
            self.fail(path, line, f"the file name's #{name.group(1)} is not among the Issue links")
        if not re.search(rf"#{name.group(1)}\b", title):
            self.fail(path, None, f"the title does not name #{name.group(1)}")
        line, date = fields["Date"]
        try:
            valid = DATE.match(date) and datetime.date.fromisoformat(date)
        except ValueError:
            valid = False
        if not valid:
            self.fail(path, line, f"Date must be YYYY-MM-DD, not {date!r}")
        line, _ = fields["Amends"]
        doc = self.doc(path)
        targets = [t for i, t in doc.uses if i == line]
        if not targets:
            self.fail(path, line, "Amends must link the section it changes")
        for n, target in enumerate(targets):
            resolved = self.resolve(path, target)
            if resolved is None or not resolved[1] or resolved[0].suffix != ".md":
                self.fail(path, line, f"Amends link {target} must name a Markdown section (file.md#anchor)")
                continue
            contract, anchor = resolved
            if self.broken(path, target):
                continue  # reported with the file's other links
            if n == 0:
                inside = Path(self.rel(contract)).parts
                want = (inside[2] if inside[:2] == AMENDMENTS.parts and len(inside) > 3
                        else contract.stem)
                if parts[0] != want:
                    self.fail(path, None, f"an amendment of {self.rel(contract)} belongs in "
                              f"{(AMENDMENTS / want).as_posix()}/")
            start, stop = self.doc(contract).sections[anchor]
            back = [i for i, t in self.doc(contract).uses if start <= i < stop
                    and (r := self.resolve(contract, t)) and r[0] == path]
            if not back:
                self.fail(path, line, f"{self.rel(contract)}#{anchor} does not link to this amendment")
        for i, target in doc.links:
            why = self.broken(path, target)
            if why:
                self.fail(path, i, f"link {target}: {why}")
        for i, use in doc.undefined:
            self.fail(path, i, f"reference link {use} has no definition")

    def check_pointers(self):
        """Every link in docs/ (or a top-level Markdown file) into docs/amendments resolves."""
        base = self.root / AMENDMENTS
        amendments = set(self.amendment_files())
        files = sorted(self.root.glob("*.md"))
        if (self.root / "docs").is_dir():
            files += sorted((self.root / "docs").rglob("*.md"))
        for path in files:
            if path in amendments:
                continue  # checked with the amendment
            for i, target in self.doc(path).links:
                resolved = self.resolve(path, target)
                if resolved is None or base not in resolved[0].parents:
                    continue
                why = self.broken(path, target)
                if why:
                    self.fail(path, i, f"link {target}: {why}")

    def check(self):
        files = self.amendment_files()
        for path in files:
            self.check_amendment(path)
        self.check_pointers()
        return len(files), self.errors

    def index(self):
        out = ["# Contract amendments", ""]
        rows = {}
        for path in self.amendment_files():
            parsed = self.header(path) if NAME.match(path.name) else None
            if parsed is None:
                continue
            text = path.read_text(encoding="utf-8").splitlines()[0][2:]
            key = path.parent.name
            rows.setdefault(key, []).append((int(NAME.match(path.name).group(1)), text,
                                             path.relative_to(self.root / AMENDMENTS).as_posix(),
                                             parsed[1]["Ratification"][1]))
        for key in sorted(rows):
            out += [f"## {key}", ""]
            out += [f"- [{text}]({link}): {ratification}"
                    for _, text, link, ratification in sorted(rows[key])]
            out.append("")
        return "\n".join(out)


def check(root):
    return Checker(root).check()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--index", action="store_true")
    args = parser.parse_args()
    checker = Checker(args.root)
    if args.index:
        print(checker.index())
        return 0
    count, errors = checker.check()
    for error in errors:
        print(f"amendments: {error}", file=sys.stderr)
    if errors:
        print(f"amendments: {len(errors)} problem(s); see docs/amendments/README.md", file=sys.stderr)
        return 1
    print(f"amendments: {count} amendment file(s) checked; headers, back-links and links resolve")
    return 0


if __name__ == "__main__":
    sys.exit(main())
