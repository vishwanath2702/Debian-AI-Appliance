import hashlib
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_staging_replacement_race", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


class OCIStagingReplacementRaceTests(unittest.TestCase):
    def test_filename_can_change_after_staging_verification(self):
        config = b"verified-config"
        layer = b"verified-layer"

        manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": digest(config),
                "size": len(config),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": digest(layer),
                "size": len(layer),
            }],
        }

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            root = Path(directory)

            for payload in (config, layer):
                target = root / ("sha256-" + digest(payload)[7:])
                target.write_bytes(payload)
                target.chmod(0o600)

            directory_fd = os.open(
                directory,
                os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
            )

            try:
                with patch.object(
                    MODULE, "fetch_and_publish_oci_https_blob"
                ) as downloader:
                    staged = MODULE.stage_pgvector_oci_blobs(
                        plan, manifest, directory_fd
                    )
                    downloader.assert_not_called()

                self.assertEqual(len(staged), 2)

                replacement = root / "replacement"
                replacement.write_bytes(b"tampered-config")
                replacement.chmod(0o600)

                os.replace(replacement, root / staged[0])

                with MODULE.open_verified_oci_staged_blob(
                    directory_fd, digest(config)
                ) as reader:
                    observed = reader.read()

                self.assertEqual(observed, b"tampered-config")

                with MODULE.open_verified_oci_staged_blob(
                    directory_fd, digest(config)
                ) as reader:
                    with self.assertRaises(
                        MODULE.OCIBlobIntegrityError
                    ):
                        MODULE.verify_oci_blob_stream(
                            reader, digest(config), len(config)
                        )
            finally:
                os.close(directory_fd)


if __name__ == "__main__":
    unittest.main()
