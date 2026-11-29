import os
import subprocess
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
BUILDER = ROOT / "build" / "build-payload.sh"


class PgvectorShellStagingTests(unittest.TestCase):
    def run_staging(self, enabled, create_source):
        text = BUILDER.read_text()
        marker = "stage_file_component()\n{"
        start = text.index(marker)
        end = text.index("\n}\n", start) + 3
        function = text[start:end]
        marker = "stage_build_file()\n{"
        self.assertEqual(text.count(marker), 1)
        start = text.index(marker)
        end = text.index("\n}\n", start) + 3
        function = text[start:end] + "\n" + function

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "source.tar"
            destination = root / "payload" / "pgvector.tar"
            destination.parent.mkdir(mode=0o700)
            events = root / "events.log"

            if create_source:
                source.write_bytes(b"DAIA synthetic offline archive")

            script = r"""
set -e
validate_nonempty_file() {
    [[ -s "$1" ]]
}
log_info() {
    printf 'INFO\n' >> "$EVENTS"
}
stage_warning() {
    printf 'WARNING\n' >> "$EVENTS"
}
record_staged_component() {
    printf 'STAGED\n' >> "$EVENTS"
}
""" + function + r"""
stage_file_component \
    "PostgreSQL pgvector container image" \
    "$ENABLED" "$SOURCE" "$DESTINATION"
"""

            environment = {
                **os.environ,
                "EVENTS": str(events),
                "PROJECT_ROOT": str(ROOT),
                "ENABLED": enabled,
                "SOURCE": str(source),
                "DESTINATION": str(destination),
            }

            result = subprocess.run(
                ["bash", "-c", script],
                env=environment,
                capture_output=True,
                text=True,
                timeout=10,
            )

            event_text = (
                events.read_text() if events.exists() else ""
            )
            destination_bytes = (
                destination.read_bytes()
                if destination.exists()
                else None
            )

            return result, event_text, destination_bytes

    def test_enabled_archive_is_staged(self):
        result, events, output = self.run_staging("true", True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            output, b"DAIA synthetic offline archive"
        )
        self.assertIn("STAGED", events)

    def test_missing_archive_warns_without_publication(self):
        result, events, output = self.run_staging("true", False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("WARNING", events)
        self.assertIsNone(output)
        self.assertNotIn("STAGED", events)

    def test_enabled_pgvector_missing_archive_fails_closed(self):
        text = BUILDER.read_text()
        start = text.index("stage_offline_components()\n{")
        end = text.index("\n}\n", start) + 3
        function = text[start:end]

        self.assertIn(
            '[[ "$DAIA_ENABLE_PGVECTOR" == "true" ]]',
            function,
        )
        self.assertIn(
            'return 1',
            function,
        )

    def test_disabled_pgvector_keeps_optional_behavior(self):
        text = BUILDER.read_text()
        self.assertIn(
            'if [[ "$DAIA_ENABLE_PGVECTOR" == "true" ]]',
            text,
        )

    def test_disabled_archive_is_not_staged(self):
        result, events, output = self.run_staging("false", True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("INFO", events)
        self.assertIsNone(output)


if __name__ == "__main__":
    unittest.main()
