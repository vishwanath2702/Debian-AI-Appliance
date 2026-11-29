import importlib.util
import os
import stat
import tempfile
import unittest
from pathlib import Path


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location("daia_oci_fetcher", FETCHER)
MODULE = importlib.util.module_from_spec(SPEC)
import sys
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class StagedBlobOpenTests(unittest.TestCase):
    DIGEST = "sha256:" + "a" * 64

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=Path.home())
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.directory.chmod(0o700)
        self.directory_fd = os.open(
            self.directory,
            os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
        )
        self.addCleanup(os.close, self.directory_fd)
        self.filename = "sha256-" + self.DIGEST[7:]

    def test_opens_regular_private_blob(self):
        path = self.directory / self.filename
        path.write_bytes(b"sample compressed blob")
        path.chmod(0o600)

        with MODULE.open_verified_oci_staged_blob(
            self.directory_fd, self.DIGEST
        ) as reader:
            self.assertEqual(reader.read(), b"sample compressed blob")

    def test_rejects_symlink(self):
        target = self.directory / "target"
        target.write_bytes(b"not trusted")
        (self.directory / self.filename).symlink_to(target)

        with self.assertRaises(OSError):
            MODULE.open_verified_oci_staged_blob(
                self.directory_fd, self.DIGEST
            )

    def test_rejects_world_readable_blob(self):
        path = self.directory / self.filename
        path.write_bytes(b"not private")
        path.chmod(0o644)

        with self.assertRaises(MODULE.OCIStagingError):
            MODULE.open_verified_oci_staged_blob(
                self.directory_fd, self.DIGEST
            )

    def test_rejects_directory(self):
        (self.directory / self.filename).mkdir()

        with self.assertRaises(MODULE.OCIStagingError):
            MODULE.open_verified_oci_staged_blob(
                self.directory_fd, self.DIGEST
            )

    def test_rejects_invalid_digest(self):
        with self.assertRaises(MODULE.ImageReferenceError):
            MODULE.open_verified_oci_staged_blob(
                self.directory_fd, "../invalid"
            )


    def test_staged_blob_integrates_with_archive_assembler(self):
        import gzip
        import hashlib
        import io
        import json
        import tarfile

        layer = b"synthetic OCI layer\\n"
        compressed = gzip.compress(layer, mtime=0)

        compressed_digest = (
            "sha256:" + hashlib.sha256(compressed).hexdigest()
        )
        diff_id = "sha256:" + hashlib.sha256(layer).hexdigest()

        config = json.dumps(
            {
                "architecture": "amd64",
                "os": "linux",
                "rootfs": {
                    "type": "layers",
                    "diff_ids": [diff_id],
                },
            },
            sort_keys=True,
            separators=(",", ":"),
        ).encode()

        config_digest = "sha256:" + hashlib.sha256(config).hexdigest()

        manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": config_digest,
                "size": len(config),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": compressed_digest,
                "size": len(compressed),
            }],
        }

        staged_name = "sha256-" + compressed_digest[7:]
        staged_path = self.directory / staged_name
        staged_path.write_bytes(compressed)
        staged_path.chmod(0o600)

        destination = self.directory / "pgvector.tar"

        with MODULE.open_verified_oci_staged_blob(
            self.directory_fd, compressed_digest
        ) as reader:
            result = MODULE.assemble_verified_oci_archive(
                manifest=manifest,
                config_bytes=config,
                compressed_layers=[reader],
                runtime_reference="pgvector/pgvector:pg17",
                destination=destination,
            )

        self.assertEqual(result, destination)

        with tarfile.open(destination, "r") as archive:
            self.assertEqual(
                archive.extractfile(
                    "blobs/sha256/" + diff_id[7:]
                ).read(),
                layer,
            )

    def test_tampered_staged_blob_rejected_by_assembler(self):
        import gzip
        import hashlib
        import json

        layer = b"expected OCI layer\\n"
        compressed = gzip.compress(layer, mtime=0)

        compressed_digest = (
            "sha256:" + hashlib.sha256(compressed).hexdigest()
        )
        diff_id = "sha256:" + hashlib.sha256(layer).hexdigest()

        config = json.dumps(
            {
                "architecture": "amd64",
                "os": "linux",
                "rootfs": {
                    "type": "layers",
                    "diff_ids": [diff_id],
                },
            },
            sort_keys=True,
            separators=(",", ":"),
        ).encode()

        manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": "sha256:" + hashlib.sha256(config).hexdigest(),
                "size": len(config),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": compressed_digest,
                "size": len(compressed),
            }],
        }

        staged_path = self.directory / (
            "sha256-" + compressed_digest[7:]
        )
        staged_path.write_bytes(b"X" * len(compressed))
        staged_path.chmod(0o600)

        destination = self.directory / "pgvector.tar"

        with MODULE.open_verified_oci_staged_blob(
            self.directory_fd, compressed_digest
        ) as reader:
            with self.assertRaises(MODULE.OCIBlobIntegrityError):
                MODULE.assemble_verified_oci_archive(
                    manifest=manifest,
                    config_bytes=config,
                    compressed_layers=[reader],
                    runtime_reference="pgvector/pgvector:pg17",
                    destination=destination,
                )

        self.assertFalse(destination.exists())




if __name__ == "__main__":
    unittest.main()
