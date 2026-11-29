import importlib.util
import sys
import unittest
from pathlib import Path
from unittest.mock import patch, sentinel


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_acquisition_entrypoint", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCIAcquisitionEntrypointTests(unittest.TestCase):
    def setUp(self):
        self.reference = "pgvector/pgvector:pg17"
        self.digest = "sha256:" + "a" * 64

    def test_acquisition_forwards_trusted_plan_and_token(self):
        manifest = {"synthetic": "manifest"}

        with (
            patch.object(
                MODULE,
                "fetch_docker_hub_anonymous_token",
                return_value="synthetic-token",
            ) as token_fetch,
            patch.object(
                MODULE,
                "resolve_pgvector_oci_manifest",
                return_value=manifest,
            ) as resolver,
            patch.object(
                MODULE,
                "assemble_staged_pgvector_oci_image",
                return_value=sentinel.archive,
            ) as assembler,
        ):
            result = MODULE.acquire_pgvector_offline_image(
                self.reference,
                self.digest,
                sentinel.staging,
                connection_factory=sentinel.factory,
            )

        self.assertIs(result, sentinel.archive)

        plan = MODULE.plan_pgvector_oci_acquisition(
            self.reference, self.digest
        )

        token_fetch.assert_called_once_with(
            plan,
            connection_factory=sentinel.factory,
        )

        resolver.assert_called_once_with(
            plan,
            bearer_token="synthetic-token",
            connection_factory=sentinel.factory,
        )

        assembler.assert_called_once_with(
            plan,
            manifest,
            sentinel.staging,
            bearer_token="synthetic-token",
            connection_factory=sentinel.factory,
        )

    def test_token_failure_prevents_resolution_and_assembly(self):
        with (
            patch.object(
                MODULE,
                "fetch_docker_hub_anonymous_token",
                side_effect=MODULE.DockerHubTokenError(
                    "Synthetic token failure"
                ),
            ),
            patch.object(
                MODULE,
                "resolve_pgvector_oci_manifest",
            ) as resolver,
            patch.object(
                MODULE,
                "assemble_staged_pgvector_oci_image",
            ) as assembler,
        ):
            with self.assertRaises(MODULE.DockerHubTokenError):
                MODULE.acquire_pgvector_offline_image(
                    self.reference,
                    self.digest,
                    sentinel.staging,
                )

        resolver.assert_not_called()
        assembler.assert_not_called()

    def test_invalid_digest_prevents_network_activity(self):
        with (
            patch.object(
                MODULE,
                "fetch_docker_hub_anonymous_token",
            ) as token_fetch,
            patch.object(
                MODULE,
                "resolve_pgvector_oci_manifest",
            ) as resolver,
        ):
            with self.assertRaises(ValueError):
                MODULE.acquire_pgvector_offline_image(
                    self.reference,
                    "not-a-digest",
                    sentinel.staging,
                )

        token_fetch.assert_not_called()
        resolver.assert_not_called()


if __name__ == "__main__":
    unittest.main()
