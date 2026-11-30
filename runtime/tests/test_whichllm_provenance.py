import hashlib
import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

SPEC = importlib.util.spec_from_file_location(
    "whichllm_provenance",
    ROOT / "build/verify-whichllm-runtime.py",
)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class WhichLLMProvenanceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)

        self.base = Path(self.temporary.name)
        self.runtime = self.base / "runtime"
        self.runtime.mkdir()

        self.file = self.runtime / "package.py"
        self.file.write_bytes(b"VALUE = 1\n")
        self.file.chmod(0o644)

        self.manifest = self.base / "manifest.json"
        self.manifest.write_text(json.dumps({
            "schema_version": 1,
            "files": {
                "package.py": hashlib.sha256(
                    self.file.read_bytes()
                ).hexdigest()
            },
        }))

        self.pin = hashlib.sha256(
            self.manifest.read_bytes()
        ).hexdigest()

    def verify(self):
        return MODULE.verify(
            self.runtime, self.manifest, self.pin
        )

    def test_exact_runtime(self):
        self.assertTrue(self.verify())

    def test_changed_module(self):
        self.file.write_text("VALUE = 2\n")
        with self.assertRaises(ValueError):
            self.verify()

    def test_extra_file(self):
        (self.runtime / "extra.py").write_text("pass\n")
        with self.assertRaises(ValueError):
            self.verify()

    def test_missing_file(self):
        self.file.unlink()
        with self.assertRaises(ValueError):
            self.verify()

    def test_symlink(self):
        outside = self.base / "outside"
        outside.write_bytes(self.file.read_bytes())
        self.file.unlink()
        self.file.symlink_to(outside)
        with self.assertRaises(ValueError):
            self.verify()

    def test_hardlink(self):
        os.link(self.file, self.base / "alias")
        with self.assertRaises(ValueError):
            self.verify()

    def test_writable_module(self):
        self.file.chmod(0o666)
        with self.assertRaises(ValueError):
            self.verify()

    def test_changed_manifest(self):
        self.manifest.write_text("{}")
        with self.assertRaises(ValueError):
            self.verify()
