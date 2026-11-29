"""Offline regression tests for target APT acquisition."""

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]

SPEC = importlib.util.spec_from_file_location(
    "docker_target_acquire",
    ROOT / "build/docker-target-acquire.py",
)

MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class TargetAcquisitionTests(unittest.TestCase):

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)

        self.base = Path(self.temporary.name)
        self.root = self.base / "rootfs"
        self.sandbox = self.base / "sandbox"
        self.archives = self.base / "archives"

        for path in (
            self.root / "var/lib/dpkg",
            self.root / "etc/apt/sources.list.d",
            self.root / "usr/share/keyrings",
            self.sandbox,
            self.archives,
        ):
            path.mkdir(parents=True)

        self.status = self.root / "var/lib/dpkg/status"

        self.status.write_text(
            "Package: base-files\n"
            "Status: install ok installed\n"
            "Architecture: arm64\n"
            "Version: 1\n\n"
        )

        self.sources = self.root / "etc/apt/sources.list"

        self.sources.write_text(
            "deb https://deb.debian.org/debian "
            "fixture-release main\n"
        )

        self.keyring = (
            self.root /
            "usr/share/keyrings/debian-archive-keyring.pgp"
        )

        self.keyring.write_bytes(b"synthetic-keyring-fixture")

    def prepare(self):
        return MODULE.prepare(
            self.root, self.sandbox, self.archives
        )

    def configuration(self):
        return (self.sandbox / "isolated.conf").read_text()

    def test_target_architecture(self):
        self.prepare()

        self.assertIn(
            'APT::Architecture "arm64";',
            self.configuration(),
        )

    def test_target_repository(self):
        self.prepare()

        self.assertEqual(
            (self.sandbox / "sources.list").read_text(),
            self.sources.read_text(),
        )

    def test_authentication_required(self):
        self.prepare()

        for key in (
            "APT::Get::AllowUnauthenticated",
            "Acquire::AllowInsecureRepositories",
            "Acquire::AllowWeakRepositories",
            "Acquire::AllowDowngradeToInsecureRepositories",
        ):
            self.assertIn(
                f'{key} "false";',
                self.configuration(),
            )

    def test_host_configuration_isolation(self):
        with patch.dict(os.environ, {
            "APT_CONFIG": "/host/untrusted.conf",
            "http_proxy": "http://host.invalid",
        }):
            environment, _ = self.prepare()

        self.assertEqual(
            environment["APT_CONFIG"],
            str(self.sandbox / "isolated.conf"),
        )

        self.assertNotIn("http_proxy", environment)

    def test_trusted_override_rejected(self):
        self.sources.write_text(
            "deb [trusted=yes] "
            "https://deb.debian.org/debian fixture main\n"
        )

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_http_rejected(self):
        self.sources.write_text(
            "deb http://deb.debian.org/debian fixture main\n"
        )

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_foreign_repository_rejected(self):
        self.sources.write_text(
            "deb https://example.org/debian fixture main\n"
        )

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_missing_keyring_rejected(self):
        self.keyring.unlink()

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_symlink_keyring_rejected(self):
        self.keyring.unlink()
        other = self.base / "other-keyring"
        other.write_bytes(b"untrusted")
        self.keyring.symlink_to(other)

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_mixed_architecture_rejected(self):
        with self.status.open("a") as stream:
            stream.write(
                "Package: foreign\n"
                "Status: install ok installed\n"
                "Architecture: amd64\n"
                "Version: 1\n\n"
            )

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_deb822_rejected(self):
        source = (
            self.root /
            "etc/apt/sources.list.d/debian.sources"
        )

        source.write_text("Types: deb\n")

        with self.assertRaises(RuntimeError):
            self.prepare()

    def test_target_files_preserved(self):
        status = self.status.read_bytes()
        keyring = self.keyring.read_bytes()

        self.prepare()

        self.assertEqual(self.status.read_bytes(), status)
        self.assertEqual(self.keyring.read_bytes(), keyring)

        self.assertEqual(
            (self.sandbox / "status").read_bytes(),
            status,
        )

        self.assertEqual(
            (self.sandbox /
             "trusted.gpg.d/debian-archive.gpg").read_bytes(),
            keyring,
        )

        self.assertFalse(any(self.archives.iterdir()))


if __name__ == "__main__":
    unittest.main()
