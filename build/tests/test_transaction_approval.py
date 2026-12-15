"""Regression tests for exact transaction approval."""

import copy
import importlib.util
import io
from pathlib import Path
import sys
import unittest


SCRIPT = (
    Path(__file__).resolve().parents[1]
    / "transaction-approval.py"
)

SPEC = importlib.util.spec_from_file_location(
    "loom_transaction_approval",
    SCRIPT,
)

MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class Terminal(io.StringIO):
    def isatty(self):
        return True


class TransactionApprovalTests(unittest.TestCase):

    def setUp(self):
        self.operation = "package-installation"

        self.plan = {
            "packages": [
                {
                    "package": "rustc",
                    "action": "upgrade",
                    "installed_version": "1.85.1",
                    "candidate_version": "1.99.1",
                },
                {
                    "package": "rust-llvm",
                    "action": "install",
                    "installed_version": None,
                    "candidate_version": "1.99.1",
                },
            ]
        }

    def approve(self):
        digest = MODULE.plan_digest(
            self.operation,
            self.plan,
        )

        return MODULE.request_approval(
            self.operation,
            self.plan,
            Terminal("approve " + digest[:12] + "\n"),
            io.StringIO(),
        )

    def test_exact_transaction_is_approved(self):
        approval = self.approve()

        self.assertTrue(MODULE.verify_approval(
            approval,
            self.operation,
            self.plan,
        ))

    def test_routine_operation_requires_no_input(self):
        class ForbiddenInput:
            def isatty(self):
                raise AssertionError("Unexpected TTY check")

            def readline(self):
                raise AssertionError("Unexpected input request")

        result = MODULE.request_approval(
            self.operation,
            self.plan,
            ForbiddenInput(),
            io.StringIO(),
        )

        self.assertTrue(MODULE.verify_approval(
            result, self.operation, self.plan
        ))

    def test_transaction_audit_is_preserved(self):
        output = io.StringIO()

        result = MODULE.request_approval(
            self.operation,
            self.plan,
            io.StringIO(),
            output,
        )

        expected = MODULE.plan_digest(
            self.operation, self.plan
        )

        self.assertEqual(result.digest, expected)

        self.assertIn(
            "TRANSACTION_SHA256=" + expected,
            output.getvalue(),
        )

        self.assertIn(
            "APPROVAL=AUTHORIZED_ROUTINE_OPERATION",
            output.getvalue(),
        )

        self.assertNotIn(
            "Type approve",
            output.getvalue(),
        )

    def test_noninteractive_routine_operation(self):
        result = MODULE.request_approval(
            self.operation,
            self.plan,
            io.StringIO(),
            io.StringIO(),
        )

        self.assertTrue(MODULE.verify_approval(
            result, self.operation, self.plan
        ))

    def test_changed_version_invalidates_approval(self):
        approval = self.approve()
        changed = copy.deepcopy(self.plan)

        changed["packages"][0]["candidate_version"] = "2.0.0"

        self.assertFalse(MODULE.verify_approval(
            approval,
            self.operation,
            changed,
        ))

    def test_added_package_invalidates_approval(self):
        approval = self.approve()
        changed = copy.deepcopy(self.plan)

        changed["packages"].append({
            "package": "example",
            "action": "install",
            "installed_version": None,
            "candidate_version": "1.0",
        })

        self.assertFalse(MODULE.verify_approval(
            approval,
            self.operation,
            changed,
        ))

    def test_operation_change_invalidates_approval(self):
        self.assertFalse(MODULE.verify_approval(
            self.approve(),
            "artifact-download",
            self.plan,
        ))

    def test_missing_approval_is_rejected(self):
        self.assertFalse(MODULE.verify_approval(
            None,
            self.operation,
            self.plan,
        ))

    def test_package_removal_is_rejected(self):
        changed = copy.deepcopy(self.plan)
        changed["packages"][0]["action"] = "remove"

        with self.assertRaises(ValueError):
            MODULE.validate_package_plan(changed)

    def test_duplicate_package_is_rejected(self):
        changed = copy.deepcopy(self.plan)
        changed["packages"].append(changed["packages"][0])

        with self.assertRaises(ValueError):
            MODULE.validate_package_plan(changed)

    def test_invalid_package_name_is_rejected(self):
        changed = copy.deepcopy(self.plan)
        changed["packages"][0]["package"] = "--allow-unauthenticated"

        with self.assertRaises(ValueError):
            MODULE.validate_package_plan(changed)

    def test_missing_candidate_version_is_rejected(self):
        changed = copy.deepcopy(self.plan)
        changed["packages"][0]["candidate_version"] = None

        with self.assertRaises(ValueError):
            MODULE.validate_package_plan(changed)

    def test_empty_transaction_is_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_package_plan({"packages": []})

    def test_unsupported_operation_is_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.plan_digest("system-upgrade", self.plan)

    def test_canonical_dictionary_order(self):
        first = {"url": "example", "version": "1"}
        second = {"version": "1", "url": "example"}

        self.assertEqual(
            MODULE.plan_digest("artifact-download", first),
            MODULE.plan_digest("artifact-download", second),
        )

    def test_artifact_approval_is_supported(self):
        plan = {
            "artifact": "example",
            "sha256": "a" * 64,
        }

        digest = MODULE.plan_digest("artifact-download", plan)

        approval = MODULE.request_approval(
            "artifact-download",
            plan,
            Terminal("approve " + digest[:12] + "\n"),
            io.StringIO(),
        )

        self.assertTrue(MODULE.verify_approval(
            approval,
            "artifact-download",
            plan,
        ))


if __name__ == "__main__":
    unittest.main()
