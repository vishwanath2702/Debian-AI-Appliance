import hashlib
import importlib.util
import json
import sys
import unittest
import os
import tempfile
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_blob_orchestration", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(payload):
    return "sha256:" + hashlib.sha256(payload).hexdigest()


class OCIBlobOrchestrationTests(unittest.TestCase):
    def test_stages_config_and_layers_with_verified_transport(self):
        config = b'{"architecture":"amd64","os":"linux"}'
        layer = b"synthetic-compressed-layer"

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

        calls = []

        def fake_download(
            url,
            trusted_digest,
            expected_size,
            directory_fd,
            connection_factory=None,
            bearer_token=None,
        ):
            calls.append((
                url, trusted_digest, expected_size,
                directory_fd, bearer_token,
            ))
            return "sha256-" + trusted_digest[7:]

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            directory_fd = os.open(
                directory,
                os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
            )
            try:
                with patch.object(
                    MODULE,
                    "fetch_and_publish_oci_https_blob",
                    side_effect=fake_download,
                ):
                    result = MODULE.stage_pgvector_oci_blobs(
                        plan,
                        manifest,
                        directory_fd=directory_fd,
                        bearer_token="test-token",
                    )
            finally:
                os.close(directory_fd)

        self.assertEqual(len(calls), 2)
        self.assertEqual(
            [call[1] for call in calls],
            [digest(config), digest(layer)],
        )
        self.assertEqual(
            [call[2] for call in calls],
            [len(config), len(layer)],
        )
        self.assertTrue(all(call[3] == directory_fd for call in calls))
        self.assertTrue(
            all(call[4] == "test-token" for call in calls)
        )

        base = (
            "https://registry-1.docker.io/v2/"
            "pgvector/pgvector/blobs/"
        )
        self.assertEqual(
            [call[0] for call in calls],
            [base + digest(config), base + digest(layer)],
        )
        self.assertEqual(len(result), 2)


    def test_propagates_second_download_failure(self):
        config = b"config"
        layer = b"layer"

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

        calls = []

        def fail_second(url, trusted_digest, expected_size,
                        directory_fd, connection_factory=None,
                        bearer_token=None):
            calls.append(trusted_digest)
            if len(calls) == 2:
                raise OSError("synthetic download failure")
            return "sha256-" + trusted_digest[7:]

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            directory_fd = os.open(
                directory,
                os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
            )
            try:
                with patch.object(
                    MODULE,
                    "fetch_and_publish_oci_https_blob",
                    side_effect=fail_second,
                ):
                    with self.assertRaisesRegex(OSError, "synthetic download"):
                        MODULE.stage_pgvector_oci_blobs(
                            plan, manifest, directory_fd=directory_fd
                        )
            finally:
                os.close(directory_fd)

        self.assertEqual(len(calls), 2)

    def test_rejects_duplicate_blob_download(self):
        config = b"config"
        layer = b"same-layer"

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
            }, {
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": digest(layer),
                "size": len(layer),
            }],
        }

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        calls = []

        def fake_download(url, trusted_digest, expected_size,
                          directory_fd, connection_factory=None,
                          bearer_token=None):
            calls.append(trusted_digest)
            return "sha256-" + trusted_digest[7:]

        with tempfile.TemporaryDirectory() as directory:
            os.chmod(directory, 0o700)
            directory_fd = os.open(
                directory,
                os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
            )
            try:
                with patch.object(
                    MODULE,
                    "fetch_and_publish_oci_https_blob",
                    side_effect=fake_download,
                ):
                    result = MODULE.stage_pgvector_oci_blobs(
                        plan, manifest, directory_fd=directory_fd
                    )
            finally:
                os.close(directory_fd)

        self.assertEqual(
            calls,
            [digest(config), digest(layer)],
        )
        self.assertEqual(len(result), 3)
        self.assertEqual(result[1], result[2])

    def test_rejects_invalid_manifest_before_download(self):
        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        with patch.object(
            MODULE,
            "fetch_and_publish_oci_https_blob",
        ) as downloader:
            with self.assertRaises(MODULE.OCIManifestError):
                MODULE.stage_pgvector_oci_blobs(
                    plan, {"schemaVersion": 1}, directory_fd=123
                )

            downloader.assert_not_called()


    def test_rejects_conflicting_sizes_before_download(self):
        config = b"config"
        layer = b"repeated-layer"

        manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": digest(config),
                "size": len(config),
            },
            "layers": [
                {
                    "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                    "digest": digest(layer),
                    "size": len(layer),
                },
                {
                    "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                    "digest": digest(layer),
                    "size": len(layer) + 1,
                },
            ],
        }

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        with patch.object(
            MODULE,
            "fetch_and_publish_oci_https_blob",
        ) as downloader:
            with self.assertRaises(MODULE.OCIManifestError):
                MODULE.stage_pgvector_oci_blobs(
                    plan,
                    manifest,
                    directory_fd=123,
                    bearer_token="test-token",
                )

            downloader.assert_not_called()


if __name__ == "__main__":
    unittest.main()
