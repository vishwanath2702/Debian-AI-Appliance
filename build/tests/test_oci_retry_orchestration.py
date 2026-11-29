import hashlib
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location("daia_oci_retry_tests", FETCHER)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def manifest_for(config, layer):
    return {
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


def plan():
    return MODULE.plan_pgvector_oci_acquisition(
        "pgvector/pgvector:pg17",
        "sha256:" + "a" * 64,
    )


class OCIRetryOrchestrationTests(unittest.TestCase):
    def test_reuses_valid_existing_config_without_download(self):
        config = b"valid-existing-config"
        layer = b"new-layer"

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            filename = "sha256-" + digest(config)[7:]
            target = Path(directory) / filename
            target.write_bytes(config)
            target.chmod(0o600)

            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                calls = []

                def download(url, trusted_digest, expected_size,
                             directory_fd, connection_factory=None,
                             bearer_token=None):
                    calls.append(trusted_digest)
                    return "sha256-" + trusted_digest[7:]

                with patch.object(
                    MODULE,
                    "fetch_and_publish_oci_https_blob",
                    side_effect=download,
                ):
                    result = MODULE.stage_pgvector_oci_blobs(
                        plan(), manifest_for(config, layer), fd
                    )

                self.assertEqual(calls, [digest(layer)])
                self.assertEqual(result[0], filename)
            finally:
                os.close(fd)

    def test_rejects_corrupted_existing_blob_without_download(self):
        config = b"correct-config"
        corrupted = b"wrong-content"
        layer = b"new-layer"

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            filename = "sha256-" + digest(config)[7:]
            target = Path(directory) / filename
            target.write_bytes(corrupted)
            target.chmod(0o600)

            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                with patch.object(
                    MODULE,
                    "fetch_and_publish_oci_https_blob",
                ) as downloader:
                    with self.assertRaises(
                        MODULE.OCIBlobIntegrityError
                    ):
                        MODULE.stage_pgvector_oci_blobs(
                            plan(), manifest_for(config, layer), fd
                        )

                    downloader.assert_not_called()

                self.assertEqual(target.read_bytes(), corrupted)
            finally:
                os.close(fd)

    def test_downloads_missing_blob(self):
        config = b"missing-config"
        layer = b"missing-layer"

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                calls = []

                def download(url, trusted_digest, expected_size,
                             directory_fd, connection_factory=None,
                             bearer_token=None):
                    calls.append(trusted_digest)
                    return "sha256-" + trusted_digest[7:]

                with patch.object(
                    MODULE,
                    "fetch_and_publish_oci_https_blob",
                    side_effect=download,
                ):
                    result = MODULE.stage_pgvector_oci_blobs(
                        plan(), manifest_for(config, layer), fd
                    )

                self.assertEqual(
                    calls, [digest(config), digest(layer)]
                )
                self.assertEqual(len(result), 2)
            finally:
                os.close(fd)


if __name__ == "__main__":
    unittest.main()
