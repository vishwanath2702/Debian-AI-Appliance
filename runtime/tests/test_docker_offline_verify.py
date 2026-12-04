"""Permanent offline Docker dependency verification tests."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "runtime/lib/docker-offline-verify.py"


class DockerOfflineTests(unittest.TestCase):

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(
            prefix="loom-docker-test-"
        )
        self.addCleanup(self.temporary.cleanup)

        self.base = Path(self.temporary.name)
        self.root = self.base / "rootfs"
        self.cache = self.base / "cache"
        self.cache.mkdir()

        self.status = self.root / "var/lib/dpkg/status"
        self.status.parent.mkdir(parents=True)

        self.status.write_text(
            "Package: fixture-base\n"
            "Status: install ok installed\n"
            "Priority: optional\n"
            "Section: misc\n"
            "Installed-Size: 1\n"
            "Maintainer: Loom Tests <tests@example.invalid>\n"
            "Architecture: amd64\n"
            "Version: 1.0\n"
            "Description: Synthetic installed package\n\n",
            encoding="utf-8",
        )

        self.status.chmod(0o644)
        self.original_status = self.status.read_bytes()

    def package(self, name, depends="", architecture="amd64"):
        directory = self.base / ("package-" + name)
        control = directory / "DEBIAN/control"

        control.parent.mkdir(parents=True)

        # Debian archive fixtures require explicit modes
        # even when the caller uses a restrictive umask.
        directory.chmod(0o755)
        control.parent.chmod(0o755)

        content = (
            f"Package: {name}\n"
            "Version: 1.0\n"
            f"Architecture: {architecture}\n"
            "Maintainer: Loom Tests <tests@example.invalid>\n"
            "Description: Synthetic offline test package\n"
        )

        if depends:
            content += f"Depends: {depends}\n"

        control.write_text(content, encoding="utf-8")
        control.chmod(0o644)

        archive = (
            self.cache / f"{name}_1.0_{architecture}.deb"
        )

        result = subprocess.run(
            [
                "/usr/bin/dpkg-deb",
                "--root-owner-group",
                "--build",
                str(directory),
                str(archive),
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=30,
        )

        self.assertEqual(
            result.returncode, 0, result.stdout
        )

        archive.chmod(0o644)
        return archive

    def complete(self):
        self.package("docker.io", "containerd")
        self.package("docker-cli")
        self.package("containerd")

    def execute(self, arguments, expected, marker):
        result = subprocess.run(
            [
                sys.executable, "-B",
                str(HELPER), *map(str, arguments),
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=90,
        )

        self.assertEqual(
            result.returncode, expected, result.stdout
        )
        self.assertIn(marker, result.stdout)
        self.assertEqual(
            self.status.read_bytes(),
            self.original_status,
        )

        return result.stdout

    def invoke(self, expected, marker):
        return self.execute(
            [self.root, self.cache],
            expected, marker,
        )

    def test_complete_dependency_closure(self):
        self.complete()
        self.invoke(0, "OFFLINE_DOCKER_CLOSURE=PASS")

    def test_complete_local_archive_acquisition(self):
        self.complete()

        output = self.invoke(
            0, "OFFLINE_DOCKER_ACQUISITION=PASS"
        )

        acquisitions = [
            line for line in output.splitlines()
            if line.startswith("Get:")
        ]

        self.assertEqual(
            len(acquisitions), 3, output
        )

        self.assertNotIn(
            "unsandboxed as root", output
        )

        for line in acquisitions:
            self.assertNotIn("http://", line)
            self.assertNotIn("https://", line)

    def test_runtime_installation_contract(self):
        module = (
            ROOT / "runtime/modules/docker.sh"
        ).read_text()

        self.assertIn(
            "/usr/bin/unshare --net --", module
        )

        self.assertIn(
            '--install "$docker_package_directory"',
            module,
        )

        self.assertNotIn("--no-download", module)

    def test_empty_cache(self):
        self.invoke(1, "Empty Docker archive collection")

    def test_missing_dependency(self):
        self.package("docker.io", "containerd")
        self.package("docker-cli")
        self.invoke(
            1, "Offline Docker dependency closure failed"
        )

    def test_missing_docker_cli(self):
        self.package("docker.io")
        self.invoke(1, "Required Docker packages missing")

    def test_wrong_architecture(self):
        self.package("docker.io", architecture="arm64")
        self.package("docker-cli")
        self.invoke(1, "Incompatible package")

    def test_symlink_archive(self):
        archive = self.package("docker.io")
        target = self.base / archive.name
        archive.rename(target)
        archive.symlink_to(target)
        self.invoke(1, "Unsafe input")

    def test_writable_archive(self):
        archive = self.package("docker.io")
        archive.chmod(0o666)
        self.invoke(1, "Unsafe input")

    def test_invalid_archive(self):
        archive = self.cache / "invalid.deb"
        archive.write_bytes(b"not a Debian archive")
        archive.chmod(0o644)
        self.invoke(1, "Invalid Debian archive")

    def payload(self, configuration):
        payload = self.base / "payload"
        config = payload / "config/pragna.conf"
        config.parent.mkdir(parents=True)
        config.write_text(configuration, encoding="utf-8")
        config.chmod(0o644)
        return payload

    def build_gate(self, payload, expected, marker):
        self.execute(
            ["--build-payload", self.root, payload],
            expected, marker,
        )

    def test_build_gate_enabled(self):
        self.complete()

        payload = self.payload(
            'DAIA_ENABLE_DOCKER="true"\n'
        )

        packages = payload / "payload/packages"
        packages.mkdir(parents=True)
        self.cache.rename(packages / "docker")

        self.build_gate(
            payload, 0, "OFFLINE_DOCKER_CLOSURE=PASS"
        )

    def test_build_gate_disabled(self):
        payload = self.payload(
            'DAIA_ENABLE_DOCKER="false"\n'
        )

        self.build_gate(
            payload, 0, "OFFLINE_DOCKER_CLOSURE=DISABLED"
        )

    def test_build_gate_missing_flag(self):
        payload = self.payload("# Missing Docker flag\n")
        self.build_gate(payload, 1, "Invalid Docker flag")

    def test_build_gate_duplicate_flag(self):
        payload = self.payload(
            'DAIA_ENABLE_DOCKER="true"\n'
            'DAIA_ENABLE_DOCKER="false"\n'
        )

        self.build_gate(payload, 1, "Invalid Docker flag")


if __name__ == "__main__":
    unittest.main()
