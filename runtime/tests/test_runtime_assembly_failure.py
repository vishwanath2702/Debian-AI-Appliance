"""Regression tests for payload assembly failure propagation."""

import re
import shlex
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "build/build-payload.sh"


def extract_function(source, name):
    pattern = (
        r"(?ms)^" + re.escape(name)
        + r"\(\)\n\{\n.*?^\}\n"
    )

    matches = re.findall(pattern, source)

    if len(matches) != 1:
        raise RuntimeError(
            f"Unexpected function definition: {name}"
        )

    return matches[0]


class RuntimeAssemblyFailureTests(unittest.TestCase):

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)

        self.base = Path(temporary.name)
        self.source = SOURCE.read_text()

        self.functions = "\n".join(
            extract_function(self.source, name)
            for name in (
                "stage_warning",
                "record_staged_component",
                "prepare_workspace",
                "create_payload_directories",
                "stage_build_file",
                "stage_runtime_directory",
                "stage_runtime",
                "stage_directory_component",
                "directory_contains_files",
            )
        )

        start = 'PAYLOAD_WORKSPACE="$WORK_DIR/payload"'
        end = "skipped_components=0"

        self.assertEqual(self.source.count(start), 1)

        offset = self.source.index(start)
        finish = self.source.index(end, offset) + len(end)

        self.declarations = self.source[offset:finish]

    def execute(self, body, project=None):
        project = ROOT if project is None else project

        lines = [
            "#!/bin/bash",
            "set -u",
            f"PROJECT_ROOT={shlex.quote(str(project))}",
            f"WORK_DIR={shlex.quote(str(self.base / 'work'))}",
            "DAIA_CONFIG_FILE="
            + shlex.quote(
                str(ROOT / "payload/config/pragna.conf")
            ),
        ]

        for library in (
            "logging.sh",
            "filesystem.sh",
            "validation.sh",
        ):
            lines.append(
                "source " + shlex.quote(
                    str(ROOT / "runtime/lib" / library)
                )
            )

        lines.extend([
            self.declarations,
            self.functions,
            body,
        ])

        script = self.base / "fixture.sh"
        script.write_text("\n".join(lines) + "\n")

        return subprocess.run(
            ["/bin/bash", str(script)],
            cwd=self.base,
            env={
                "PATH": "/usr/bin:/bin",
                "HOME": str(self.base),
                "LC_ALL": "C",
            },
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=180,
        )

    def assert_failure(
        self, body, expected, project=None,
        marker="INJECTED_FAILURE"
    ):
        result = self.execute(body, project)

        self.assertEqual(
            result.returncode, expected, result.stdout
        )

        self.assertNotIn("command not found", result.stdout)

        if marker is not None:
            self.assertIn(marker, result.stdout)

        self.assertNotIn(
            "UNEXPECTED_SUCCESS", result.stdout
        )

    def test_workspace_creation_failure(self):
        self.assert_failure(
            """
ensure_directory() {
    echo INJECTED_FAILURE
    return 71
}
prepare_workspace || exit 91
echo UNEXPECTED_SUCCESS
exit 0
""",
            91,
        )

    def test_runtime_tree_failure(self):
        self.assert_failure(
            """
prepare_workspace || exit 90
stage_runtime_directory() {
    echo INJECTED_FAILURE
    return 72
}
stage_runtime || exit 92
echo UNEXPECTED_SUCCESS
exit 0
""",
            92,
        )

    def test_runtime_file_failure(self):
        self.assert_failure(
            """
prepare_workspace || exit 90
stage_runtime_directory() { return 0; }
stage_build_file() {
    echo INJECTED_FAILURE
    return 73
}
stage_runtime || exit 93
echo UNEXPECTED_SUCCESS
exit 0
""",
            93,
        )

    def test_payload_directory_creation_failure(self):
        self.assert_failure(
            """
prepare_workspace || exit 90
ensure_directory() {
    echo INJECTED_FAILURE
    return 74
}
create_payload_directories || exit 94
echo UNEXPECTED_SUCCESS
exit 0
""",
            94,
        )

    def test_offline_directory_copy_failure(self):
        source = self.base / "offline-source"
        source.mkdir()
        (source / "fixture.deb").write_bytes(b"fixture")

        destination = self.base / "offline-destination"

        self.assert_failure(
            """
copy_directory() {
    echo INJECTED_FAILURE
    return 75
}
stage_directory_component "Fixture" true %s %s || exit 95
echo UNEXPECTED_SUCCESS
exit 0
""" % (
                shlex.quote(str(source)),
                shlex.quote(str(destination)),
            ),
            95,
        )

    def test_missing_required_runtime_directory(self):
        fixture = self.base / "project"
        fixture.mkdir()

        self.assert_failure(
            """
prepare_workspace || exit 90
stage_runtime || exit 96
echo UNEXPECTED_SUCCESS
exit 0
""",
            1,
            project=fixture,
            marker="Runtime source directory is missing",
        )

    def test_workspace_and_payload_directories_success(self):
        result = self.execute(
            """
prepare_workspace || exit 91
create_payload_directories || exit 92
test -d "$PAYLOAD_WORKSPACE" || exit 93
echo ASSEMBLY_DIRECTORIES_PASS
"""
        )

        self.assertEqual(
            result.returncode, 0, result.stdout
        )

        self.assertIn(
            "ASSEMBLY_DIRECTORIES_PASS", result.stdout
        )


if __name__ == "__main__":
    unittest.main()
