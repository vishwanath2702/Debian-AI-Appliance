import hashlib
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_verified_descriptor_handoff", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


class OCIVerifiedDescriptorHandoffTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)

        self.directory = Path(self.temporary.name)
        os.chmod(self.directory, 0o700)

        self.directory_fd = os.open(
            self.directory,
            os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
        )
        self.addCleanup(os.close, self.directory_fd)

    def store(self, data):
        name = "sha256-" + digest(data)[7:]
        path = self.directory / name
        path.write_bytes(data)
        path.chmod(0o600)
        return digest(data)

    def test_keeps_verified_readers_open_during_consumption(self):
        config = b"verified-config"
        layer = b"verified-layer"

        descriptors = (
            (self.store(config), len(config)),
            (self.store(layer), len(layer)),
        )

        with MODULE.open_verified_oci_blob_readers(
            self.directory_fd, descriptors
        ) as readers:
            self.assertEqual(len(readers), 2)
            self.assertEqual(readers[0].read(), config)
            self.assertEqual(readers[1].read(), layer)

        self.assertTrue(all(reader.closed for reader in readers))

    def test_rejects_corrupt_blob_before_handoff(self):
        expected = b"expected-content"
        expected_digest = digest(expected)

        path = self.directory / (
            "sha256-" + expected_digest[7:]
        )
        path.write_bytes(b"corrupted-content")
        path.chmod(0o600)

        with self.assertRaises(MODULE.OCIBlobIntegrityError):
            with MODULE.open_verified_oci_blob_readers(
                self.directory_fd,
                ((expected_digest, len(expected)),),
            ):
                self.fail("Corrupt blob reached consumer")

    def test_filename_replacement_does_not_redirect_open_reader(self):
        original = b"trusted-original"
        expected_digest = self.store(original)

        with MODULE.open_verified_oci_blob_readers(
            self.directory_fd,
            ((expected_digest, len(original)),),
        ) as readers:
            replacement = self.directory / "replacement"
            replacement.write_bytes(b"untrusted-content")
            replacement.chmod(0o600)

            target = self.directory / (
                "sha256-" + expected_digest[7:]
            )
            os.replace(replacement, target)

            self.assertEqual(readers[0].read(), original)


if __name__ == "__main__":
    unittest.main()
