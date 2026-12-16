"""Tests for set_version.py: python scripts/test_set_version.py"""

import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import set_version  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent


class ParseTests(unittest.TestCase):
    def test_accepts_release_tags(self):
        self.assertEqual(set_version.parse("v0.2.0"), "0.2.0")
        self.assertEqual(set_version.parse("refs/tags/v10.0.31"), "10.0.31")
        self.assertEqual(set_version.parse("1.2.3"), "1.2.3")

    def test_refuses_other_tags(self):
        for bad in ["v1.2", "v1.2.3-beta.1", "v01.2.3", "latest", "v1.2.3.4", ""]:
            with self.assertRaises(ValueError, msg=bad):
                set_version.parse(bad)


class StampTests(unittest.TestCase):
    def test_stamps_a_copy_of_the_real_workspace(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            shutil.copy(ROOT / "Cargo.toml", root / "Cargo.toml")
            shutil.copy(ROOT / "Cargo.lock", root / "Cargo.lock")
            before_lock = (root / "Cargo.lock").read_text()

            result = subprocess.run(
                [sys.executable, str(ROOT / "scripts/set_version.py"), "v7.8.9", str(root)],
                capture_output=True, text=True, check=True,
            )
            self.assertEqual(result.stdout.strip(), "7.8.9")

            toml = (root / "Cargo.toml").read_text()
            self.assertIn('[workspace.package]\nversion = "7.8.9"', toml)
            lock = (root / "Cargo.lock").read_text()
            for name in set_version.WORKSPACE_CRATES:
                self.assertIn(f'name = "{name}"\nversion = "7.8.9"', lock)
            # Only the three workspace crates changed.
            changed = [a for a, b in zip(before_lock.splitlines(), lock.splitlines()) if a != b]
            self.assertEqual(len(changed), 3)

    def test_bad_tag_changes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            shutil.copy(ROOT / "Cargo.toml", root / "Cargo.toml")
            shutil.copy(ROOT / "Cargo.lock", root / "Cargo.lock")
            result = subprocess.run(
                [sys.executable, str(ROOT / "scripts/set_version.py"), "v1.0.0-rc1", str(root)],
                capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn("not a release version", result.stderr)
            self.assertEqual((root / "Cargo.toml").read_text(), (ROOT / "Cargo.toml").read_text())


if __name__ == "__main__":
    unittest.main()
