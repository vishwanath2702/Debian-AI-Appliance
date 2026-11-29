"""Secure build file staging and manifest collision tests."""

import hashlib
import importlib.util
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "build/stage-build-file.py"

spec = importlib.util.spec_from_file_location("stage_file", HELPER)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class BuildFileSecurity(unittest.TestCase):

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        self.source.write_bytes(b"fixture\n")
        self.source.chmod(0o644)
        self.target = self.root / "destination"

    def invoke(self, mode="0644", option=None, success=True):
        command = [
            sys.executable, "-B", str(HELPER),
            str(self.source), str(self.target), mode
        ]

        if option is not None:
            command.append(option)

        result = subprocess.run(
            command, capture_output=True,
            text=True, timeout=30
        )

        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)

        self.assertFalse(list(self.root.rglob(".loom-stage-*")))

    def test_regular_file(self):
        self.invoke()
        self.assertEqual(self.target.read_bytes(), b"fixture\n")
        self.assertEqual(self.target.stat().st_nlink, 1)
        self.assertEqual(
            stat.S_IMODE(self.target.stat().st_mode), 0o644
        )

    def test_executable_mode(self):
        self.invoke("0755")
        self.assertEqual(
            stat.S_IMODE(self.target.stat().st_mode), 0o755
        )

    def test_private_mode(self):
        self.invoke("0600")
        self.assertEqual(
            stat.S_IMODE(self.target.stat().st_mode), 0o600
        )

    def test_create_missing_parents(self):
        self.target = self.root / "new/nested/file"
        self.invoke()
        self.assertEqual(self.target.read_bytes(), b"fixture\n")
        self.assertEqual(
            stat.S_IMODE(self.target.parent.stat().st_mode), 0o755
        )

    def test_source_symlink(self):
        alias = self.root / "alias"
        alias.symlink_to(self.source)
        self.source = alias
        self.invoke(success=False)
        self.assertFalse(self.target.exists())

    def test_source_ancestor_symlink(self):
        directory = self.root / "directory"
        directory.mkdir()
        alias = self.root / "alias"
        alias.symlink_to(directory)
        (directory / "file").write_text("fixture")
        self.source = alias / "file"
        self.invoke(success=False)

    def test_source_hardlink(self):
        os.link(self.source, self.root / "second")
        self.invoke(success=False)
        self.assertFalse(self.target.exists())

    def test_source_fifo(self):
        self.source.unlink()
        os.mkfifo(self.source)
        self.invoke(success=False)

    def test_source_setuid(self):
        self.source.chmod(0o4755)
        self.invoke(success=False)

    def test_source_setgid(self):
        self.source.chmod(0o2755)
        self.invoke(success=False)

    def test_existing_destination(self):
        self.target.write_bytes(b"preserve")
        self.invoke(success=False)
        self.assertEqual(self.target.read_bytes(), b"preserve")

    def test_destination_symlink(self):
        victim = self.root / "victim"
        victim.write_bytes(b"preserve")
        self.target.symlink_to(victim)
        self.invoke(success=False)
        self.assertEqual(victim.read_bytes(), b"preserve")

    def test_destination_ancestor_symlink(self):
        directory = self.root / "directory"
        directory.mkdir()
        alias = self.root / "alias"
        alias.symlink_to(directory)
        self.target = alias / "file"
        self.invoke(success=False)
        self.assertFalse((directory / "file").exists())

    def test_writable_destination_parent(self):
        directory = self.root / "unsafe"
        directory.mkdir()
        directory.chmod(0o777)
        self.target = directory / "file"
        self.invoke(success=False)

    def test_unsafe_destination_mode(self):
        self.invoke("0666", success=False)

    def test_special_destination_mode(self):
        self.invoke("4755", success=False)

    def test_verified_checksum(self):
        digest = hashlib.sha256(self.source.read_bytes()).hexdigest()
        self.invoke(option=digest)
        self.assertEqual(self.target.read_bytes(), b"fixture\n")

    def test_checksum_mismatch(self):
        self.invoke(option="0" * 64, success=False)
        self.assertFalse(self.target.exists())

    def test_empty_verified_archive(self):
        self.source.write_bytes(b"")
        digest = hashlib.sha256(b"").hexdigest()
        self.invoke(option=digest, success=False)

    def test_atomic_collision(self):
        self.target.write_bytes(b"preserve")
        fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY)

        try:
            with self.assertRaises(FileExistsError):
                module.rename_noreplace(
                    fd, self.source.name,
                    fd, self.target.name
                )
        finally:
            os.close(fd)

        self.assertEqual(self.target.read_bytes(), b"preserve")
        self.assertEqual(self.source.read_bytes(), b"fixture\n")

    def manifest_fixture(self):
        directory = self.root / "manifests"
        directory.mkdir()
        self.source = directory / "ollama-release.json"
        self.source.write_bytes(b"fixture\n")
        self.source.chmod(0o644)
        self.target = self.root / "ollama-release.json"

    def test_manifest_absent(self):
        self.manifest_fixture()
        self.invoke(option="--identical-ollama-manifest")
        self.assertEqual(self.target.read_bytes(), b"fixture\n")

    def test_manifest_identical(self):
        self.manifest_fixture()
        self.target.write_bytes(b"fixture\n")
        self.target.chmod(0o644)
        inode = self.target.stat().st_ino

        self.invoke(option="--identical-ollama-manifest")

        self.assertEqual(self.target.stat().st_ino, inode)

    def test_manifest_conflict(self):
        self.manifest_fixture()
        self.target.write_bytes(b"conflict")
        self.target.chmod(0o644)

        self.invoke(
            option="--identical-ollama-manifest",
            success=False
        )

        self.assertEqual(self.target.read_bytes(), b"conflict")

    def test_manifest_wrong_mode(self):
        self.manifest_fixture()
        self.target.write_bytes(b"fixture\n")
        self.target.chmod(0o666)

        self.invoke(
            option="--identical-ollama-manifest",
            success=False
        )

    def test_manifest_symlink(self):
        self.manifest_fixture()
        self.target.symlink_to(self.source)

        self.invoke(
            option="--identical-ollama-manifest",
            success=False
        )

        self.assertTrue(self.target.is_symlink())

    def test_exception_not_generic(self):
        self.invoke(
            option="--identical-ollama-manifest",
            success=False
        )

    def test_builder_wrapper(self):
        builder = (ROOT / "build/build-payload.sh").read_text()

        self.assertIn(
            '/usr/bin/python3 -B "$PROJECT_ROOT/build/stage-build-file.py"',
            builder
        )

        self.assertIn(
            '0644 --identical-ollama-manifest || return 1',
            builder
        )


if __name__ == "__main__":
    unittest.main()
