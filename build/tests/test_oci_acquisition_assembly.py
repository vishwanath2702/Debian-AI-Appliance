import gzip
import hashlib
import importlib.util
import io
import json
import os
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_acquisition_assembly", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


class OCIAcquisitionAssemblyTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=Path.home())
        self.addCleanup(self.temporary.cleanup)

        self.directory = Path(self.temporary.name)
        os.chmod(self.directory, 0o700)

        layer_buffer = io.BytesIO()

        with tarfile.open(fileobj=layer_buffer, mode="w") as archive:
            content = b"synthetic pgvector archive\n"
            member = tarfile.TarInfo("hello.txt")
            member.size = len(content)
            archive.addfile(member, io.BytesIO(content))

        self.layer = layer_buffer.getvalue()
        self.compressed = gzip.compress(self.layer, mtime=0)

        self.config = json.dumps({
            "architecture": "amd64",
            "os": "linux",
            "rootfs": {
                "type": "layers",
                "diff_ids": [digest(self.layer)],
            },
        }, sort_keys=True, separators=(",", ":")).encode()

        self.manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": digest(self.config),
                "size": len(self.config),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": digest(self.compressed),
                "size": len(self.compressed),
            }],
        }

        self.plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

    def store(self, expected, actual=None):
        path = self.directory / ("sha256-" + digest(expected)[7:])
        path.write_bytes(expected if actual is None else actual)
        path.chmod(0o600)

    @patch.object(
        MODULE, "resolve_pgvector_oci_manifest"
    )
    def test_assembles_existing_verified_blobs_without_download(self, resolver):
        resolver.return_value = self.manifest
        self.store(self.config)
        self.store(self.compressed)

        with patch.object(
            MODULE, "fetch_and_publish_oci_https_blob"
        ) as downloader:
            result = MODULE.assemble_staged_pgvector_oci_image(
                self.plan,
                self.manifest,
                self.directory,
            )
            downloader.assert_not_called()

        self.assertEqual(result, self.directory / "pgvector.tar")

        with tarfile.open(result, "r:") as archive:
            layer_name = "blobs/sha256/" + digest(self.layer)[7:]
            self.assertEqual(
                archive.extractfile(layer_name).read(),
                self.layer,
            )

    @patch.object(
        MODULE, "resolve_pgvector_oci_manifest"
    )
    def test_rejects_corrupt_staged_blob_without_archive(self, resolver):
        resolver.return_value = self.manifest
        self.store(self.config)
        self.store(
            self.compressed,
            actual=b"X" * len(self.compressed),
        )

        with patch.object(
            MODULE, "fetch_and_publish_oci_https_blob"
        ) as downloader:
            with self.assertRaises(MODULE.OCIBlobIntegrityError):
                MODULE.assemble_staged_pgvector_oci_image(
                    self.plan,
                    self.manifest,
                    self.directory,
                )
            downloader.assert_not_called()

        self.assertFalse((self.directory / "pgvector.tar").exists())


if __name__ == "__main__":
    unittest.main()
