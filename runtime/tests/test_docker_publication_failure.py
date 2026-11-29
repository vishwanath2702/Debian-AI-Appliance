"""Isolated Docker acquisition and publication regression tests."""

import hashlib
import importlib.util
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]

SPEC = importlib.util.spec_from_file_location(
    "target_acquire",
    ROOT / "build/docker-target-acquire.py",
)

ACQUIRE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ACQUIRE)


class AcquisitionFailureTests(unittest.TestCase):

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)

        self.base = Path(temporary.name)
        self.root = self.base / "rootfs"
        self.archives = self.base / "archives"

        for path in (
            self.root / "var/lib/dpkg",
            self.root / "etc/apt",
            self.root / "usr/share/keyrings",
            self.archives,
        ):
            path.mkdir(parents=True)

        self.status = self.root / "var/lib/dpkg/status"

        self.status.write_text(
            "Package: base-files\n"
            "Status: install ok installed\n"
            "Architecture: amd64\n"
            "Version: 1\n\n"
        )

        (self.root / "etc/apt/sources.list").write_text(
            "deb https://deb.debian.org/debian trixie main\n"
        )

        (
            self.root /
            "usr/share/keyrings/debian-archive-keyring.pgp"
        ).write_bytes(b"fixture-keyring")

    def test_authentication_failure_stops_download(self):
        error = subprocess.CalledProcessError(
            100, ["/usr/bin/apt-get", "update"]
        )

        with patch.object(
            ACQUIRE.subprocess, "run", side_effect=error
        ) as runner:
            with self.assertRaises(
                subprocess.CalledProcessError
            ):
                ACQUIRE.acquire(self.root, self.archives)

        self.assertEqual(runner.call_count, 1)
        self.assertEqual(
            runner.call_args.args[0],
            ["/usr/bin/apt-get", "update"],
        )
        self.assertFalse(any(self.archives.iterdir()))

    def test_download_failure_propagates(self):
        error = subprocess.CalledProcessError(
            100, ["/usr/bin/apt-get", "install"]
        )

        with patch.object(
            ACQUIRE.subprocess,
            "run",
            side_effect=[None, error],
        ) as runner:
            with self.assertRaises(
                subprocess.CalledProcessError
            ):
                ACQUIRE.acquire(self.root, self.archives)

        self.assertEqual(runner.call_count, 2)
        self.assertIn(
            "--download-only", runner.call_args.args[0]
        )
        self.assertIn(
            "--no-remove", runner.call_args.args[0]
        )

    def test_download_timeout_propagates(self):
        error = subprocess.TimeoutExpired(
            ["/usr/bin/apt-get", "install"], 3600
        )

        with patch.object(
            ACQUIRE.subprocess,
            "run",
            side_effect=[None, error],
        ):
            with self.assertRaises(
                subprocess.TimeoutExpired
            ):
                ACQUIRE.acquire(self.root, self.archives)

    def test_target_status_change_rejected(self):
        calls = []

        def runner(command, **kwargs):
            calls.append(command)

            if len(calls) == 2:
                with self.status.open("a") as stream:
                    stream.write("\n# changed fixture\n")

        with patch.object(
            ACQUIRE.subprocess, "run", side_effect=runner
        ):
            with self.assertRaisesRegex(
                RuntimeError, "Target package state changed"
            ):
                ACQUIRE.acquire(self.root, self.archives)


class PublicationFailureTests(unittest.TestCase):

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)

        self.base = Path(temporary.name)
        self.project = self.base / "project"
        self.target = self.base / "rootfs"
        self.fixtures = self.base / "fixtures"
        self.bin = self.base / "bin"

        self.parent = self.project / "payload/packages"
        self.cache = self.parent / "docker"

        for path in (
            self.project / "build",
            self.project / "runtime/lib",
            self.target / "var/lib/dpkg",
            self.fixtures,
            self.bin,
            self.cache,
        ):
            path.mkdir(parents=True)

        (self.target / "var/lib/dpkg/status").write_text(
            "fixture target status\n"
        )

        self.fetch = (
            self.project / "build/fetch-docker-packages.sh"
        )

        shutil.copyfile(
            ROOT / "build/fetch-docker-packages.sh",
            self.fetch,
        )

        (self.cache / "previous-cache.deb").write_bytes(
            b"existing-cache-must-survive"
        )

        self.before = self.snapshot(self.cache)

        self.build_deb("docker.io")
        self.build_deb("docker-cli")

        self.acquisition_marker = self.base / "acquisition-called"
        self.verifier_marker = self.base / "verifier-called"
        self.publication_marker = self.base / "publication-failed"

        helper = (
            self.project / "build/docker-target-acquire.py"
        )

        helper.write_text(
            "import os, shutil, signal, sys\n"
            "from pathlib import Path\n"
            "mode = os.environ['FIXTURE_MODE']\n"
            "Path(os.environ['ACQUIRE_MARKER']).touch()\n"
            "destination = Path(sys.argv[2])\n"
            "fixtures = Path(os.environ['FIXTURE_DIR'])\n"
            "if mode == 'auth-failure':\n"
            "    sys.exit(100)\n"
            "if mode == 'empty':\n"
            "    sys.exit(0)\n"
            "shutil.copyfile(fixtures / 'docker.io.deb', "
            "destination / 'docker.io.deb')\n"
            "if mode == 'interrupted':\n"
            "    os.kill(os.getppid(), signal.SIGTERM)\n"
            "    sys.exit(143)\n"
            "if mode == 'download-failure':\n"
            "    sys.exit(100)\n"
            "if mode == 'missing-cli':\n"
            "    sys.exit(0)\n"
            "if mode == 'corrupt':\n"
            "    (destination / 'docker-cli.deb')"
            ".write_bytes(b'corrupt')\n"
            "    sys.exit(0)\n"
            "shutil.copyfile(fixtures / 'docker-cli.deb', "
            "destination / 'docker-cli.deb')\n"
        )

        verifier = (
            self.project /
            "runtime/lib/docker-offline-verify.py"
        )

        verifier.write_text(
            "import os, sys\n"
            "from pathlib import Path\n"
            "Path(os.environ['VERIFY_MARKER']).touch()\n"
            "if os.environ['FIXTURE_MODE'] == "
            "'closure-failure':\n"
            "    sys.exit(1)\n"
            "print('OFFLINE_DOCKER_CLOSURE=PASS')\n"
        )

        mv = self.bin / "mv"

        mv.write_text(
            "#!/bin/bash\n"
            "if [[ \"$FIXTURE_MODE\" == publish-failure ]]; then\n"
            "    for argument in \"$@\"; do\n"
            "        if [[ \"$argument\" == */.docker-fetch.* ]]; then\n"
            "            : > \"$PUBLISH_MARKER\"\n"
            "            exit 71\n"
            "        fi\n"
            "    done\n"
            "fi\n"
            "exec /usr/bin/mv \"$@\"\n"
        )

        mv.chmod(0o755)

    def build_deb(self, package):
        directory = self.base / ("package-" + package)
        control = directory / "DEBIAN"
        control.mkdir(parents=True)

        metadata = control / "control"

        metadata.write_text(
            f"Package: {package}\n"
            "Version: 1.0\n"
            "Architecture: all\n"
            "Maintainer: Fixture <fixture@example.invalid>\n"
            "Description: Local regression fixture\n"
        )

        # Verified in Step 1539A.
        # Keep the private workspace and restrictive umask.
        directory.chmod(0o755)
        control.chmod(0o755)
        metadata.chmod(0o644)

        archive = self.fixtures / (package + ".deb")

        result = subprocess.run(
            [
                "/usr/bin/dpkg-deb",
                "--root-owner-group",
                "--build",
                str(directory),
                str(archive),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=60,
        )

        self.assertEqual(
            result.returncode, 0, result.stdout
        )

        result = subprocess.run(
            [
                "/usr/bin/dpkg-deb",
                "-f", str(archive), "Package",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=60,
        )

        self.assertEqual(
            result.returncode, 0, result.stdout
        )
        self.assertEqual(result.stdout.strip(), package)

    def snapshot(self, directory):
        return {
            path.name: (
                hashlib.sha256(path.read_bytes()).hexdigest(),
                path.stat().st_mode & 0o7777,
            )
            for path in sorted(directory.iterdir())
            if path.is_file()
        }

    def execute(self, mode):
        environment = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": str(self.base),
            "LC_ALL": "C",
            "FIXTURE_MODE": mode,
            "FIXTURE_DIR": str(self.fixtures),
            "ACQUIRE_MARKER": str(self.acquisition_marker),
            "VERIFY_MARKER": str(self.verifier_marker),
            "PUBLISH_MARKER": str(self.publication_marker),
        }

        return subprocess.run(
            ["/bin/bash", str(self.fetch), str(self.target)],
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=60,
        )

    def assert_preserved(
        self, mode, verifier_called=False, expected_exit=None
    ):
        result = self.execute(mode)

        self.assertTrue(
            self.acquisition_marker.exists(),
            result.stdout,
        )

        self.assertNotEqual(
            result.returncode, 0, result.stdout
        )

        if expected_exit is not None:
            self.assertEqual(
                result.returncode,
                expected_exit,
                result.stdout,
            )

        self.assertEqual(
            self.snapshot(self.cache), self.before
        )

        self.assertEqual(
            self.verifier_marker.exists(),
            verifier_called,
            result.stdout,
        )

        self.assertEqual(
            self.publication_marker.exists(),
            mode == "publish-failure",
            result.stdout,
        )

        self.assertFalse(
            list(self.parent.glob(".docker-fetch.*"))
        )

        self.assertFalse(
            list(self.parent.glob(".docker-backup.*"))
        )

    def test_authentication_failure_preserves_cache(self):
        self.assert_preserved(
            "auth-failure", expected_exit=100
        )

    def test_partial_download_preserves_cache(self):
        self.assert_preserved(
            "download-failure", expected_exit=100
        )

    def test_interruption_preserves_cache(self):
        self.assert_preserved(
            "interrupted", expected_exit=143
        )

    def test_empty_acquisition_preserves_cache(self):
        self.assert_preserved("empty", expected_exit=1)

    def test_missing_cli_preserves_cache(self):
        self.assert_preserved("missing-cli", expected_exit=1)

    def test_corrupt_archive_preserves_cache(self):
        self.assert_preserved("corrupt")

    def test_dependency_failure_preserves_cache(self):
        self.assert_preserved(
            "closure-failure",
            verifier_called=True,
            expected_exit=1,
        )

    def test_publication_failure_restores_cache(self):
        self.assert_preserved(
            "publish-failure",
            verifier_called=True,
            expected_exit=71,
        )

    def test_successful_publication_retains_backup(self):
        result = self.execute("success")

        self.assertEqual(
            result.returncode, 0, result.stdout
        )

        self.assertTrue(self.acquisition_marker.exists())
        self.assertTrue(self.verifier_marker.exists())

        self.assertEqual(
            set(self.snapshot(self.cache)),
            {"docker.io.deb", "docker-cli.deb"},
        )

        for archive in self.cache.glob("*.deb"):
            self.assertEqual(
                archive.stat().st_mode & 0o7777,
                0o644,
            )

        backups = list(
            self.parent.glob(".docker-backup.*")
        )

        self.assertEqual(len(backups), 1)
        self.assertEqual(
            self.snapshot(backups[0]), self.before
        )

        self.assertFalse(
            list(self.parent.glob(".docker-fetch.*"))
        )


if __name__ == "__main__":
    unittest.main()
