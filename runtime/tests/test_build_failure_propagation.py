"""Filesystem failure propagation under Bash conditional contexts."""

import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FILESYSTEM = ROOT / "runtime/lib/filesystem.sh"


class FailurePropagation(unittest.TestCase):

    def invoke(self, definitions, operation, expected):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            (root / "source").write_text("fixture")
            (root / "source-dir").mkdir()

            script = (
                'set -euo pipefail\n'
                'source "$1"\n'
                'cd "$2"\n'
                + definitions + '\n'
                + 'if ' + operation + '; then\n'
                + '  echo UNEXPECTED_SUCCESS\n'
                + '  exit 90\n'
                + 'else\n'
                + '  echo EXPECTED_FAILURE\n'
                + 'fi\n'
            )

            result = subprocess.run(
                [
                    "bash", "-c", script, "test",
                    str(FILESYSTEM), str(root)
                ],
                capture_output=True,
                text=True,
                timeout=30
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("INJECTED_FAILURE", result.stdout)
            self.assertIn("EXPECTED_FAILURE", result.stdout)
            self.assertNotIn("UNEXPECTED_SUCCESS", result.stdout)

            if expected:
                self.assertNotIn(expected, result.stdout)

    def test_directory_creation_failure(self):
        self.invoke(
            definitions=(
                'mkdir() { echo INJECTED_FAILURE; return 41; }\n'
                'chmod() { echo CHMOD_CALLED; return 0; }'
            ),
            operation='ensure_directory destination',
            expected='CHMOD_CALLED'
        )

    def test_copy_file_mkdir_failure(self):
        self.invoke(
            definitions=(
                'mkdir() { echo INJECTED_FAILURE; return 42; }\n'
                'cp() { echo COPY_CALLED; return 0; }'
            ),
            operation='copy_file source destination/file',
            expected='COPY_CALLED'
        )

    def test_copy_file_failure(self):
        self.invoke(
            definitions=(
                'cp() { echo INJECTED_FAILURE; return 43; }\n'
                'chmod() { echo CHMOD_CALLED; return 0; }'
            ),
            operation='copy_file source destination',
            expected='CHMOD_CALLED'
        )

    def test_copy_file_chmod_failure(self):
        self.invoke(
            definitions='chmod() { echo INJECTED_FAILURE; return 44; }',
            operation='copy_file source destination',
            expected=None
        )

    def test_copy_directory_mkdir_failure(self):
        self.invoke(
            definitions=(
                'mkdir() { echo INJECTED_FAILURE; return 45; }\n'
                'rm() { echo REMOVE_CALLED; return 0; }'
            ),
            operation='copy_directory source-dir destination',
            expected='REMOVE_CALLED'
        )

    def test_copy_directory_remove_failure(self):
        self.invoke(
            definitions=(
                'rm() { echo INJECTED_FAILURE; return 46; }\n'
                'cp() { echo COPY_CALLED; return 0; }'
            ),
            operation='copy_directory source-dir destination',
            expected='COPY_CALLED'
        )

    def test_copy_directory_copy_failure(self):
        self.invoke(
            definitions='cp() { echo INJECTED_FAILURE; return 47; }',
            operation='copy_directory source-dir destination',
            expected=None
        )

    def test_symlink_mkdir_failure(self):
        self.invoke(
            definitions=(
                'mkdir() { echo INJECTED_FAILURE; return 48; }\n'
                'ln() { echo LINK_CALLED; return 0; }'
            ),
            operation='create_symbolic_link source destination/link',
            expected='LINK_CALLED'
        )

    def test_symlink_creation_failure(self):
        self.invoke(
            definitions='ln() { echo INJECTED_FAILURE; return 49; }',
            operation='create_symbolic_link source destination',
            expected=None
        )


if __name__ == "__main__":
    unittest.main()
