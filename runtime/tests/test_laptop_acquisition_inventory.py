import copy
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


def load_module(name, relative):
    spec = importlib.util.spec_from_file_location(
        name, ROOT / relative
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class AcquisitionInventoryTests(unittest.TestCase):

    def setUp(self):
        self.planner = load_module(
            "loom_acquisition_planner",
            "build/plan-laptop-acquisition.py",
        )
        self.manifest_path = (
            ROOT / "build/laptop-acquisition.json"
        )
        self.manifest = self.planner.load_manifest(
            self.manifest_path
        )

    def fixture(self, base):
        config = (
            ROOT / "payload/config/pragna.conf"
        ).read_text()

        path = base / "payload/config/pragna.conf"
        path.parent.mkdir(parents=True)
        path.write_text(config)

        for item in self.manifest["assets"]:
            path = base / item["policy"]
            path.parent.mkdir(parents=True, exist_ok=True)
            if not path.exists():
                path.write_text("fixture\n")

    def test_complete_nine_asset_inventory(self):
        identifiers = {
            item["id"]
            for item in self.manifest["assets"]
        }
        self.assertEqual(identifiers, {
            "debian", "ollama", "open-webui",
            "pgvector", "tika", "whichllm",
            "docker", "searxng", "embedding-model",
        })

    def test_openwebui_registry_policy(self):
        item = next(
            item for item in self.manifest["assets"]
            if item["id"] == "open-webui"
        )
        self.assertEqual(item["method"], "pinned_oci")
        self.assertEqual(
            item["digest_key"],
            "DAIA_OPEN_WEBUI_IMAGE_DIGEST",
        )

    def test_no_automatic_acquisition(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            self.fixture(base)

            entries = self.planner.plan(
                base, self.manifest
            )

            self.assertEqual(len(entries), 9)

            self.assertTrue(all(
                item["acquisition_allowed_now"] is False
                for item in entries
            ))

            actions = {
                item["id"]: item["action"]
                for item in entries
            }

            self.assertEqual(
                actions["whichllm"],
                "BLOCKED_NO_ACQUISITION_METHOD",
            )

            self.assertEqual(
                actions["embedding-model"],
                "BLOCKED_NO_ACQUISITION_METHOD",
            )

    def test_docker_directory_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            self.fixture(base)

            cache = base / "payload/packages/docker"
            cache.mkdir(parents=True)

            entry = next(
                item
                for item in self.planner.plan(
                    base, self.manifest
                )
                if item["id"] == "docker"
            )

            self.assertEqual(
                entry["action"],
                "VERIFY_TARGET_PACKAGE_CACHE",
            )

    def test_rejects_docker_regular_file_as_cache(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            self.fixture(base)

            cache = base / "payload/packages/docker"
            cache.parent.mkdir(parents=True)
            cache.write_text("not a directory")

            entry = next(
                item
                for item in self.planner.plan(
                    base, self.manifest
                )
                if item["id"] == "docker"
            )

            self.assertEqual(
                entry["action"],
                "STOP_UNSAFE_ASSET_PATH",
            )

    def test_rejects_missing_openwebui_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            self.fixture(base)

            path = base / "payload/config/pragna.conf"

            path.write_text("\n".join(
                line for line in path.read_text().splitlines()
                if not line.startswith(
                    "DAIA_OPEN_WEBUI_IMAGE_DIGEST="
                )
            ))

            with self.assertRaises(ValueError):
                self.planner.plan(base, self.manifest)

    def test_rejects_malformed_registry_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            self.fixture(base)

            path = base / "payload/config/pragna.conf"

            path.write_text("\n".join(
                'DAIA_OPEN_WEBUI_IMAGE_DIGEST="invalid"'
                if line.startswith(
                    "DAIA_OPEN_WEBUI_IMAGE_DIGEST="
                )
                else line
                for line in path.read_text().splitlines()
            ))

            with self.assertRaises(ValueError):
                self.planner.plan(base, self.manifest)

    def test_rejects_symlinked_asset(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            self.fixture(base)

            images = base / "payload/images"
            images.mkdir(parents=True)

            (
                images / "searxng-amd64.tar"
            ).symlink_to(base / "outside")

            with self.assertRaises(ValueError):
                self.planner.plan(base, self.manifest)

    def test_rejects_redirected_asset_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = copy.deepcopy(self.manifest)

            item = next(
                item for item in data["assets"]
                if item["id"] == "open-webui"
            )

            item["digest_key"] = "DAIA_TIKA_IMAGE_DIGEST"

            path = Path(tmp) / "manifest.json"
            path.write_text(json.dumps(data))

            with self.assertRaises(ValueError):
                self.planner.load_manifest(path)

    def test_rejects_automatic_upgrade_policy(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = copy.deepcopy(self.manifest)
            data["automatic_upgrade"] = True

            path = Path(tmp) / "manifest.json"
            path.write_text(json.dumps(data))

            with self.assertRaises(ValueError):
                self.planner.load_manifest(path)


class WhichLLMSourceBoundaryTests(unittest.TestCase):

    def setUp(self):
        self.helper = load_module(
            "loom_whichllm_packager",
            "build/prepare-whichllm-runtime.py",
        )

    def fixture(self, base):
        source = base / "source"

        cli = source / "whichllm/cli.py"
        cli.parent.mkdir(parents=True)

        cli.write_text(
            "import typer\n"
            + "".join(
                "x = typer.Option(4096, "
                "click_type=CONTEXT_LENGTH)\n"
                for _ in range(4)
            )
        )

        gpu = source / "whichllm/engine/compatibility.py"
        gpu.parent.mkdir(parents=True)

        gpu.write_text(
            "def memory(gpu, vram_bytes, usable_ram):\n"
            "    if gpu.shared_memory and vram_bytes < 2 * _GiB "
            "and not gpu.vram_overridden:\n"
            "        return usable_ram\n"
            "    return vram_bytes\n"
        )

        return source

    def test_rejects_external_file_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            outside = base / "private-file"
            outside.write_text("must not be copied")

            (source / "unexpected").symlink_to(outside)

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())
            self.assertEqual(
                outside.read_text(), "must not be copied"
            )

    def test_rejects_directory_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            outside = base / "outside"
            outside.mkdir()

            (source / "unexpected").symlink_to(outside)

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())

    def test_rejects_dangling_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            (source / "dangling").symlink_to(
                base / "missing"
            )

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())

    def test_rejects_hardlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            outside = base / "private-file"
            outside.write_text("private")

            os.link(outside, source / "unexpected")

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())

    def test_rejects_fifo_without_blocking(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            os.mkfifo(source / "unexpected")

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())

    def test_rejects_nested_destination(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            destination = source / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())

    def test_rejects_symlinked_source_ancestor(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            alias = base / "alias"
            alias.symlink_to(base)

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(
                    alias / source.name,
                    destination,
                )

            self.assertFalse(destination.exists())

    def test_failed_gpu_patch_removes_candidate(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            gpu = source / "whichllm/engine/compatibility.py"
            gpu.write_text("def changed():\n    pass\n")

            destination = base / "destination"

            with self.assertRaises(ValueError):
                self.helper.prepare(source, destination)

            self.assertFalse(destination.exists())

    def test_valid_tree_preserves_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = self.fixture(base)

            cli = source / "whichllm/cli.py"
            before = cli.read_bytes()

            destination = base / "destination"

            self.helper.prepare(source, destination)

            patched = (
                destination / "whichllm/cli.py"
            ).read_text()

            self.assertEqual(
                patched.count(
                    "parser=_daia_parse_context_length"
                ),
                4,
            )

            self.assertEqual(cli.read_bytes(), before)

            self.assertIn(
                "if gpu.vendor == 'intel':",
                (
                    destination
                    / "whichllm/engine/compatibility.py"
                ).read_text(),
            )


if __name__ == "__main__":
    unittest.main()
