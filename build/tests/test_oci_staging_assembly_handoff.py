import gzip
import hashlib
import importlib.util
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
    "daia_oci_staging_assembly_handoff", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


class OCIStagingAssemblyHandoffTests(unittest.TestCase):
    def test_assembly_uses_pinned_layer_after_filename_replacement(self):
        import io

        layer_buffer = io.BytesIO()

        with tarfile.open(fileobj=layer_buffer, mode="w") as archive:
            content = b"synthetic offline pgvector layer\n"
            member = tarfile.TarInfo("hello.txt")
            member.size = len(content)
            archive.addfile(member, io.BytesIO(content))

        layer = layer_buffer.getvalue()
        compressed = gzip.compress(layer, mtime=0)

        config = json.dumps({
            "architecture": "amd64",
            "os": "linux",
            "rootfs": {
                "type": "layers",
                "diff_ids": [digest(layer)],
            },
        }, sort_keys=True, separators=(",", ":")).encode()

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
                "digest": digest(compressed),
                "size": len(compressed),
            }],
        }

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        with tempfile.TemporaryDirectory(dir=Path.home()) as directory:
            root = Path(directory)
            os.chmod(root, 0o700)

            for payload in (config, compressed):
                target = root / ("sha256-" + digest(payload)[7:])
                target.write_bytes(payload)
                target.chmod(0o600)

            directory_fd = MODULE.open_oci_staging_directory(
                str(root)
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

                descriptors = (
                    (digest(config), len(config)),
                    (digest(compressed), len(compressed)),
                )

                with MODULE.open_verified_oci_blob_readers(
                    directory_fd, descriptors
                ) as readers:
                    config_bytes = readers[0].read()

                    replacement = root / "replacement"
                    replacement.write_bytes(b"tampered layer")
                    replacement.chmod(0o600)
                    os.replace(replacement, root / staged[1])

                    destination = root / "pgvector.tar"

                    result = MODULE.assemble_verified_oci_archive(
                        manifest=manifest,
                        config_bytes=config_bytes,
                        compressed_layers=(readers[1],),
                        runtime_reference="pgvector/pgvector:pg17",
                        destination=destination,
                    )

                    self.assertEqual(result, destination)

                self.assertTrue(all(reader.closed for reader in readers))

                with tarfile.open(destination, "r:") as archive:
                    layer_name = (
                        "blobs/sha256/" + digest(layer)[7:]
                    )
                    self.assertEqual(
                        archive.extractfile(layer_name).read(),
                        layer,
                    )
            finally:
                os.close(directory_fd)


if __name__ == "__main__":
    unittest.main()
