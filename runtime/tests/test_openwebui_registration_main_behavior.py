"""Mocked privileged Open WebUI registration entry-point tests."""

import importlib.machinery
import importlib.util
import sys
import unittest
from pathlib import Path
from unittest.mock import patch, call
from types import SimpleNamespace

RUNTIME = Path(__file__).resolve().parents[1]
HELPER = RUNTIME / "daia-openwebui-register-container"
sys.path.insert(0, str(RUNTIME))

loader = importlib.machinery.SourceFileLoader(
    "daia_openwebui_registration_main_under_test",
    str(HELPER),
)
spec = importlib.util.spec_from_loader(loader.name, loader)
helper = importlib.util.module_from_spec(spec)
loader.exec_module(helper)

CONTAINER_ID = "a" * 64
VERIFIED_ID = CONTAINER_ID
IMAGE = helper.EXPECTED_IMAGE
LABELS = {
    "org.daia.component": "openwebui",
    "org.daia.managed": "true",
}


class OpenWebUIRegistrationMainTests(unittest.TestCase):

    def test_successful_registration_order(self):
        events = []

        with (
            patch.object(helper.os, "geteuid", return_value=0),
            patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
            patch.object(helper.shutil, "which", return_value="/usr/bin/docker"),
            patch.object(
                helper,
                "verify_container_for_registration",
                side_effect=lambda cid, **kwargs: (
                    events.append(("verify", cid)) or VERIFIED_ID
                ),
            ),
            patch.object(
                helper.subprocess, "run",
                side_effect=lambda args, **kwargs: (
                    events.append(("database", args, kwargs)) or
                    SimpleNamespace(returncode=0, stdout="")
                ),
            ),
            patch.object(
                helper, "provision_registration_directory",
                side_effect=lambda: events.append(("provision",)),
            ),
            patch.object(
                helper, "register_authorized_container",
                side_effect=lambda *args: events.append(
                    ("register", *args)
                ),
            ),
        ):
            result = helper.main()

        self.assertEqual(result, 0)
        self.assertEqual(
            [event[0] for event in events],
            ["verify", "database", "verify", "provision", "register"],
        )
        self.assertEqual(events[0], ("verify", CONTAINER_ID))
        self.assertEqual(events[1][1], ["/usr/libexec/daia-openwebui-rag-authorize"])
        self.assertEqual(events[1][2]["timeout"], 240)
        self.assertEqual(events[2], ("verify", CONTAINER_ID))
        self.assertEqual(
            events[4],
            (
                "register",
                VERIFIED_ID,
                IMAGE,
                IMAGE,
                LABELS,
                "daia-rag-internal",
                ["no-new-privileges:true"],
                False,
            ),
        )

    def test_verification_failure_prevents_provision_and_publication(self):
        with (
            patch.object(helper.os, "geteuid", return_value=0),
            patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
            patch.object(helper.shutil, "which", return_value="/usr/bin/docker"),
            patch.object(
                helper,
                "verify_container_for_registration",
                side_effect=PermissionError("verification failed"),
            ),
            patch.object(
                helper, "provision_registration_directory"
            ) as provision,
            patch.object(
                helper, "register_authorized_container"
            ) as register,
        ):
            with self.assertRaises(PermissionError):
                helper.main()

        provision.assert_not_called()
        register.assert_not_called()

    def test_provisioning_failure_prevents_publication(self):
        with (
            patch.object(helper.os, "geteuid", return_value=0),
            patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
            patch.object(helper.shutil, "which", return_value="/usr/bin/docker"),
            patch.object(
                helper,
                "verify_container_for_registration",
                return_value=VERIFIED_ID,
            ),
            patch.object(helper.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="")),
            patch.object(
                helper, "provision_registration_directory",
                side_effect=PermissionError("unsafe state directory"),
            ),
            patch.object(
                helper, "register_authorized_container"
            ) as register,
        ):
            with self.assertRaises(PermissionError):
                helper.main()

        register.assert_not_called()

    def test_database_proof_failure_prevents_publication(self):
        for result in (SimpleNamespace(returncode=1, stdout=""),
                       SimpleNamespace(returncode=0, stdout="unexpected")):
            with (
                patch.object(helper.os, "geteuid", return_value=0),
                patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
                patch.object(helper.shutil, "which", return_value="/usr/bin/docker"),
                patch.object(helper, "verify_container_for_registration", return_value=VERIFIED_ID) as verify,
                patch.object(helper.subprocess, "run", return_value=result),
                patch.object(helper, "provision_registration_directory") as provision,
                patch.object(helper, "register_authorized_container") as register,
            ):
                with self.assertRaises(PermissionError):
                    helper.main()
                verify.assert_called_once_with(CONTAINER_ID)
                provision.assert_not_called()
                register.assert_not_called()

    def test_rejects_non_root_before_verification(self):
        with (
            patch.object(helper.os, "geteuid", return_value=1000),
            patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
            patch.object(
                helper, "verify_container_for_registration"
            ) as verify,
        ):
            with self.assertRaises(PermissionError):
                helper.main()

        verify.assert_not_called()

    def test_rejects_invalid_id_before_verification(self):
        with (
            patch.object(helper.os, "geteuid", return_value=0),
            patch.object(helper.sys, "argv", ["register", "invalid"]),
            patch.object(
                helper, "verify_container_for_registration"
            ) as verify,
        ):
            with self.assertRaises(ValueError):
                helper.main()

        verify.assert_not_called()

    def test_rejects_missing_docker_before_verification(self):
        with (
            patch.object(helper.os, "geteuid", return_value=0),
            patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
            patch.object(helper.shutil, "which", return_value=None),
            patch.object(
                helper, "verify_container_for_registration"
            ) as verify,
        ):
            with self.assertRaises(RuntimeError):
                helper.main()

        verify.assert_not_called()

    def test_rejects_changed_verified_id_without_publication(self):
        with (
            patch.object(helper.os, "geteuid", return_value=0),
            patch.object(helper.sys, "argv", ["register", CONTAINER_ID]),
            patch.object(helper.shutil, "which", return_value="/usr/bin/docker"),
            patch.object(
                helper,
                "verify_container_for_registration",
                return_value="b" * 64,
            ),
            patch.object(
                helper, "provision_registration_directory"
            ) as provision,
            patch.object(
                helper, "register_authorized_container"
            ) as register,
        ):
            with self.assertRaises(PermissionError):
                helper.main()

        provision.assert_not_called()
        register.assert_not_called()


if __name__ == "__main__":
    unittest.main()
