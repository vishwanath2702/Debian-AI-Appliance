"""Runtime staging security regressions."""

import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "build/stage-runtime-tree.py"


class StagingSecurity(unittest.TestCase):

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        self.source.mkdir(mode=0o755)
        self.destination = self.root / "destination"

    def file(self, name="file", mode=0o644):
        path = self.source / name
        path.write_text("fixture")
        path.chmod(mode)
        return path

    def stage(self, success=True, destination=None):
        target = destination or self.destination

        result = subprocess.run(
            [
                sys.executable, "-B", str(HELPER),
                str(self.source), str(target)
            ],
            capture_output=True,
            text=True,
            timeout=30
        )

        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(target.is_dir())
        else:
            self.assertNotEqual(result.returncode, 0)

        return result

    def mode(self, path):
        return stat.S_IMODE(path.stat().st_mode)

    def test_preserves_safe_modes(self):
        for mode in (0o644, 0o755, 0o600, 0o700, 0o444):
            self.file(str(mode), mode)

        self.stage()

        for mode in (0o644, 0o755, 0o600, 0o700, 0o444):
            self.assertEqual(
                self.mode(self.destination / str(mode)), mode
            )

    def test_normalizes_writable_file(self):
        source = self.file(mode=0o666)
        self.stage()

        self.assertEqual(self.mode(source), 0o666)
        self.assertEqual(
            self.mode(self.destination / "file"), 0o644
        )

    def test_private_directory(self):
        (self.source / "private").mkdir(mode=0o700)
        self.stage()

        self.assertEqual(
            self.mode(self.destination / "private"), 0o700
        )

    def test_normalizes_writable_directory(self):
        directory = self.source / "directory"
        directory.mkdir()
        directory.chmod(0o777)

        self.stage()

        self.assertEqual(self.mode(directory), 0o777)
        self.assertEqual(
            self.mode(self.destination / "directory"), 0o755
        )

    def test_cache_exclusion(self):
        (self.source / "__pycache__").mkdir()

        self.file("test.pyc")
        self.file("test.pyo")
        self.file("UPPER.PYC")
        self.file("module.py")

        self.stage()

        self.assertEqual(
            sorted(p.name for p in self.destination.iterdir()),
            ["module.py"]
        )

    def test_nested_cache(self):
        nested = self.source / "nested"
        nested.mkdir()

        (nested / "__pycache__").mkdir()
        (nested / "module.py").write_text("fixture")

        self.stage()

        self.assertFalse(
            (self.destination / "nested/__pycache__").exists()
        )

    def test_symlink_rejected(self):
        target = self.file()
        (self.source / "link").symlink_to(target)

        self.stage(False)
        self.assertFalse(self.destination.exists())

    def test_cache_symlink_rejected(self):
        (self.source / "__pycache__").symlink_to(self.root)

        self.stage(False)
        self.assertFalse(self.destination.exists())

    def test_hardlink_rejected(self):
        source = self.file()
        os.link(source, self.source / "second")

        self.stage(False)
        self.assertFalse(self.destination.exists())

    def test_fifo_rejected(self):
        os.mkfifo(self.source / "fifo")

        self.stage(False)
        self.assertFalse(self.destination.exists())

    def test_setuid_rejected(self):
        self.file(mode=0o4755)

        self.stage(False)
        self.assertFalse(self.destination.exists())

    def test_setgid_rejected(self):
        self.file(mode=0o2755)

        self.stage(False)
        self.assertFalse(self.destination.exists())

    def test_existing_destination_rejected(self):
        self.destination.mkdir()
        marker = self.destination / "marker"
        marker.write_text("preserve")

        self.stage(False)
        self.assertEqual(marker.read_text(), "preserve")

    def test_overlap_rejected(self):
        self.stage(False, self.source / "nested")
        self.assertFalse((self.source / "nested").exists())

    def test_symlinked_root_rejected(self):
        alias = self.root / "alias"
        alias.symlink_to(self.source)
        self.source = alias

        self.stage(False)
        self.assertFalse(self.destination.exists())


if __name__ == "__main__":
    unittest.main()
