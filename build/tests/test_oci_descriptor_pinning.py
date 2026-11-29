import hashlib
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_descriptor_pinning", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCIDescriptorPinningTests(unittest.TestCase):
    def test_open_descriptor_survives_filename_replacement(self):
        original = b"verified-original-content"
        replacement = b"untrusted-replacement-data"

        digest = "sha256:" + hashlib.sha256(original).hexdigest()
        filename = "sha256-" + digest[7:]

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            root = Path(directory)

            target = root / filename
            target.write_bytes(original)
            target.chmod(0o600)

            directory_fd = os.open(
                directory,
                os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
            )

            try:
                with MODULE.open_verified_oci_staged_blob(
                    directory_fd, digest
                ) as reader:
                    MODULE.verify_oci_blob_stream(
                        reader, digest, len(original)
                    )

                    reader.seek(0)

                    substitute = root / "substitute"
                    substitute.write_bytes(replacement)
                    substitute.chmod(0o600)

                    os.replace(substitute, target)

                    self.assertEqual(reader.read(), original)

                    reader.seek(0)
                    MODULE.verify_oci_blob_stream(
                        reader, digest, len(original)
                    )

                with MODULE.open_verified_oci_staged_blob(
                    directory_fd, digest
                ) as new_reader:
                    self.assertEqual(new_reader.read(), replacement)
            finally:
                os.close(directory_fd)


if __name__ == "__main__":
    unittest.main()
