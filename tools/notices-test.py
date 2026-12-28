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
ACCEPTED = ["Apache-2.0", "BSD-2-Clause", "MIT", "MPL-2.0"]
MIT = "Copyright (c) A. This notice shall be included in all copies or substantial portions of the Software."
MIT_TEXT = '[[text]]\ntitle = "a"\nfile = "a.txt"\npackages = ["a"]\nlicenses = ["MIT"]\n'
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
            path.write_text("text of {}. {}".format(file, MIT))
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

    def test_a_listed_license_must_be_accepted(self):
        self.package("a", files=["lib/LICENSE"])
        entry = '[crate.a]\nlicenses = ["LGPL-2.1"]\ninclude = ["lib/LICENSE"]\n'
        self.one(entry, "a in tools/notices/trellis.toml has the license LGPL-2.1", "ask the owner")
        self.one(entry + 'exception = "#1"\n', "has the license LGPL-2.1")

    def test_only_libgit2_may_have_an_exception(self):
        self.package("a")
        self.package("libgit2-sys")
        (self.root / "a.txt").write_text("GNU LESSER GENERAL PUBLIC LICENSE")
        text = '[[text]]\ntitle = "a"\nfile = "a.txt"\npackages = %s\nlicenses = ["LGPL-2.1"]\nexception = "#1"\n'
        self.one(text % '["a"]', "a.txt in tools/notices/trellis.toml has the license LGPL-2.1", "ask the owner")
        self.one(text % '["a", "libgit2-sys"]', "has the license LGPL-2.1")
        self.assertEqual(self.problems(text % '["libgit2-sys"]'), [])
        (self.root / "a.txt").write_text(" ")
        self.one(text % '["libgit2-sys"]', "a.txt, which is empty")

    def test_every_accepted_license_can_be_recognized(self):
        accepted = tomllib.loads((ROOT / "tools/notices/about.toml").read_text())["accepted"]
        self.assertEqual(sorted(set(accepted) - set(N.TERMS)), [])

    def test_a_package_without_a_license_in_the_report(self):
        self.package("a")
        self.about["licenses"] = []
        self.one("", "a 1.0.0 has no license in cargo-about's report")

    def test_a_missing_text(self):
        self.package("a", text=None)
        self.one("", "a 1.0.0 has no text for its license MIT", "tools/notices/texts/")
        (self.root / "a.txt").write_text(MIT)
        self.assertEqual(self.problems(MIT_TEXT), [])
        self.one(MIT_TEXT.replace('licenses = ["MIT"]\n', ""), "a 1.0.0 has no text for its license MIT")

    def test_a_text_that_is_not_the_license(self):
        self.package("a", text=None)
        for text, problem in ((None, "names a.txt, which doesn't exist"), ("", "names a.txt, which is empty"),
                              ("Copyright (c) A", "a.txt contains the license MIT, but its text isn't there")):
            if text is not None:
                (self.root / "a.txt").write_text(text)
            found = self.problems(MIT_TEXT)
            self.assertEqual(len(found), 2, found)
            self.assertIn(problem, found[0])
            self.assertIn("a 1.0.0 has no text for its license MIT", found[1])

    def test_a_package_that_changes_its_license_needs_the_new_text(self):
        self.package("a", "2.0.0", license="MPL-2.0", text=None)
        (self.root / "a.txt").write_text(MIT)
        self.one(MIT_TEXT, "a 2.0.0 has no text for its license MPL-2.0")

    def test_every_file_that_is_printed_has_text(self):
        self.package("a", files=["one/LICENSE", "two/LICENSE"])
        config = '[crate.a]\nlicenses = ["MIT"]\ninclude = ["one/LICENSE", "two/LICENSE"]\n'
        self.assertEqual(self.problems(config), [])
        (self.root / "a-1.0.0/two/LICENSE").write_text("\n")
        self.one(config, "includes two/LICENSE of a 1.0.0, which is empty")
        self.assertEqual(self.problems('[crate.a]\nlicenses = ["MIT"]\ninclude = ["one/LICENSE"]\n'
                                       '[crate.a.ignore]\n"two/LICENSE" = "not built"\n'), [])
        (self.root / "notice.txt").write_text("")
        self.one(config.replace(', "two/LICENSE"', "") + '[crate.a.ignore]\n"two/LICENSE" = "not built"\n'
                 '[[text]]\ntitle = "a notice"\nfile = "notice.txt"\n', "names notice.txt, which is empty")

    def test_a_listed_license_names_a_file_with_its_text(self):
        self.package("a", text=MIT, files=["lib/terms.txt"])
        entry = '[crate.a]\nlicenses = ["%s"]\n'
        self.one(entry % "BSD-2-Clause", "a contains the license BSD-2-Clause, but its text isn't there")
        (self.root / "a-1.0.0/lib/terms.txt").write_text("")
        self.one(entry % "BSD-2-Clause" + 'include = ["lib/terms.txt"]\n', "includes lib/terms.txt of a 1.0.0, which is empty")

    def test_a_package_file_without_text(self):
        self.package("a", text=" ")
        self.one("", "a 1.0.0 has no text for its license MIT")

    def test_the_standard_apache_text_is_enough(self):
        self.package("a", license="Apache-2.0", text=None)
        self.assertEqual(self.problems(), [])
        self.assertIn("standard text of Apache-2.0", N.render("trellis", N.packages(self.about), {}, self.root))

    def test_the_text_of_a_package_from_the_same_repository(self):
        self.package("a", text=None)
        self.one('[same]\na = "b"\n', "a 1.0.0 has no text for its license MIT")
        self.package("b", text="Copyright (c) B. " + MIT)
        self.assertEqual(self.problems('[same]\na = "b"\n'), [])
        text = N.render("trellis", N.packages(self.about), {"same": {"a": "b"}}, self.root)
        self.assertIn("For a 1.0.0, b 1.0.0:", text)
        self.assertNotIn("standard text", text)

    def test_a_package_from_the_same_repository_without_its_own_text(self):
        self.package("a", text=None)
        self.package("b", text=None)
        self.assertEqual(len(self.problems('[same]\na = "b"\n')), 2)

    def test_an_added_text_or_entry_that_is_no_longer_needed(self):
        self.package("a")
        (self.root / "b.txt").write_text("Copyright (c) B")
        self.one('[[text]]\ntitle = "b"\nfile = "b.txt"\npackages = ["b"]\n', "b.txt for the package b", "Remove")
        self.one('[crate.b]\ninclude = []\n', "the package b, which trellis no longer contains", "Remove")
        self.one('[crate.a.c]\nlib = "a library"\n', "C code in lib of a 1.0.0, but there is none", "Remove")
        self.one('[crate.a]\ninclude = ["lib/LICENSE"]\n', "lib/LICENSE in a 1.0.0, which isn't there")

    def test_new_c_code_and_license_files_inside_a_package(self):
        self.package("a", files=["deps/lib/x.c", "deps/lib/LICENSE", "tests/COPYING", "tests/y.c", "src/copying.rs"])
        found = self.problems()
        self.assertEqual(len(found), 2, found)
        self.assertIn("another license file, deps/lib/LICENSE.", found[0])
        self.assertIn("a 1.0.0 contains C code in deps/lib, which tools/notices/trellis.toml doesn't list", found[1])
        config = '[crate.a]\ninclude = ["deps/lib/LICENSE"]\n[crate.a.c]\n"deps/lib" = "lib"\n'
        self.assertEqual(self.problems(config), [])
        text = N.render("trellis", N.packages(self.about), tomllib.loads(config), self.root)
        self.assertIn("text of deps/lib/LICENSE", text)

    def test_new_c_code_beside_the_folders_that_are_listed(self):
        config = '[crate.a.c]\n"src" = "own"\n"deps/lib/**" = "lib"\n'
        self.package("a", files=["src/a.c", "src/new.c", "deps/lib/x.c", "deps/lib/sub/y.h"])
        self.assertEqual(self.problems(config), [])
        for file in ("deps/other/z.c", "deps/library/z.h", "src/vendored/z.S", "z.c"):
            self.about = {"crates": [], "licenses": []}
            self.package("a", file.replace("/", "-"), files=["src/a.c", "deps/lib/x.c", file])
            self.one(config, "contains C code in {}, which".format(Path(file).parent.as_posix()), "[crate.a.c]")

    def test_an_included_file_replaces_the_standard_text(self):
        self.package("a", text=None, files=["LICENSE.txt"])
        config = '[crate.a]\nlicenses = ["MIT"]\ninclude = ["LICENSE.txt"]\n'
        self.assertEqual(self.problems(config), [])
        text = N.render("trellis", N.packages(self.about), tomllib.loads(config), self.root)
        self.assertIn("text of LICENSE.txt", text)
        self.assertNotIn("standard text", text)

    def test_a_new_version_with_the_same_licenses_passes(self):
        config = '[crate.a]\ninclude = ["deps/lib/LICENSE"]\n[crate.a.c]\n"deps/lib" = "lib"\n'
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


class PinnedTests(unittest.TestCase):
    """The notices are for the driver release whose binaries the packages carry."""
    def differs(self, driver, source="0123456789ab", **changed):
        def read(path):
            return changed.get(Path(path).stem.replace("-", "_"), (ROOT / path).read_bytes())
        answers = {"pinned": '{"tag": "some-driver-0123456789ab"}', "source-hash": source + "cdef"}
        with patch.object(N, "driver_build", side_effect=lambda driver, command, *args: answers[command]):
            return N.pinned(driver, read)

    def test_other_sources_need_a_new_driver_release(self):
        [found] = self.differs("pyrefly", source="ba9876543210")
        self.assertIn("is some-driver-0123456789ab, and its sources changed since then", found)

    def test_another_toolchain_or_preparation_needs_a_new_driver_release(self):
        toolchain = b'[toolchain]\nchannel = "1.0.0"\n'
        for driver, script in N.DRIVERS.items():
            self.assertEqual(self.differs(driver), [])
            [found] = self.differs(driver, build=b"", rust_toolchain=toolchain)
            self.assertIn(script + " and the Rust toolchain changed since then", found)
            self.assertIn("`drivers/{}/Cargo.toml` and refresh that driver's `Cargo.lock`".format(driver), found)

    def test_a_comment_in_the_toolchain_file_changes_nothing(self):
        same = b"# another comment\n" + (ROOT / "rust-toolchain.toml").read_bytes()
        self.assertEqual(self.differs("pyrefly", rust_toolchain=same), [])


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
