"""Regression tests for Loom workspace initialization."""

import importlib.util
import os
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = (
    Path(__file__).resolve().parents[1]
    / "initialize-workspace.py"
)

SPEC = importlib.util.spec_from_file_location(
    "initialize_workspace",
    SCRIPT,
)

MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


@unittest.skipIf(os.geteuid() == 0, "Requires non-root execution")
class WorkspaceInitializationTests(unittest.TestCase):

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / "build").mkdir(mode=0o700)

    def test_fresh_clone_initialization(self):
        MODULE.initialize(self.root)

        for relative in MODULE.DIRECTORIES:
            path = self.root / relative
            self.assertTrue(path.is_dir())
            self.assertEqual(
                stat.S_IMODE(path.stat().st_mode),
                0o700,
            )

    def test_initialization_is_idempotent(self):
        MODULE.initialize(self.root)

        before = {
            name: (self.root / name).stat().st_ino
            for name in MODULE.DIRECTORIES
        }

        MODULE.initialize(self.root)

        after = {
            name: (self.root / name).stat().st_ino
            for name in MODULE.DIRECTORIES
        }

        self.assertEqual(before, after)

    def test_existing_content_is_preserved(self):
        MODULE.initialize(self.root)
        marker = self.root / "output/existing.iso"
        marker.write_bytes(b"existing content")

        MODULE.initialize(self.root)

        self.assertEqual(marker.read_bytes(), b"existing content")

    def test_existing_permissions_are_preserved(self):
        path = self.root / "iso"
        path.mkdir(mode=0o750)
        path.chmod(0o750)

        MODULE.initialize(self.root)

        self.assertEqual(
            stat.S_IMODE(path.stat().st_mode),
            0o750,
        )

    def test_destination_symlink_is_rejected(self):
        with tempfile.TemporaryDirectory() as external:
            (self.root / "output").symlink_to(
                external,
                target_is_directory=True,
            )

            with self.assertRaises((OSError, ValueError)):
                MODULE.initialize(self.root)

            self.assertEqual(list(Path(external).iterdir()), [])
            self.assertFalse((self.root / "iso").exists())

    def test_intermediate_symlink_is_rejected(self):
        (self.root / "build").rmdir()

        with tempfile.TemporaryDirectory() as external:
            (self.root / "build").symlink_to(
                external,
                target_is_directory=True,
            )

            with self.assertRaises((OSError, ValueError)):
                MODULE.initialize(self.root)

            self.assertEqual(list(Path(external).iterdir()), [])

    def test_regular_file_collision_is_rejected(self):
        path = self.root / "output"
        path.write_bytes(b"do not replace")

        with self.assertRaises((OSError, ValueError)):
            MODULE.initialize(self.root)

        self.assertEqual(path.read_bytes(), b"do not replace")
        self.assertFalse((self.root / "iso").exists())

    def test_world_writable_directory_is_rejected(self):
        path = self.root / "work"
        path.mkdir()
        path.chmod(0o777)

        with self.assertRaises(ValueError):
            MODULE.initialize(self.root)

        self.assertFalse((self.root / "iso").exists())

    def test_root_execution_is_rejected(self):
        with patch.object(MODULE.os, "geteuid", return_value=0):
            with self.assertRaises(ValueError):
                MODULE.initialize(self.root)

        self.assertFalse((self.root / "iso").exists())


if __name__ == "__main__":
    unittest.main()
