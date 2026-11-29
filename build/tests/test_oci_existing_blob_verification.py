import hashlib
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_existing_blob_verification", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


class OCIExistingBlobVerificationTests(unittest.TestCase):
    def test_valid_existing_blob_passes_full_verification(self):
        payload = b"synthetic-valid-oci-blob"
        expected = digest(payload)

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            filename = "sha256-" + expected[7:]
            target = Path(directory) / filename
            target.write_bytes(payload)
            target.chmod(0o600)

            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                with MODULE.open_verified_oci_staged_blob(
                    fd, expected
                ) as reader:
                    verified = MODULE.verify_oci_blob_stream(
                        reader, expected, len(payload)
                    )

                self.assertEqual(verified, len(payload))
            finally:
                os.close(fd)

    def test_corrupted_existing_blob_fails_verification(self):
        original = b"synthetic-original-blob"
        corrupted = b"synthetic-corrupted-blob"
        expected = digest(original)

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            filename = "sha256-" + expected[7:]
            target = Path(directory) / filename
            target.write_bytes(corrupted)
            target.chmod(0o600)

            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                with MODULE.open_verified_oci_staged_blob(
                    fd, expected
                ) as reader:
                    with self.assertRaises(
                        MODULE.OCIBlobIntegrityError
                    ):
                        MODULE.verify_oci_blob_stream(
                            reader, expected, len(original)
                        )
            finally:
                os.close(fd)


if __name__ == "__main__":
    unittest.main()
