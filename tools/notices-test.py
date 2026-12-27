#!/usr/bin/env python3
"""Offline checks of tools/notices.py on small made-up packages (#1991)."""
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("notices", Path(__file__).with_name("notices.py"))
N = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(N)

ROOT = Path(__file__).resolve().parents[1]
ACCEPTED = ["Apache-2.0", "MIT", "MPL-2.0"]
# What cargo-about 0.9.3 prints for a license that isn't on the list.
REFUSAL = """error: failed to satisfy license requirements
   ┌─ /home/me/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/some-name-0.2.0+c.1/Cargo.toml:21:12
   │
21 │ license = "LGPL-3.0"
   │            --------

2026-12-27T22:47:34.481261Z [ERROR] encountered 1 errors resolving licenses, unable to generate output
"""


class NoticesTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.about = {"crates": [], "licenses": []}

    def package(self, name, version="1.0.0", license="MIT", text="Copyright (c) A", files=()):
        """A package under `license`; `text` None is one without a license file."""
        folder = self.root / "{}-{}".format(name, version)
        for file in ("Cargo.toml", "src/lib.rs", *files):
            path = folder / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("text of " + file)
        crate = {"name": name, "version": version, "manifest_path": str(folder / "Cargo.toml")}
        self.about["crates"].append({"package": crate})
        self.about["licenses"].append({"id": license, "text": text or "standard text of " + license,
                                       "source_path": text and str(folder / "LICENSE"), "used_by": [{"crate": crate}]})

    def problems(self, config=""):
        return N.problems("trellis", N.packages(self.about), tomllib.loads(config), ACCEPTED, self.root)

    def one(self, config, *parts):
        found = self.problems(config)
        self.assertEqual(len(found), 1, found)
        for part in parts:
            self.assertIn(part, found[0])

    def test_a_refused_license_names_the_package_the_license_and_what_to_do(self):
        refused = subprocess.CompletedProcess([], 1, "", REFUSAL)
        with patch.object(N.subprocess, "run", side_effect=[subprocess.CompletedProcess([], 0), refused]), \
                patch.object(N, "cargo_about", return_value="cargo-about"), \
                self.assertRaisesRegex(N.Refused, r"^some-name 0\.2\.0\+c\.1 has the license LGPL-3\.0, .*about\.toml"
                                                  r" doesn't accept\. Use another package, or ask the owner"):
            N.report("trellis")

    def test_a_listed_license_must_be_accepted_or_an_exception(self):
        self.package("a", files=["lib/a.c"])
        entry = '[crate.a]\nc = "a library"\nlicenses = ["LGPL-2.1"]\n'
        self.one(entry, "a in tools/notices/trellis.toml has the license LGPL-2.1", "ask the owner")
        self.assertEqual(self.problems(entry + 'exception = "#1"\n'), [])

    def test_a_missing_text(self):
        self.package("a", text=None)
        self.one("", "a 1.0.0 has no text for its license MIT", "tools/notices/texts/")
        (self.root / "a.txt").write_text("Copyright (c) A")
        self.assertEqual(self.problems('[[text]]\ntitle = "a"\nfile = "a.txt"\npackages = ["a"]\n'), [])
        self.one('[[text]]\ntitle = "a"\nfile = "b.txt"\npackages = ["a"]\n', "b.txt, which doesn't exist")

    def test_the_standard_apache_text_is_enough(self):
        self.package("a", license="Apache-2.0", text=None)
        self.assertEqual(self.problems(), [])
        self.assertIn("standard text of Apache-2.0", N.render("trellis", N.packages(self.about), {}, self.root))

    def test_the_text_of_a_package_from_the_same_repository(self):
        self.package("a", text=None)
        self.one('[same]\na = "b"\n', "a has the license text of b", "doesn't contain")
        self.package("b", text="Copyright (c) B")
        self.assertEqual(self.problems('[same]\na = "b"\n'), [])
        text = N.render("trellis", N.packages(self.about), {"same": {"a": "b"}}, self.root)
        self.assertIn("For a 1.0.0, b 1.0.0:", text)
        self.assertNotIn("standard text", text)

    def test_an_added_text_or_entry_that_is_no_longer_needed(self):
        self.package("a")
        (self.root / "b.txt").write_text("Copyright (c) B")
        self.one('[[text]]\ntitle = "b"\nfile = "b.txt"\npackages = ["b"]\n', "b.txt for the package b", "Remove")
        self.one('[crate.b]\nc = "a library"\n', "the package b, which trellis no longer contains", "Remove")
        self.one('[crate.a]\nc = "a library"\n', "a 1.0.0 contains C code, but it doesn't", "Remove `c`")
        self.one('[crate.a]\ninclude = ["lib/LICENSE"]\n', "lib/LICENSE in a 1.0.0, which isn't there")

    def test_new_c_code_and_license_files_inside_a_package(self):
        self.package("a", files=["deps/lib/x.c", "deps/lib/LICENSE", "tests/COPYING", "tests/y.c", "src/copying.rs"])
        found = self.problems()
        self.assertEqual(len(found), 2, found)
        self.assertIn("another license file, deps/lib/LICENSE.", found[0])
        self.assertIn("a 1.0.0 contains C code that tools/notices/trellis.toml doesn't list", found[1])
        config = '[crate.a]\nc = "lib"\ninclude = ["deps/lib/LICENSE"]\n'
        self.assertEqual(self.problems(config), [])
        text = N.render("trellis", N.packages(self.about), tomllib.loads(config), self.root)
        self.assertIn("text of deps/lib/LICENSE", text)

    def test_an_included_file_replaces_the_standard_text(self):
        self.package("a", text=None, files=["LICENSE.txt"])
        config = '[crate.a]\ninclude = ["LICENSE.txt"]\n'
        self.assertEqual(self.problems(config), [])
        text = N.render("trellis", N.packages(self.about), tomllib.loads(config), self.root)
        self.assertIn("text of LICENSE.txt", text)
        self.assertNotIn("standard text", text)

    def test_a_new_version_with_the_same_licenses_passes(self):
        config = '[crate.a]\nc = "lib"\ninclude = ["deps/lib/LICENSE"]\n'
        for version in ("1.0.0", "2.0.0"):
            self.about = {"crates": [], "licenses": []}
            self.package("a", version, files=["deps/lib/x.c", "deps/lib/LICENSE"])
            self.assertEqual(self.problems(config), [])

    def test_the_notices_say_where_mpl_source_is_and_leave_trellis_out(self):
        self.package("trellis", license="BUSL-1.1")
        self.package("a", license="MPL-2.0")
        text = N.render("trellis", N.packages(self.about), {}, self.root)
        self.assertIn("a 1.0.0: MPL-2.0\n    Its source code is available under the MPL-2.0, at no charge:"
                      " https://crates.io/crates/a/1.0.0", text)
        self.assertNotIn("BUSL", text)


class Libgit2Tests(unittest.TestCase):
    """The libgit2 text is copied by hand; #2011 removes it with these tests."""
    def setUp(self):
        self.text = (ROOT / "tools/notices/texts/libgit2.txt").read_text(encoding="utf-8")
        lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
        self.version = re.search(r'name = "libgit2-sys"\nversion = "([^"]+)"', lock).group(1)

    def test_the_text_is_for_the_locked_libgit2(self):
        self.assertIn("libgit2-sys " + self.version + ".", self.text,
                      "libgit2-sys changed: compare the text with the new source, then update the version there")

    def test_the_reftable_notice_is_the_vendored_one(self):
        cargo = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
        found = list(cargo.glob("registry/src/*/libgit2-sys-{}/libgit2/deps/reftable/LICENSE".format(self.version)))
        if not found:
            self.skipTest("the libgit2-sys source is not in the Cargo registry")
        self.assertIn(found[0].read_text(encoding="utf-8"), self.text)


if __name__ == "__main__":
    unittest.main()
