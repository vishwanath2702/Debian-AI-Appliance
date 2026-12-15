"""Regression tests for host dependency planning."""

import copy
import importlib.util
import json
from pathlib import Path
import unittest
from unittest.mock import patch


BUILD = Path(__file__).resolve().parents[1]

SPEC = importlib.util.spec_from_file_location(
    "host_dependencies",
    BUILD / "resolve-host-dependencies.py",
)

MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

POLICY = json.loads(
    (BUILD / "host-dependencies.json").read_text()
)


class HostDependencyTests(unittest.TestCase):

    def test_manifest_is_valid(self):
        MODULE.validate_policy(POLICY)

    def test_invalid_package_is_rejected(self):
        policy = copy.deepcopy(POLICY)
        policy["dependencies"][0]["package"] = "--remove"

        with self.assertRaises(ValueError):
            MODULE.validate_policy(policy)

    def test_duplicate_package_is_rejected(self):
        policy = copy.deepcopy(POLICY)
        policy["dependencies"].append(
            policy["dependencies"][0]
        )

        with self.assertRaises(ValueError):
            MODULE.validate_policy(policy)

    def test_unexpected_backports_suite_is_rejected(self):
        policy = copy.deepcopy(POLICY)
        policy["rust"]["backports_suite"] = "sid"

        with self.assertRaises(ValueError):
            MODULE.validate_policy(policy)

    def test_version_parsing(self):
        self.assertEqual(
            MODULE.parse_version("rustc 1.99.1 (example)"),
            (1, 99, 1),
        )

    def test_invalid_version_is_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_version("unknown")

    def test_all_dependencies_satisfied(self):
        with (
            patch.object(MODULE, "package_installed",
                         return_value=True),
            patch.object(MODULE, "command_available",
                         return_value=True),
            patch.object(MODULE, "rust_version",
                         return_value=(1, 99, 1)),
        ):
            plan = MODULE.resolve(POLICY)

        self.assertEqual(plan["missing_packages"], [])
        self.assertFalse(plan["rust_provisioning_required"])

    def test_missing_package_is_detected(self):
        with (
            patch.object(
                MODULE,
                "package_installed",
                side_effect=lambda name: name != "xorriso",
            ),
            patch.object(MODULE, "command_available",
                         return_value=True),
            patch.object(MODULE, "rust_version",
                         return_value=(1, 99, 1)),
        ):
            plan = MODULE.resolve(POLICY)

        self.assertEqual(plan["missing_packages"], ["xorriso"])

    def test_missing_executable_is_detected(self):
        with (
            patch.object(MODULE, "package_installed",
                         return_value=True),
            patch.object(
                MODULE,
                "command_available",
                side_effect=lambda name: name != "debootstrap",
            ),
            patch.object(MODULE, "rust_version",
                         return_value=(1, 99, 1)),
        ):
            plan = MODULE.resolve(POLICY)

        self.assertIn("debootstrap", plan["missing_packages"])

    def test_old_rust_requires_provisioning(self):
        with (
            patch.object(MODULE, "package_installed",
                         return_value=True),
            patch.object(MODULE, "command_available",
                         return_value=True),
            patch.object(MODULE, "rust_version",
                         return_value=(1, 85, 1)),
        ):
            plan = MODULE.resolve(POLICY)

        self.assertTrue(plan["rust_provisioning_required"])

    def test_missing_rust_requires_provisioning(self):
        with (
            patch.object(MODULE, "package_installed",
                         return_value=True),
            patch.object(MODULE, "command_available",
                         return_value=True),
            patch.object(MODULE, "rust_version",
                         return_value=None),
        ):
            plan = MODULE.resolve(POLICY)

        self.assertTrue(plan["rust_provisioning_required"])

    def test_new_install_is_accepted(self):
        changes = MODULE.parse_simulation(
            "Inst xorriso (1.5.6 Debian:stable [amd64])"
        )

        self.assertEqual(changes[0]["action"], "install")
        MODULE.validate_transaction(changes)

    def test_removal_is_rejected(self):
        changes = MODULE.parse_simulation(
            "Remv important-package [1.0]"
        )

        with self.assertRaises(ValueError):
            MODULE.validate_transaction(changes)

    def test_upgrade_requires_review(self):
        changes = MODULE.parse_simulation(
            "Inst rustc [1.85.1] (1.99.1 Debian [amd64])"
        )

        self.assertEqual(changes[0]["action"], "upgrade")

        with self.assertRaises(ValueError):
            MODULE.validate_transaction(changes)

    def test_empty_plan_does_not_invoke_apt(self):
        with patch.object(MODULE, "run") as run:
            self.assertEqual(MODULE.simulate([]), [])
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
