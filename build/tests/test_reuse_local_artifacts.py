import hashlib
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]

spec = importlib.util.spec_from_file_location(
    "loom_reuse_test",
    ROOT / "build/reuse-local-artifacts.py",
)

MODULE = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = MODULE
spec.loader.exec_module(MODULE)


class LocalReuseTests(unittest.TestCase):

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)

        self.base = Path(self.temp.name)
        self.root = self.base / "workspace"
        self.installed = self.base / "installed"

        self.root.mkdir()
        self.installed.mkdir()

        self.data = b"verified artifact fixture"
        self.digest = hashlib.sha256(
            self.data
        ).hexdigest()

        self.source = self.installed / "image.tar"
        self.destination = self.root / "payload/image.tar"

        self.source.write_bytes(self.data)

        self.contracts = [{
            "id": "fixture",
            "source": "image.tar",
            "destination": "payload/image.tar",
            "sha256": self.digest,
        }]

    def discover(self):
        return MODULE.discover(
            self.root, self.installed, self.contracts
        )

    def approve(self, operation, plan):
        return MODULE.APPROVAL.Approval(
            operation,
            MODULE.APPROVAL.plan_digest(operation, plan),
        )

    def execute(self, approval=None):
        return MODULE.execute_reuse(
            self.root,
            self.installed,
            self.contracts,
            request_approval=approval or self.approve,
        )

    def test_verified_candidate(self):
        plan = self.discover()
        self.assertEqual(len(plan["artifacts"]), 1)
        self.assertEqual(
            plan["artifacts"][0]["bytes"],
            len(self.data),
        )

    def test_fresh_host_missing_source(self):
        self.source.unlink()
        self.assertEqual(
            self.discover(), {"artifacts": []}
        )

    def test_corrupt_source_rejected(self):
        self.source.write_bytes(b"corrupt")
        self.assertEqual(
            self.discover(), {"artifacts": []}
        )

    def test_denial_never_copies(self):
        self.assertEqual(
            self.execute(lambda *_: None),
            "DENIED",
        )
        self.assertFalse(self.destination.exists())

    def test_approved_copy(self):
        self.assertEqual(self.execute(), "REUSED")
        self.assertEqual(
            self.destination.read_bytes(), self.data
        )
        self.assertEqual(
            self.source.read_bytes(), self.data
        )

    def test_repeat_is_idempotent(self):
        self.execute()

        self.assertEqual(
            self.execute(
                lambda *_: self.fail("Unexpected approval")
            ),
            "NOT_REQUIRED",
        )

    def test_corrupt_destination_not_overwritten(self):
        self.destination.parent.mkdir()
        self.destination.write_bytes(b"preserve")

        with self.assertRaises(ValueError):
            self.execute()

        self.assertEqual(
            self.destination.read_bytes(), b"preserve"
        )

    def test_source_symlink_rejected(self):
        self.source.unlink()
        target = self.base / "target"
        target.write_bytes(self.data)
        self.source.symlink_to(target)

        with self.assertRaises(OSError):
            self.discover()

    def test_destination_symlink_rejected(self):
        self.destination.parent.mkdir()
        self.destination.symlink_to(self.source)

        with self.assertRaises(OSError):
            self.execute()

    def test_intermediate_symlink_rejected(self):
        other = self.base / "other"
        other.mkdir()
        self.destination.parent.symlink_to(other)

        with self.assertRaises(OSError):
            self.execute()

    def test_invalid_approval_rejected(self):
        def invalid(operation, plan):
            return MODULE.APPROVAL.Approval(
                operation, "0" * 64
            )

        with self.assertRaises(RuntimeError):
            self.execute(invalid)

        self.assertFalse(self.destination.exists())

    def test_changed_plan_rejected(self):
        def change(operation, plan):
            approval = self.approve(operation, plan)
            self.source.write_bytes(b"changed")
            return approval

        with self.assertRaises(RuntimeError):
            self.execute(change)

        self.assertFalse(self.destination.exists())

    def test_corruption_during_copy(self):
        entry = self.discover()["artifacts"][0]

        self.source.write_bytes(
            b"x" * len(self.data)
        )

        with self.assertRaises(RuntimeError):
            MODULE.copy_verified(entry)

        self.assertFalse(self.destination.exists())
        self.assertEqual(
            list(self.destination.parent.iterdir()), []
        )

    def test_interrupted_publication_cleanup(self):
        entry = self.discover()["artifacts"][0]

        with patch.object(
            MODULE.os,
            "link",
            side_effect=KeyboardInterrupt,
        ):
            with self.assertRaises(KeyboardInterrupt):
                MODULE.copy_verified(entry)

        self.assertFalse(self.destination.exists())
        self.assertEqual(
            list(self.destination.parent.iterdir()), []
        )

    def test_atomic_no_overwrite(self):
        entry = self.discover()["artifacts"][0]

        self.destination.parent.mkdir()
        self.destination.write_bytes(b"existing")

        with self.assertRaises(FileExistsError):
            MODULE.copy_verified(entry)

        self.assertEqual(
            self.destination.read_bytes(), b"existing"
        )

    def test_path_traversal_rejected(self):
        self.contracts[0]["destination"] = "../escape"

        with self.assertRaises(ValueError):
            self.discover()

    def test_invalid_hash_rejected(self):
        self.contracts[0]["sha256"] = "invalid"

        with self.assertRaises(ValueError):
            self.discover()

    def test_insufficient_storage(self):
        with patch.object(
            MODULE.shutil,
            "disk_usage",
        ) as usage:
            usage.return_value.free = 0

            with self.assertRaises(RuntimeError):
                self.execute()

        self.assertFalse(self.destination.exists())

    def test_repository_contracts(self):
        contracts = MODULE.load_contracts(ROOT)

        self.assertEqual(
            {item["id"] for item in contracts},
            {
                "ollama", "open-webui", "pgvector",
                "tika", "searxng", "embedding-model",
            },
        )


if __name__ == "__main__":
    unittest.main()
