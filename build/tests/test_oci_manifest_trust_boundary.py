import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_manifest_trust_boundary", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCIManifestTrustBoundaryTests(unittest.TestCase):
    def test_orchestrator_rejects_manifest_without_trusted_resolution(self):
        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        untrusted_manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": "sha256:" + "b" * 64,
                "size": 100,
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": "sha256:" + "c" * 64,
                "size": 200,
            }],
        }

        with tempfile.TemporaryDirectory(dir=Path.home()) as directory:
            with patch.object(
                MODULE,
                "resolve_pgvector_oci_manifest",
                side_effect=MODULE.OCIManifestError(
                    "Trusted manifest resolution failed"
                ),
            ) as resolver:
                with patch.object(
                    MODULE, "stage_pgvector_oci_blobs"
                ) as staging:
                    with patch.object(
                        MODULE, "open_verified_oci_blob_readers",
                        side_effect=MODULE.OCIManifestError(
                            "Untrusted manifest reached blob consumption"
                        ),
                    ):
                        with self.assertRaises(MODULE.OCIManifestError):
                            MODULE.assemble_staged_pgvector_oci_image(
                                plan,
                                untrusted_manifest,
                                directory,
                            )

                    resolver.assert_called_once()
                    staging.assert_not_called()

            self.assertFalse(
                (Path(directory) / "pgvector.tar").exists()
            )


    def test_rejects_manifest_different_from_trusted_resolution(self):
        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

        def manifest(config_digest):
            return {
                "schemaVersion": 2,
                "mediaType":
                    "application/vnd.oci.image.manifest.v1+json",
                "config": {
                    "mediaType":
                        "application/vnd.oci.image.config.v1+json",
                    "digest": config_digest,
                    "size": 100,
                },
                "layers": [{
                    "mediaType":
                        "application/vnd.oci.image.layer.v1.tar+gzip",
                    "digest": "sha256:" + "c" * 64,
                    "size": 200,
                }],
            }

        trusted = manifest("sha256:" + "b" * 64)
        untrusted = manifest("sha256:" + "d" * 64)

        with tempfile.TemporaryDirectory(dir=Path.home()) as directory:
            with patch.object(
                MODULE,
                "resolve_pgvector_oci_manifest",
                return_value=trusted,
            ) as resolver:
                with patch.object(
                    MODULE, "stage_pgvector_oci_blobs"
                ) as staging:
                    with self.assertRaises(MODULE.OCIManifestError):
                        MODULE.assemble_staged_pgvector_oci_image(
                            plan,
                            untrusted,
                            directory,
                        )

                    resolver.assert_called_once()
                    staging.assert_not_called()

            self.assertFalse(
                (Path(directory) / "pgvector.tar").exists()
            )


if __name__ == "__main__":
    unittest.main()
