import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

spec = importlib.util.spec_from_file_location(
    "loom_searxng_config",
    ROOT / "runtime/modules/searxng_config.py",
)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class PersistentSettingsTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)

        self.directory = Path(temp.name)
        self.directory.chmod(0o700)

        self.fd = os.open(
            self.directory,
            os.O_RDONLY | os.O_DIRECTORY,
        )

        self.addCleanup(os.close, self.fd)

        self.owner = (os.getuid(), os.getgid())
        self.path = self.directory / "settings.yml"

    def ensure(self):
        return module._ensure_settings_at(
            self.fd, self.owner
        )

    def test_defaults_enable_json(self):
        config = json.loads(module.default_settings())

        self.assertIs(config["use_default_settings"], True)
        self.assertEqual(
            config["search"]["formats"],
            ["html", "json"],
        )

    def test_validated_search_provider_defaults(self):
        config = json.loads(module.default_settings())

        self.assertEqual(
            config["engines"],
            [
                {"name": "yahoo", "disabled": False, "weight": 2},
                {"name": "mwmbl", "disabled": False, "weight": 1},
                {"name": "duckduckgo", "disabled": True},
                {"name": "google cse", "disabled": True},
            ],
        )

    def test_custom_provider_override_preserved(self):
        self.path.write_text(
            "use_default_settings: true\n"
            "search:\n"
            "  formats: [html, json]\n"
            "engines:\n"
            "  - name: duckduckgo\n"
            "    disabled: false\n"
            "  - name: yahoo\n"
            "    disabled: true\n"
        )
        self.path.chmod(0o644)

        original = self.path.read_bytes()

        self.assertFalse(self.ensure())
        self.assertEqual(self.path.read_bytes(), original)

    def test_secret_generated_per_installation(self):
        first = json.loads(module.default_settings())
        second = json.loads(module.default_settings())

        self.assertNotEqual(
            first["server"]["secret_key"],
            second["server"]["secret_key"],
        )

        self.assertGreaterEqual(
            len(first["server"]["secret_key"]), 32
        )

    def test_create_only(self):
        self.assertTrue(self.ensure())

        original = self.path.read_bytes()

        self.assertFalse(self.ensure())
        self.assertEqual(self.path.read_bytes(), original)

    def test_administrator_override_preserved(self):
        self.path.write_text(
            "use_default_settings: true\n"
            "search:\n  formats: [html, json]\n"
        )

        self.path.chmod(0o644)
        original = self.path.read_bytes()

        self.assertFalse(self.ensure())
        self.assertEqual(self.path.read_bytes(), original)

    def test_rejects_symlink(self):
        outside = self.directory / "outside"
        outside.write_text("private")
        self.path.symlink_to(outside)

        with self.assertRaises(OSError):
            self.ensure()

        self.assertEqual(outside.read_text(), "private")

    def test_rejects_hardlink(self):
        outside = self.directory / "outside"
        outside.write_text("private")
        outside.chmod(0o644)

        os.link(outside, self.path)

        with self.assertRaises(module.ConfigError):
            self.ensure()

    def test_rejects_writable_file(self):
        self.path.write_text("unsafe")
        self.path.chmod(0o666)

        with self.assertRaises(module.ConfigError):
            self.ensure()

    def test_rejects_empty_file(self):
        self.path.write_bytes(b"")
        self.path.chmod(0o644)

        with self.assertRaises(module.ConfigError):
            self.ensure()

    def test_rejects_fifo(self):
        os.mkfifo(self.path, 0o644)

        with self.assertRaises(module.ConfigError):
            self.ensure()

    def test_rejects_oversize_file(self):
        self.path.write_bytes(
            b"x" * (module.SETTINGS_LIMIT + 1)
        )
        self.path.chmod(0o644)

        with self.assertRaises(module.ConfigError):
            self.ensure()


if __name__ == "__main__":
    unittest.main()
