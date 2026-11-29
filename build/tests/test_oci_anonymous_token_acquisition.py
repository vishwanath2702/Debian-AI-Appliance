import importlib.util
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_anonymous_token", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCIAnonymousTokenAcquisitionTests(unittest.TestCase):
    def setUp(self):
        self.plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "a" * 64,
        )

    def test_fetches_and_validates_anonymous_token(self):
        payload = json.dumps({
            "token": "synthetic-public-token"
        }).encode("utf-8")

        with patch.object(
            MODULE,
            "fetch_oci_https_response",
            return_value=payload,
        ) as transport:
            token = MODULE.fetch_docker_hub_anonymous_token(
                self.plan
            )

        self.assertEqual(token, "synthetic-public-token")

        request = MODULE.build_oci_token_http_request(self.plan)

        transport.assert_called_once_with(
            request.url,
            max_bytes=65536,
        )

    def test_rejects_invalid_token_response(self):
        payload = json.dumps({
            "token": "invalid token with spaces"
        }).encode("utf-8")

        with patch.object(
            MODULE,
            "fetch_oci_https_response",
            return_value=payload,
        ):
            with self.assertRaises(MODULE.DockerHubTokenError):
                MODULE.fetch_docker_hub_anonymous_token(
                    self.plan
                )

    def test_rejects_invalid_json(self):
        with patch.object(
            MODULE,
            "fetch_oci_https_response",
            return_value=b"not-json",
        ):
            with self.assertRaises(MODULE.DockerHubTokenError):
                MODULE.fetch_docker_hub_anonymous_token(
                    self.plan
                )


if __name__ == "__main__":
    unittest.main()
