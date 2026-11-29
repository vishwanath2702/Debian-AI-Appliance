import importlib.util
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


SOURCE = (
    Path(__file__).resolve().parents[2]
    / "engine/crates/engine/src/backend/iso/iso_payload_verifier.py"
)

spec = importlib.util.spec_from_file_location("iso_verifier", SOURCE)
verifier = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verifier)


class IsoPayloadVerifierTests(unittest.TestCase):

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(
            prefix="loom-iso-verifier-test-"
        )
        self.addCleanup(self.temp.cleanup)

        self.workspace = Path(self.temp.name)
        self.tree = self.workspace / "tree"
        self.root = self.tree / "daia"

        self.root.mkdir(parents=True)
        self.root.chmod(0o755)

        private = self.root / "private"
        private.mkdir(mode=0o700)

        fixtures = {
            "config": (0o644, b"configuration"),
            "private/settings": (0o600, b"private"),
            "helper": (0o755, b"executable"),
            "empty": (0o644, b""),
            "with spaces": (0o644, b"spaces"),
            "single'quote": (0o644, b"quote"),
            'double"quote': (0o644, b"quote"),
            "back\\slash": (0o644, b"backslash"),
            "unicode-\u03bb": (0o644, b"unicode"),
        }

        for name, (mode, data) in fixtures.items():
            path = self.root / name
            path.write_bytes(data)
            path.chmod(mode)

        self.expected = verifier.capture(self.root)
        self.tool = shutil.which("xorriso")

        self.assertIsNotNone(self.tool, "xorriso is required")

    def build(self, options=None):
        image = self.workspace / "fixture.iso"

        subprocess.run(
            [
                self.tool, "-as", "mkisofs",
                *(options or ["-R", "-uid", "0", "-gid", "0"]),
                "-o", str(image), str(self.tree)
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
            timeout=120
        )

        return image

    def verify(self, image):
        verifier.verify(
            self.tool, image, self.expected, self.root
        )

    def test_exact_real_iso(self):
        self.verify(self.build())

    def test_normalized_permissions(self):
        image = self.build(["-r"])

        with self.assertRaisesRegex(
            verifier.VerificationError, "metadata mismatch"
        ):
            self.verify(image)

    def test_nonroot_ownership(self):
        image = self.build(["-R", "-uid", "123", "-gid", "456"])

        with self.assertRaisesRegex(
            verifier.VerificationError, "Non-root ownership"
        ):
            self.verify(image)

    def test_missing_file(self):
        (self.root / "config").unlink()

        with self.assertRaisesRegex(
            verifier.VerificationError, "Missing ISO entries"
        ):
            self.verify(self.build())

    def test_unexpected_file(self):
        path = self.root / "unexpected"
        path.write_bytes(b"unexpected")
        path.chmod(0o644)

        with self.assertRaisesRegex(
            verifier.VerificationError, "Unexpected ISO entries"
        ):
            self.verify(self.build())

    def test_same_size_content_change(self):
        path = self.root / "config"
        path.write_bytes(b"X" * len(b"configuration"))

        with self.assertRaisesRegex(
            verifier.VerificationError, "ISO content mismatch"
        ):
            self.verify(self.build())

    def test_size_change(self):
        (self.root / "config").write_bytes(b"short")

        with self.assertRaisesRegex(
            verifier.VerificationError, "metadata mismatch"
        ):
            self.verify(self.build())

    def test_duplicate_metadata(self):
        line = "drwxr-xr-x 1 0 0 0 Nov 26 16:34 '/daia'\n"

        with self.assertRaisesRegex(
            verifier.VerificationError, "Duplicate ISO entry"
        ):
            verifier.parse_metadata(line + line)

    def test_malformed_metadata(self):
        with self.assertRaises(verifier.VerificationError):
            verifier.parse_metadata("unexpected output\n")

    def test_symbolic_link_metadata(self):
        with self.assertRaises(verifier.VerificationError):
            verifier.parse_metadata(
                "lrwxrwxrwx 1 0 0 0 Nov 26 16:34 '/daia/link'\n"
            )

    def test_empty_inventory(self):
        with self.assertRaisesRegex(
            verifier.VerificationError, "Missing ISO entries"
        ):
            verifier.compare_metadata(self.expected, {})

    def test_staged_change_after_packaging(self):
        image = self.build()
        (self.root / "config").write_bytes(b"changed")

        with self.assertRaisesRegex(
            verifier.VerificationError,
            "Staged payload changed"
        ):
            self.verify(image)

    def test_capture_rejects_symlinked_ancestor(self):
        alias = self.workspace / 'alias'
        alias.symlink_to(self.tree, target_is_directory=True)
        with self.assertRaises(verifier.VerificationError):
            verifier.capture(alias / 'daia')

    def test_capture_rejects_fifo(self):
        os.mkfifo(self.root / 'fifo')
        with self.assertRaises(verifier.VerificationError):
            verifier.capture(self.root)

    def test_capture_rejects_nested_symlink(self):
        (self.root / 'private' / 'alias').symlink_to(self.root / 'config')
        with self.assertRaises(verifier.VerificationError):
            verifier.capture(self.root)

    def test_descriptor_capture_matches_inventory(self):
        self.assertEqual(verifier.capture(self.root), self.expected)
        self.assertEqual(len(self.expected), 11)
        self.assertEqual(self.expected['/daia/config']['size'], 13)

    def test_capture_rejects_symlink(self):
        os.symlink(self.root / "config", self.root / "alias")

        with self.assertRaises(verifier.VerificationError):
            verifier.capture(self.root)

    def test_capture_rejects_writable_mode(self):
        (self.root / "config").chmod(0o666)

        with self.assertRaisesRegex(
            verifier.VerificationError, "Unsafe staged permissions"
        ):
            verifier.capture(self.root)

    def test_capture_rejects_hardlink(self):
        os.link(self.root / "config", self.root / "alias")

        with self.assertRaisesRegex(
            verifier.VerificationError, "Unexpected hard link"
        ):
            verifier.capture(self.root)


if __name__ == "__main__":
    unittest.main()
