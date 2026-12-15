"""Regression tests for the host provisioning controller."""

import copy
import importlib.util
from pathlib import Path
import unittest
from unittest.mock import Mock


SCRIPT = (
    Path(__file__).resolve().parents[1]
    / "host-provisioning.py"
)

SPEC = importlib.util.spec_from_file_location(
    "loom_host_provisioning",
    SCRIPT,
)

MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


SATISFIED = {
    "missing_packages": [],
    "rust_provisioning_required": False,
}

MISSING = {
    "missing_packages": ["xorriso"],
    "rust_provisioning_required": False,
}

OLD_RUST = {
    "missing_packages": [],
    "rust_provisioning_required": True,
}

INSTALL = (
    "Inst xorriso (1.5.6-1 Debian:stable [amd64])"
)

UPGRADE = (
    "Inst rustc [1.85.1] "
    "(1.99.1 Debian:backports [amd64])"
)


def approve(operation, plan):
    return MODULE.APPROVAL.Approval(
        operation,
        MODULE.APPROVAL.plan_digest(operation, plan),
    )


class HostProvisioningTests(unittest.TestCase):

    def test_apt_empty_trailing_annotation(self):
        line = (
            "Inst python3-pkg-resources "
            "(78.1.1-0.1 Debian:13.8/stable [all])"
        )

        self.assertEqual(
            MODULE.parse_transaction(line),
            MODULE.parse_transaction(line + " []"),
        )

    def test_apt_upgrade_empty_trailing_annotation(self):
        self.assertEqual(
            MODULE.parse_transaction(UPGRADE),
            MODULE.parse_transaction(UPGRADE + " []"),
        )

    def test_apt_unexpected_trailing_annotation_rejected(self):
        for suffix in (" [broken]", " unexpected", " [] garbage"):
            with self.subTest(suffix=suffix):
                with self.assertRaises(ValueError):
                    MODULE.parse_transaction(INSTALL + suffix)

    def test_parse_new_installation(self):
        plan = MODULE.parse_transaction(INSTALL)

        self.assertEqual(
            plan["packages"][0]["action"],
            "install",
        )

    def test_parse_rust_upgrade(self):
        plan = MODULE.parse_transaction(UPGRADE)

        self.assertEqual(
            plan["packages"][0]["action"],
            "upgrade",
        )

    def test_exact_package_version(self):
        plan = MODULE.parse_transaction(INSTALL)

        self.assertEqual(
            MODULE.exact_package_arguments(plan),
            ["xorriso=1.5.6-1"],
        )

    def test_removal_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_transaction(
                INSTALL + "\nRemv important [1.0]"
            )

    def test_purge_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_transaction(
                INSTALL + "\nPurg important [1.0]"
            )

    def test_downgrade_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_transaction(
                "Inst rustc [1.99.1] "
                "(1.85.1 Debian [amd64])"
            )

    def test_malformed_transaction_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_transaction("Inst malformed")

    def test_empty_transaction_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_transaction("Nothing to install")

    def test_duplicate_package_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.parse_transaction(
                INSTALL + "\n" + INSTALL
            )

    def test_satisfied_host_skips_everything(self):
        inspect = Mock(return_value=SATISFIED)
        simulate = Mock()
        install = Mock()
        approval = Mock()

        result = MODULE.execute_provisioning(
            inspect, simulate, install, approval
        )

        self.assertEqual(result, "SATISFIED")
        simulate.assert_not_called()
        install.assert_not_called()
        approval.assert_not_called()

    def test_denied_approval_never_installs(self):
        install = Mock()

        result = MODULE.execute_provisioning(
            Mock(return_value=MISSING),
            Mock(return_value=INSTALL),
            install,
            Mock(return_value=None),
        )

        self.assertEqual(result, "DENIED")
        install.assert_not_called()

    def test_approved_exact_installation(self):
        inspect = Mock(side_effect=[
            MISSING, MISSING, SATISFIED,
        ])

        simulate = Mock(return_value=INSTALL)
        install = Mock()

        result = MODULE.execute_provisioning(
            inspect, simulate, install, approve
        )

        self.assertEqual(result, "PROVISIONED")
        install.assert_called_once_with(
            ["xorriso=1.5.6-1"]
        )
        self.assertEqual(simulate.call_count, 3)

    def test_rust_backports_selection(self):
        inspect = Mock(side_effect=[
            OLD_RUST, OLD_RUST, SATISFIED,
        ])

        simulate = Mock(return_value=UPGRADE)
        install = Mock()

        result = MODULE.execute_provisioning(
            inspect, simulate, install, approve
        )

        self.assertEqual(result, "PROVISIONED")

        simulate.assert_any_call([
            "cargo/trixie-backports",
            "rustc/trixie-backports",
        ])

    def test_exact_simulation_change_rejected(self):
        install = Mock()

        changed = INSTALL.replace(
            "1.5.6-1", "1.5.7-1"
        )

        with self.assertRaises(ValueError):
            MODULE.execute_provisioning(
                Mock(return_value=MISSING),
                Mock(side_effect=[INSTALL, changed]),
                install,
                approve,
            )

        install.assert_not_called()

    def test_post_approval_change_rejected(self):
        install = Mock()

        changed = INSTALL.replace(
            "1.5.6-1", "1.5.7-1"
        )

        with self.assertRaises(ValueError):
            MODULE.execute_provisioning(
                Mock(return_value=MISSING),
                Mock(side_effect=[
                    INSTALL, INSTALL, changed,
                ]),
                install,
                approve,
            )

        install.assert_not_called()

    def test_host_state_change_rejected(self):
        install = Mock()

        with self.assertRaises(ValueError):
            MODULE.execute_provisioning(
                Mock(side_effect=[MISSING, SATISFIED]),
                Mock(return_value=INSTALL),
                install,
                approve,
            )

        install.assert_not_called()

    def test_failed_installation_stops_controller(self):
        install = Mock(
            side_effect=RuntimeError("APT failed")
        )

        with self.assertRaises(RuntimeError):
            MODULE.execute_provisioning(
                Mock(return_value=MISSING),
                Mock(return_value=INSTALL),
                install,
                approve,
            )

    def test_post_install_verification_failure(self):
        with self.assertRaises(RuntimeError):
            MODULE.execute_provisioning(
                Mock(return_value=MISSING),
                Mock(return_value=INSTALL),
                Mock(),
                approve,
            )

    def test_invalid_approval_digest_rejected(self):
        install = Mock()

        approval = MODULE.APPROVAL.Approval(
            "package-installation",
            "0" * 64,
        )

        result = MODULE.execute_provisioning(
            Mock(return_value=MISSING),
            Mock(return_value=INSTALL),
            install,
            Mock(return_value=approval),
        )

        self.assertEqual(result, "DENIED")
        install.assert_not_called()



class RealBackendTests(unittest.TestCase):

    def test_held_package_rejected(self):
        plan = MODULE.parse_transaction(INSTALL)

        with self.assertRaises(ValueError):
            MODULE.reject_held(plan, {"xorriso"})

    def test_architecture_qualified_hold_rejected(self):
        plan = MODULE.parse_transaction(INSTALL)

        with self.assertRaises(ValueError):
            MODULE.reject_held(plan, {"xorriso:amd64"})

    def test_unrelated_hold_allowed(self):
        plan = MODULE.parse_transaction(INSTALL)

        MODULE.reject_held(plan, {"unrelated"})

    def test_exact_installed_version(self):
        from unittest.mock import patch

        result = Mock()
        result.stdout = "install ok installed\t1.5.6-1"

        with patch.object(
            MODULE.subprocess, "run", return_value=result
        ):
            MODULE.verify_installed(["xorriso=1.5.6-1"])

    def test_wrong_installed_version_rejected(self):
        from unittest.mock import patch

        result = Mock()
        result.stdout = "install ok installed\t1.0"

        with patch.object(
            MODULE.subprocess, "run", return_value=result
        ):
            with self.assertRaises(RuntimeError):
                MODULE.verify_installed(["xorriso=1.5.6-1"])

    def test_unversioned_argument_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.verify_installed(["xorriso"])

    def test_simulation_never_uses_sudo(self):
        from unittest.mock import patch

        result = Mock()
        result.stdout = INSTALL

        with patch.object(
            MODULE, "held_packages", return_value=set()
        ), patch.object(
            MODULE, "validate_native_transaction"
        ), patch.object(
            MODULE.subprocess, "run", return_value=result
        ) as run:
            MODULE.simulate_real(["xorriso"])

        command = run.call_args.args[0]

        self.assertEqual(command[0], "/usr/bin/apt-get")
        self.assertIn("-s", command)
        self.assertNotIn("sudo", command)

    def test_installation_requires_terminal(self):
        from unittest.mock import patch

        with patch.object(
            MODULE.os, "geteuid", return_value=1000
        ), patch.object(
            MODULE.sys.stdin, "isatty", return_value=False
        ), patch.object(
            MODULE.subprocess, "run"
        ) as run:
            with self.assertRaises(RuntimeError):
                MODULE.install_real(["xorriso=1.5.6-1"])

        run.assert_not_called()

    def test_invalid_installation_argument_rejected(self):
        from unittest.mock import patch

        with patch.object(
            MODULE.os, "geteuid", return_value=1000
        ), patch.object(
            MODULE.sys.stdin, "isatty", return_value=True
        ), patch.object(
            MODULE.subprocess, "run"
        ) as run:
            with self.assertRaises(ValueError):
                MODULE.install_real(["--allow-unauthenticated"])

        run.assert_not_called()

    def test_privileged_command_is_interactive(self):
        from unittest.mock import patch
        with patch.object(MODULE, "verify_preinstall_boundary"):
            from unittest.mock import patch

            with patch.object(
                MODULE.os, "geteuid", return_value=1000
            ), patch.object(
                MODULE.sys.stdin, "isatty", return_value=True
            ), patch.object(
                MODULE.subprocess, "run"
            ) as run, patch.object(
                MODULE, "verify_installed"
            ) as verify, patch.object(
                MODULE.subprocess, "check_output", return_value=""
            ):
                MODULE.install_real(["xorriso=1.5.6-1"])

            command = run.call_args.args[0]

            self.assertEqual(
                command[:3],
                ["/usr/bin/sudo", "--", "/usr/bin/apt-get"],
            )

            self.assertNotIn("-y", command)
            self.assertNotIn("--assume-yes", command)
            self.assertIn("--no-remove", command)

            verify.assert_called_once_with(
                ["xorriso=1.5.6-1"]
            )



class BootstrapTests(unittest.TestCase):

    def test_satisfied_host_never_refreshes(self):
        from unittest.mock import patch

        state = {
            "missing_packages": [],
            "rust_provisioning_required": False,
        }

        with patch.object(
            MODULE, "refresh_indexes"
        ) as refresh:
            MODULE.prepare_package_sources(state)

        refresh.assert_not_called()

    def test_missing_dependencies_refresh_indexes(self):
        from unittest.mock import patch

        state = {
            "missing_packages": ["xorriso"],
            "rust_provisioning_required": False,
        }

        with patch.object(
            MODULE, "refresh_indexes"
        ) as refresh:
            MODULE.prepare_package_sources(state)

        refresh.assert_called_once_with()

    def test_existing_backports_are_reused(self):
        from unittest.mock import patch

        state = {
            "missing_packages": [],
            "rust_provisioning_required": True,
        }

        with patch.object(
            MODULE, "refresh_indexes"
        ) as refresh, patch.object(
            MODULE,
            "backports_candidate_available",
            return_value=True,
        ), patch.object(
            MODULE, "configure_backports"
        ) as configure:
            MODULE.prepare_package_sources(state)

        refresh.assert_called_once_with()
        configure.assert_not_called()

    def test_missing_backports_are_configured(self):
        from unittest.mock import patch

        state = {
            "missing_packages": [],
            "rust_provisioning_required": True,
        }

        with patch.object(
            MODULE, "refresh_indexes"
        ) as refresh, patch.object(
            MODULE,
            "backports_candidate_available",
            side_effect=[False, True],
        ), patch.object(
            MODULE, "configure_backports"
        ) as configure:
            MODULE.prepare_package_sources(state)

        self.assertEqual(refresh.call_count, 2)
        configure.assert_called_once_with()

    def test_unavailable_backports_stop_bootstrap(self):
        from unittest.mock import patch

        state = {
            "missing_packages": [],
            "rust_provisioning_required": True,
        }

        with patch.object(
            MODULE, "refresh_indexes"
        ), patch.object(
            MODULE,
            "backports_candidate_available",
            return_value=False,
        ), patch.object(
            MODULE, "configure_backports"
        ):
            with self.assertRaises(RuntimeError):
                MODULE.prepare_package_sources(state)

    def test_refresh_denial_never_executes_apt(self):
        from unittest.mock import patch

        with patch.object(
            MODULE,
            "confirm_operation",
            side_effect=RuntimeError("declined"),
        ), patch.object(
            MODULE.subprocess, "run"
        ) as run:
            with self.assertRaises(RuntimeError):
                MODULE.refresh_indexes()

        run.assert_not_called()

    def test_refresh_uses_authenticated_system_apt(self):
        from unittest.mock import patch

        with patch.object(
            MODULE, "confirm_operation"
        ), patch.object(
            MODULE.subprocess, "run"
        ) as run:
            MODULE.refresh_indexes()

        command = run.call_args.args[0]

        self.assertEqual(
            command[:3],
            ["/usr/bin/sudo", "--", "/usr/bin/apt-get"],
        )

        self.assertEqual(command[-1], "update")
        self.assertIn(
            "Acquire::AllowInsecureRepositories=false",
            command,
        )
        self.assertIn(
            "APT::Update::Error-Mode=any",
            command,
        )



class RepositoryOriginTests(unittest.TestCase):

    def fixture(self):
        from types import SimpleNamespace

        origin = SimpleNamespace(
            trusted=True,
            component="main",
            archive="stable",
            origin="Debian",
            site="deb.debian.org",
            codename="trixie",
        )

        candidate = SimpleNamespace(
            version="1.5.6-1",
            architecture="amd64",
            origins=[origin],
        )

        cache = {
            "xorriso": SimpleNamespace(
                versions=[candidate]
            )
        }

        plan = {
            "packages": [{
                "package": "xorriso",
                "action": "install",
                "installed_version": None,
                "candidate_version": "1.5.6-1",
            }]
        }

        return plan, cache, origin, candidate

    def test_official_repository_accepted(self):
        plan, cache, _, _ = self.fixture()
        MODULE.validate_repository_origins(plan, cache)

    def test_untrusted_origin_rejected(self):
        plan, cache, origin, _ = self.fixture()
        origin.trusted = False

        with self.assertRaises(ValueError):
            MODULE.validate_repository_origins(plan, cache)

    def test_unapproved_repository_host_rejected(self):
        plan, cache, origin, _ = self.fixture()
        origin.site = "example.invalid"

        with self.assertRaises(ValueError):
            MODULE.validate_repository_origins(plan, cache)

    def test_wrong_debian_release_rejected(self):
        plan, cache, origin, _ = self.fixture()
        origin.codename = "forky"

        with self.assertRaises(ValueError):
            MODULE.validate_repository_origins(plan, cache)

    def test_exact_version_missing_rejected(self):
        plan, cache, _, candidate = self.fixture()
        candidate.version = "1.5.6-2"

        with self.assertRaises(ValueError):
            MODULE.validate_repository_origins(plan, cache)

    def test_missing_bindings_stop_provisioning(self):
        from unittest.mock import patch

        with patch.object(
            MODULE,
            "native_bindings_available",
            return_value=False,
        ):
            with self.assertRaises(RuntimeError):
                MODULE.require_native_bindings()

    def test_available_bindings_accepted(self):
        from unittest.mock import patch

        with patch.object(
            MODULE,
            "native_bindings_available",
            return_value=True,
        ):
            MODULE.require_native_bindings()



class SourceTrustTests(unittest.TestCase):

    def test_normal_deb822_source(self):
        MODULE.validate_source_text(
            "Types: deb\n"
            "URIs: https://deb.debian.org/debian\n"
            "Suites: trixie\n"
            "Components: main\n"
        )

    def test_trusted_override_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_source_text("Trusted: yes\n")

    def test_insecure_override_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_source_text(
                "Allow-Insecure: true\n"
            )

    def test_weak_authentication_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_source_text(
                "Allow-Weak: yes\n"
            )

    def test_expiry_check_disabled_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_source_text(
                "Check-Valid-Until: no\n"
            )

    def test_date_check_disabled_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_source_text(
                "Check-Date: false\n"
            )

    def test_one_line_trusted_override_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.validate_source_text(
                "deb [trusted=yes] "
                "https://deb.debian.org/debian trixie main"
            )

    def test_one_line_secure_options_accepted(self):
        MODULE.validate_source_text(
            "deb [trusted=no check-date=yes] "
            "https://deb.debian.org/debian trixie main"
        )

    def test_commented_override_ignored(self):
        MODULE.validate_source_text(
            "# Trusted: yes\n"
        )



class PreinstallBoundaryTests(unittest.TestCase):

    def test_healthy_database_accepted(self):
        from unittest.mock import patch
        from types import SimpleNamespace

        with patch.object(
            MODULE, "validate_system_sources"
        ) as sources, patch.object(
            MODULE.subprocess,
            "run",
            return_value=SimpleNamespace(
                stdout="", stderr=""
            ),
        ) as run:
            MODULE.verify_preinstall_boundary()

        sources.assert_called_once_with()

        self.assertEqual(
            run.call_args.args[0],
            ["/usr/bin/dpkg", "--audit"],
        )

    def test_dirty_database_rejected(self):
        from unittest.mock import patch
        from types import SimpleNamespace

        with patch.object(
            MODULE, "validate_system_sources"
        ), patch.object(
            MODULE.subprocess,
            "run",
            return_value=SimpleNamespace(
                stdout="Unconfigured package",
                stderr="",
            ),
        ):
            with self.assertRaises(RuntimeError):
                MODULE.verify_preinstall_boundary()

    def test_database_warning_rejected(self):
        from unittest.mock import patch
        from types import SimpleNamespace

        with patch.object(
            MODULE, "validate_system_sources"
        ), patch.object(
            MODULE.subprocess,
            "run",
            return_value=SimpleNamespace(
                stdout="",
                stderr="Database warning",
            ),
        ):
            with self.assertRaises(RuntimeError):
                MODULE.verify_preinstall_boundary()

    def test_unsafe_sources_stop_before_database_probe(self):
        from unittest.mock import patch

        with patch.object(
            MODULE,
            "validate_system_sources",
            side_effect=ValueError("unsafe source"),
        ), patch.object(
            MODULE.subprocess, "run"
        ) as run:
            with self.assertRaises(ValueError):
                MODULE.verify_preinstall_boundary()

        run.assert_not_called()

    def test_database_probe_failure_stops_execution(self):
        from unittest.mock import patch
        import subprocess

        with patch.object(
            MODULE, "validate_system_sources"
        ), patch.object(
            MODULE.subprocess,
            "run",
            side_effect=subprocess.CalledProcessError(
                1, ["dpkg", "--audit"]
            ),
        ):
            with self.assertRaises(
                subprocess.CalledProcessError
            ):
                MODULE.verify_preinstall_boundary()


if __name__ == "__main__":
    unittest.main()
