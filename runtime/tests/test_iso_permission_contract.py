"""Loom ISO permission and boot metadata regressions."""

import importlib.util
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
ADAPTER = (
    ROOT /
    "engine/crates/engine/src/backend/iso/xorriso_adapter.py"
)

spec = importlib.util.spec_from_file_location(
    "loom_xorriso_adapter", ADAPTER
)
adapter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(adapter)


class IsoPermissionContractTests(unittest.TestCase):

    def test_help_probe_unchanged(self):
        args = ["-as", "mkisofs", "-help"]
        self.assertEqual(adapter.rewrite(args), args)

    def test_exact_permission_replacement(self):
        self.assertEqual(
            adapter.rewrite([
                "-as", "mkisofs",
                "-graft-points",
                "-o", "/tmp/test.iso",
                "-r", "/tmp/grub", "/tmp/tree",
            ]),
            [
                "-as", "mkisofs",
                "-graft-points",
                "-o", "/tmp/test.iso",
                "-R", "-uid", "0", "-gid", "0",
                "/tmp/grub", "/tmp/tree",
            ]
        )

    def test_missing_normalization_rejected(self):
        with self.assertRaises(ValueError):
            adapter.rewrite([
                "-as", "mkisofs",
                "-o", "/tmp/test.iso", "/tmp/tree"
            ])

    def test_duplicate_normalization_rejected(self):
        with self.assertRaises(ValueError):
            adapter.rewrite([
                "-as", "mkisofs",
                "-o", "/tmp/test.iso",
                "-r", "-r", "/tmp/tree"
            ])

    def test_conflicting_permissions_rejected(self):
        for option in (
            "-R", "-uid", "-gid",
            "-file-mode", "-dir-mode",
            "--norock", "--",
        ):
            with self.subTest(option=option):
                with self.assertRaises(ValueError):
                    adapter.rewrite([
                        "-as", "mkisofs",
                        "-o", "/tmp/test.iso",
                        "-r", option, "/tmp/tree",
                    ])

    def test_unexpected_command_rejected(self):
        with self.assertRaises(ValueError):
            adapter.rewrite(["-outdev", "/tmp/test.iso"])

    def test_unexpected_option_position_rejected(self):
        with self.assertRaises(ValueError):
            adapter.rewrite([
                "-as", "mkisofs", "-r",
                "-o", "/tmp/test.iso", "/tmp/tree"
            ])

    def test_real_iso_permission_contract(self):
        grub = shutil.which("grub-mkrescue")
        xorriso = shutil.which("xorriso")

        self.assertIsNotNone(grub)
        self.assertIsNotNone(xorriso)

        cases = {
            "config": (0o644, "-rw-r--r--"),
            "module.py": (0o644, "-rw-r--r--"),
            "helper": (0o755, "-rwxr-xr-x"),
            "private": (0o600, "-rw-------"),
            "private-exec": (0o700, "-rwx------"),
            "readonly": (0o444, "-r--r--r--"),
            "public-dir": (0o755, "drwxr-xr-x"),
            "private-dir": (0o700, "drwx------"),
        }

        with tempfile.TemporaryDirectory(
            prefix="loom-iso-regression-"
        ) as directory:

            temp = Path(directory)
            tree = temp / "tree"
            tree.mkdir()
            tree.chmod(0o755)

            executable = temp / "adapter.py"
            shutil.copyfile(ADAPTER, executable)
            executable.chmod(0o700)

            for name, (mode, symbolic) in cases.items():
                path = tree / name

                if symbolic.startswith("d"):
                    path.mkdir()
                else:
                    path.write_text("Synthetic fixture\n")

                path.chmod(mode)

            env = os.environ.copy()
            env["LOOM_PACKAGING_XORRISO"] = xorriso

            iso = temp / "fixture.iso"

            subprocess.run([
                grub,
                "--xorriso=" + str(executable),
                "-o", str(iso), str(tree)
            ], env=env, check=True, timeout=120,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT)

            for name, (_, expected) in cases.items():
                with self.subTest(name=name):
                    output = subprocess.check_output([
                        xorriso,
                        "-indev", str(iso),
                        "-lsdl", "/" + name, "--"
                    ], stderr=subprocess.STDOUT,
                        text=True, timeout=30)

                    metadata = re.findall(
                        r"(?m)^([d-][rwxstST-]{9})\s+"
                        r"\d+\s+(\d+)\s+(\d+)\s+",
                        output
                    )

                    self.assertEqual(
                        metadata,
                        [(expected, "0", "0")]
                    )

            boot = subprocess.check_output([
                xorriso,
                "-indev", str(iso),
                "-report_el_torito", "plain",
                "-report_system_area", "plain"
            ], stderr=subprocess.STDOUT,
                text=True, timeout=30)

            platforms = set(re.findall(
                r"(?m)^El Torito boot img\s*:\s*"
                r"\d+\s+(\S+)",
                boot
            ))

            self.assertEqual(platforms, {"BIOS", "UEFI"})
            self.assertIn("grub2-mbr", boot)
            self.assertIn("GPT", boot)


if __name__ == "__main__":
    unittest.main()
