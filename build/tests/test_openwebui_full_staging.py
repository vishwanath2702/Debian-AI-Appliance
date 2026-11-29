import hashlib
import shutil
import os
import subprocess
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
BUILDER = ROOT / "build" / "build-payload.sh"


class OpenWebUIFullStagingTests(unittest.TestCase):
    def execute(self, enabled, archive, digest_mode='correct',
                tamper=False, existing=False, inspect=False):
        text = BUILDER.read_text()

        def extract(name):
            marker = name + "()\n{"
            self.assertEqual(text.count(marker), 1)
            start = text.index(marker)
            end = text.index("\n}\n", start) + 3
            return text[start:end]

        functions = "\n".join(
            extract(name)
            for name in (
                "stage_verified_artifact",
                "stage_offline_components",
            )
        )

        planner = Path(os.environ.get(
            "DAIA_TEST_ARTIFACT_PLANNER",
            str(ROOT / "engine/target/debug/daia-artifact-plan"),
        ))

        self.assertTrue(
            planner.is_file() and os.access(planner, os.X_OK),
            "Compile daia-artifact-plan before running this test",
        )

        with tempfile.TemporaryDirectory(dir=Path.home()) as td:
            root = Path(td).resolve()
            project = root / "project"
            workspace = root / "workspace"
            events = root / "events.log"

            source = project / "payload/images/open-webui-v0.13.0-slim.tar"
            image_dir = workspace / "opt/daia/payload/images"
            destination = image_dir / "open-webui.tar"

            manifest = (
                project / "payload/artifact-manifests/open-webui.yaml"
            )

            fixture_planner = (
                project / "engine/target/debug/daia-artifact-plan"
            )

            fixture_helper = project / "build/stage-build-file.py"

            for directory in (
                source.parent,
                image_dir,
                manifest.parent,
                fixture_planner.parent,
                fixture_helper.parent,
            ):
                directory.mkdir(parents=True, exist_ok=True)

            shutil.copyfile(planner, fixture_planner)
            fixture_planner.chmod(0o755)

            shutil.copyfile(
                ROOT / "build/stage-build-file.py",
                fixture_helper,
            )
            fixture_helper.chmod(0o644)

            payload = b'synthetic Open WebUI archive'
            digest = hashlib.sha256(payload).hexdigest()

            if archive == "present":
                source.write_bytes(payload)
                source.chmod(0o644)
            elif archive == "empty":
                source.touch()
                source.chmod(0o644)

            if existing:
                destination.write_bytes(b"pre-existing archive")
                destination.chmod(0o644)

            manifest.write_text(
                "schema_version: 1\n"
                "name: open-webui\n"
                "artifacts:\n"
                "  - source: payload/images/open-webui-v0.13.0-slim.tar\n"
                "    destination: opt/daia/payload/images/open-webui.tar\n"
                "    sha256: " + digest + "\n"
                '    mode: "0644"\n'
            )
            manifest.chmod(0o644)

            configured_digest = digest

            if digest_mode == "missing":
                configured_digest = ""
            elif digest_mode == "malformed":
                configured_digest = "not-a-sha256"
            elif digest_mode == "incorrect":
                configured_digest = "0" * 64

            if tamper:
                self.assertTrue(source.is_file())
                source.write_bytes(payload + b"tampered")

            script = (
                "set -euo pipefail\n"
                "log_section() { :; }\n"
                "log_info() { :; }\n"
                "stage_warning() { "
                "printf 'WARNING: %s\\n' \"$*\" >> \"$EVENTS\"; }\n"
                "record_staged_component() { "
                "printf 'STAGED: %s\\n' \"$*\" >> \"$EVENTS\"; }\n"
                "stage_directory_component() { "
                "[[ \"$2\" == false ]]; }\n"
                + functions
                + "\nstage_offline_components\n"
            )

            environment = {
                **os.environ,
                "EVENTS": str(events),
                "PROJECT_ROOT": str(project),
                "DAIA_WORKSPACE": str(workspace),
                "DAIA_IMAGES_TARGET": str(image_dir),
                "DAIA_PACKAGES_TARGET": str(workspace / "packages"),
                "DAIA_MODELS_TARGET": str(workspace / "models"),
                "DAIA_DOCKER_SOURCE_ABS": str(root / "unused-docker"),
                "DAIA_DEFAULT_MODEL_SOURCE_ABS": str(root / "unused-model"),
                "DAIA_OFFLINE_INSTALL": "false",
            }

            for component in (
                "DOCKER", "OLLAMA", "OPEN_WEBUI", "PGVECTOR",
                "TIKA", "SEARXNG", "EMBEDDING_MODEL", "DEFAULT_MODEL",
            ):
                environment["DAIA_ENABLE_" + component] = "false"

            environment["DAIA_ENABLE_OPEN_WEBUI"] = enabled
            environment["DAIA_OPEN_WEBUI_IMAGE_ABS"] = str(source)
            environment["DAIA_OPEN_WEBUI_ARCHIVE_SHA256"] = configured_digest

            result = subprocess.run(
                ["bash", "-c", script],
                env=environment,
                capture_output=True,
                text=True,
                timeout=30,
            )

            content = (
                destination.read_bytes()
                if destination.exists() else None
            )

            if result.returncode == 0 and content is not None:
                self.assertEqual(
                    destination.stat().st_mode & 0o777,
                    0o644,
                )

            log = events.read_text() if events.exists() else ""

            if tamper:
                self.assertIn(
                    "secure verified artifact staging failed",
                    log,
                    result.stderr,
                )

            temporary_files = [
                path for path in image_dir.iterdir()
                if path != destination
            ]

            if inspect:
                return result, content, log, temporary_files

            return result, content, log

    def test_enabled_present_archive_stages(self):
        result, content, log = self.execute("true", "present")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(content, b"synthetic Open WebUI archive")
        self.assertIn("STAGED", log)

    def test_enabled_missing_digest_fails(self):
        result, content, log = self.execute(
            "true", "present", digest_mode="missing"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertIn("WARNING", log)

    def test_enabled_malformed_digest_fails(self):
        result, content, log = self.execute(
            "true", "present", digest_mode="malformed"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertIn("WARNING", log)

    def test_enabled_incorrect_digest_fails(self):
        result, content, log = self.execute(
            "true", "present", digest_mode="incorrect"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertIn("WARNING", log)

    def test_enabled_corrupt_source_archive_fails(self):
        result, content, log = self.execute(
            "true", "present", tamper=True
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertIn("WARNING", log)

    def test_corruption_leaves_no_temporary_archive(self):
        result, content, log, temporary = self.execute(
            "true", "present", tamper=True, inspect=True
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertEqual(temporary, [])
        self.assertIn("WARNING", log)

    def test_success_leaves_no_temporary_archive(self):
        result, content, log, temporary = self.execute(
            "true", "present", inspect=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(content, b"synthetic Open WebUI archive")
        self.assertEqual(temporary, [])
        self.assertIn("STAGED", log)

    def test_existing_destination_is_preserved(self):
        result, content, log, temporary = self.execute(
            "true", "present", existing=True, inspect=True
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(content, b"pre-existing archive")
        self.assertEqual(temporary, [])
        self.assertIn("WARNING", log)

    def test_enabled_missing_archive_fails(self):
        result, content, log = self.execute("true", "missing")
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertIn("WARNING", log)

    def test_enabled_empty_archive_fails(self):
        result, content, log = self.execute("true", "empty")
        self.assertNotEqual(result.returncode, 0)
        self.assertIsNone(content)
        self.assertIn("WARNING", log)

    def test_disabled_missing_archive_succeeds(self):
        result, content, log = self.execute("false", "missing")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIsNone(content)
        self.assertNotIn("WARNING", log)


if __name__ == "__main__":
    unittest.main()
