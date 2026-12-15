import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]

spec = importlib.util.spec_from_file_location(
    "loom_evidence_test",
    ROOT / "build/acquire-debian-evidence.py",
)

M = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = M
spec.loader.exec_module(M)


class EvidenceTests(unittest.TestCase):

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.destination = self.root / "evidence"

    def approve(self, operation, plan):
        return M.APPROVAL.Approval(
            operation,
            M.APPROVAL.plan_digest(operation, plan),
        )

    def key(self, destination):
        destination.write_bytes(b"fixture key")

    def download(self, entry, destination):
        destination.write_bytes(
            entry["name"].encode()
        )

    def verify(self, directory):
        self.assertEqual(
            {path.name for path in directory.iterdir()},
            {
                "SHA256SUMS",
                "SHA256SUMS.sign",
                M.KEY_NAME,
            },
        )

    def execute(self, **overrides):
        options = {
            "request_approval": self.approve,
            "downloader": self.download,
            "key_provider": self.key,
            "verifier": self.verify,
        }

        options.update(overrides)

        return M.acquire(
            self.destination, **options
        )

    def test_repository_contract(self):
        self.assertEqual(
            M.release_contract()["release"], "13.8.0"
        )

        self.assertEqual(
            set(M.evidence_hashes()),
            {"SHA256SUMS", "SHA256SUMS.sign"},
        )

    def test_plan(self):
        plan = M.acquisition_plan(self.destination)

        self.assertFalse(plan["overwrite"])
        self.assertEqual(len(plan["files"]), 2)

        for entry in plan["files"]:
            self.assertTrue(entry["url"].startswith(
                "https://cdimage.debian.org/"
            ))

    def test_denial(self):
        self.assertEqual(
            self.execute(
                request_approval=lambda *_: None
            ),
            "DENIED",
        )

        self.assertFalse(self.destination.exists())

    def test_invalid_approval(self):
        def invalid(operation, plan):
            return M.APPROVAL.Approval(
                operation, "0" * 64
            )

        with self.assertRaises(RuntimeError):
            self.execute(request_approval=invalid)

        self.assertFalse(self.destination.exists())

    def test_success(self):
        self.assertEqual(
            self.execute(), "ACQUIRED"
        )

        self.verify(self.destination)

    def test_idempotency(self):
        self.execute()

        def forbidden(*args):
            self.fail("Unexpected acquisition")

        self.assertEqual(
            self.execute(
                request_approval=forbidden,
                downloader=forbidden,
                key_provider=forbidden,
            ),
            "NOT_REQUIRED",
        )

    def test_failed_download(self):
        def fail(*args):
            raise ValueError("Corrupt download")

        with self.assertRaises(ValueError):
            self.execute(downloader=fail)

        self.assertEqual(list(self.root.iterdir()), [])

    def test_failed_authentication(self):
        def fail(*args):
            raise ValueError("Invalid signature")

        with self.assertRaises(ValueError):
            self.execute(verifier=fail)

        self.assertEqual(list(self.root.iterdir()), [])

    def test_publication_failure(self):
        with patch.object(
            M.os, "link",
            side_effect=OSError("Fixture failure"),
        ):
            with self.assertRaises(OSError):
                self.execute()

        self.assertEqual(list(self.root.iterdir()), [])

    def test_existing_evidence_preserved(self):
        self.destination.mkdir()

        existing = self.destination / "existing"
        existing.write_bytes(b"preserve")

        def fail(*args):
            raise ValueError("Invalid existing evidence")

        with self.assertRaises(ValueError):
            self.execute(verifier=fail)

        self.assertEqual(
            existing.read_bytes(), b"preserve"
        )

    def test_redirect_rejected(self):
        with self.assertRaises(ValueError):
            M.NoRedirect().redirect_request()

    def test_real_verifier_rejects_missing(self):
        self.destination.mkdir()

        with self.assertRaises(OSError):
            M.verify_evidence(self.destination)

    def test_real_verifier_rejects_corruption(self):
        self.destination.mkdir()

        for name in M.evidence_hashes():
            (self.destination / name).write_bytes(
                b"corrupt"
            )

        with self.assertRaises(ValueError):
            M.verify_evidence(self.destination)


if __name__ == "__main__":
    unittest.main()
