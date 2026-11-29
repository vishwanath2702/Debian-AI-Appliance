import contextlib
import importlib.util
import io
import sys
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_cli_tests", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCICLITests(unittest.TestCase):
    def setUp(self):
        self.digest = "sha256:" + "a" * 64
        self.arguments = [
            "--reference", "pgvector/pgvector:pg17",
            "--trusted-digest", self.digest,
            "--staging-directory", "/synthetic/staging",
        ]

    def test_successful_dispatch(self):
        output = io.StringIO()

        with patch.object(
            MODULE,
            "acquire_pgvector_offline_image",
            return_value=Path("/synthetic/staging/pgvector.tar"),
        ) as acquire:
            with contextlib.redirect_stdout(output):
                result = MODULE.main(self.arguments)

        self.assertEqual(result, 0)
        acquire.assert_called_once_with(
            "pgvector/pgvector:pg17",
            self.digest,
            "/synthetic/staging",
        )
        self.assertIn("Verified offline OCI archive", output.getvalue())

    def test_missing_digest_rejected_without_acquisition(self):
        arguments = [
            "--reference", "pgvector/pgvector:pg17",
            "--staging-directory", "/synthetic/staging",
        ]

        with patch.object(
            MODULE, "acquire_pgvector_offline_image"
        ) as acquire:
            with contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as raised:
                    MODULE.main(arguments)

        self.assertEqual(raised.exception.code, 2)
        acquire.assert_not_called()

    def test_acquisition_failure_returns_nonzero(self):
        error_output = io.StringIO()

        with patch.object(
            MODULE,
            "acquire_pgvector_offline_image",
            side_effect=MODULE.OCIManifestError(
                "Synthetic failure"
            ),
        ):
            with contextlib.redirect_stderr(error_output):
                result = MODULE.main(self.arguments)

        self.assertEqual(result, 1)
        self.assertIn("OCI acquisition failed", error_output.getvalue())

    def test_error_output_does_not_expose_token(self):
        secret = "synthetic-secret-token-do-not-print"
        error_output = io.StringIO()

        with patch.object(
            MODULE,
            "acquire_pgvector_offline_image",
            side_effect=MODULE.OCIManifestError(secret),
        ):
            with contextlib.redirect_stderr(error_output):
                result = MODULE.main(self.arguments)

        self.assertEqual(result, 1)
        self.assertNotIn(secret, error_output.getvalue())


if __name__ == "__main__":
    unittest.main()
