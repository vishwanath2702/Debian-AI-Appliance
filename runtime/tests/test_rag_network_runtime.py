"""Isolated behavioral tests for DAIA RAG network authorization."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
VERIFIER = ROOT / "runtime/daia-rag-verify-network"
PG_ID = "a" * 64
NETWORK_ID = "b" * 64


class RAGNetworkRuntimeTests(unittest.TestCase):
    def verify(self, members, attachment=NETWORK_ID,
               network_id=NETWORK_ID, mode="runtime", webui_id=None,
               webui_attachment=NETWORK_ID,
               tika_id=None, searxng_id=None,
               searxng_attachment=NETWORK_ID,
               auto_searxng_id=None,
               membership_drift=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            docker = root / "docker"
            log = root / "docker.log"

            docker.write_text(r"""#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "$DAIA_TEST_LOG"

case "${1:-}" in
  info) exit 0 ;;
  network)
    [[ "${2:-}" == inspect ]] || exit 99
    case "$*" in
      *".Containers"*)
        printf '%s\n' "$DAIA_TEST_MEMBERS"
        if [[ "$DAIA_TEST_MEMBERSHIP_DRIFT" == 1 ]] &&
           [[ "$(grep -c '\.Containers' "$DAIA_TEST_LOG")" -gt 1 ]]; then
          printf '%s\n' "9999999999999999999999999999999999999999999999999999999999999999"
        fi
        ;;
      *".Id"*)
        printf '%s\n' "$DAIA_TEST_NETWORK_ID"
        ;;
      *)
        printf 'daia-rag-internal\tbridge\ttrue\trag\ttrue\n'
        ;;
    esac
    ;;
  container)
    [[ "${2:-}" == inspect ]] || exit 99
    if [[ -n "$DAIA_TEST_SEARXNG_ID" &&
          "${*: -1}" == "$DAIA_TEST_SEARXNG_ID" ]]; then
      printf '%s\n' "$DAIA_TEST_SEARXNG_ATTACHMENT"
    elif [[ "${*: -1}" == "$DAIA_TEST_WEBUI_ID" ]]; then
      printf '%s\n' "$DAIA_TEST_WEBUI_ATTACHMENT"
    else
      printf '%s\n' "$DAIA_TEST_ATTACHMENT"
    fi
    ;;
  *) exit 99 ;;
esac
""")
            docker.chmod(0o755)

            env = os.environ.copy()
            env.update({
                "PATH": str(root) + ":" + env["PATH"],
                "DAIA_TEST_LOG": str(log),
                "DAIA_TEST_MEMBERS": members,
                "DAIA_TEST_ATTACHMENT": attachment,
                "DAIA_TEST_NETWORK_ID": network_id,
                "DAIA_TEST_WEBUI_ID": webui_id or "",
                "DAIA_TEST_WEBUI_ATTACHMENT": webui_attachment,
                "DAIA_TEST_SEARXNG_ID": searxng_id or auto_searxng_id or "",
                "DAIA_TEST_AUTO_SEARXNG_ID": auto_searxng_id or "",
                "DAIA_TEST_MEMBERSHIP_DRIFT": "1" if membership_drift else "0",
                "DAIA_TEST_SEARXNG_ATTACHMENT": searxng_attachment,
            })

            # Create a test-only copy with the root check bypassed.
            # Never modify the production verifier.
            verifier_copy = root / "verifier-under-test"
            verifier_source = VERIFIER.read_text()

            resolver = root / "mock-peer-resolver"
            resolver.write_text(
                "#!/usr/bin/env bash\n"
                "cat >/dev/null\n"
                'printf "RESOLVE %s\\n" "$1" >> "$DAIA_TEST_LOG"\n'
                '[[ -n "$DAIA_TEST_AUTO_SEARXNG_ID" && '
                '"$1" == "$DAIA_TEST_AUTO_SEARXNG_ID" ]]\n'
            )
            resolver.chmod(0o755)
            env["DAIA_TEST_RESOLVER"] = str(resolver)

            invocation = '/usr/bin/python3 -I -B - "$1"'
            self.assertEqual(
                verifier_source.count(invocation), 1
            )
            verifier_source = verifier_source.replace(
                invocation,
                '"$DAIA_TEST_RESOLVER" "$1"',
                1,
            )
            guard = '[[ "$EUID" -ne 0 ]]'
            if verifier_source.count(guard) != 1:
                raise AssertionError("Production root guard changed")
            verifier_copy.write_text(
                verifier_source.replace(guard, '[[ 0 -ne 0 ]]', 1)
            )

            command = [
                "bash", str(verifier_copy), mode, PG_ID,
            ]
            if searxng_id is not None:
                command.extend([
                    webui_id or "",
                    tika_id or "",
                    searxng_id,
                ])
            elif tika_id is not None:
                command.extend([webui_id or "", tika_id])
            elif webui_id is not None:
                command.append(webui_id)

            result = subprocess.run(
                command,
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )

            events = log.read_text() if log.exists() else ""
            self.assertIn(
                "network inspect",
                events,
                "Verifier did not reach mocked network inspection",
            )
            return result, events

    def test_registration_accepts_empty_network(self):
        result, _ = self.verify("", mode="registration")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_registration_accepts_trusted_postgresql_member(self):
        result, _ = self.verify(PG_ID, mode="registration")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_registration_rejects_unknown_member(self):
        result, _ = self.verify("c" * 64, mode="registration")
        self.assertNotEqual(result.returncode, 0)

    def test_registration_rejects_extra_member(self):
        result, _ = self.verify(
            PG_ID + "\\n" + "c" * 64,
            mode="registration",
        )
        self.assertNotEqual(result.returncode, 0)

    def test_registration_rejects_postgresql_attachment_mismatch(self):
        result, _ = self.verify(
            PG_ID,
            attachment="c" * 64,
            mode="registration",
        )
        self.assertNotEqual(result.returncode, 0)

    def test_registration_rejects_invalid_network_identity(self):
        result, _ = self.verify(
            PG_ID,
            network_id="invalid",
            mode="registration",
        )
        self.assertNotEqual(result.returncode, 0)

    def test_prestart_accepts_empty_network(self):
        result, events = self.verify("", mode="prestart")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("network inspect", events)

    def test_prestart_rejects_existing_member(self):
        result, _ = self.verify(PG_ID, mode="prestart")
        self.assertNotEqual(result.returncode, 0)

    def test_prestart_rejects_unregistered_member(self):
        result, _ = self.verify("c" * 64, mode="prestart")
        self.assertNotEqual(result.returncode, 0)

    def test_accepts_registered_postgresql(self):
        result, _ = self.verify(PG_ID)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejects_unregistered_member(self):
        result, _ = self.verify("c" * 64)
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_extra_member(self):
        result, _ = self.verify(PG_ID + "\n" + "c" * 64)
        self.assertNotEqual(result.returncode, 0)

    def test_accepts_registered_postgresql_and_webui(self):
        webui_id = "d" * 64
        result, _ = self.verify(
            PG_ID + "\n" + webui_id,
            webui_id=webui_id,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejects_webui_network_identity_mismatch(self):
        webui_id = "d" * 64
        result, _ = self.verify(
            PG_ID + "\n" + webui_id,
            webui_id=webui_id,
            webui_attachment="c" * 64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_unregistered_webui_member(self):
        result, _ = self.verify(
            PG_ID + "\n" + "e" * 64,
            webui_id="d" * 64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_empty_membership(self):
        result, _ = self.verify("")
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_network_identity_mismatch(self):
        result, _ = self.verify(PG_ID, attachment="c" * 64)
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_invalid_network_identity(self):
        result, _ = self.verify(PG_ID, network_id="invalid")
        self.assertNotEqual(result.returncode, 0)


    def test_accepts_postgresql_and_registered_searxng(self):
        searxng = "f" * 64
        result, _ = self.verify(
            PG_ID + "\n" + searxng,
            searxng_id=searxng,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_accepts_all_four_registered_members(self):
        webui, tika, searxng = "d" * 64, "e" * 64, "f" * 64
        result, _ = self.verify(
            "\n".join((PG_ID, webui, tika, searxng)),
            webui_id=webui,
            tika_id=tika,
            searxng_id=searxng,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejects_missing_registered_searxng(self):
        result, _ = self.verify(PG_ID, searxng_id="f" * 64)
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_unregistered_searxng(self):
        result, _ = self.verify(PG_ID + "\n" + "f" * 64)
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_wrong_searxng_attachment(self):
        searxng = "f" * 64
        result, _ = self.verify(
            PG_ID + "\n" + searxng,
            searxng_id=searxng,
            searxng_attachment="c" * 64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_duplicate_searxng_identity(self):
        webui, tika = "d" * 64, "e" * 64
        for duplicate in (PG_ID, webui, tika):
            with self.subTest(duplicate=duplicate):
                result, _ = self.verify(
                    PG_ID,
                    webui_id=webui,
                    tika_id=tika,
                    searxng_id=duplicate,
                )
                self.assertNotEqual(result.returncode, 0)

    def test_rejects_invalid_searxng_identity(self):
        result, _ = self.verify(PG_ID, searxng_id="invalid")
        self.assertNotEqual(result.returncode, 0)

    def test_rejects_extra_rag_member_with_searxng(self):
        searxng = "f" * 64
        result, _ = self.verify(
            PG_ID + "\n" + searxng + "\n" + "9" * 64,
            searxng_id=searxng,
        )
        self.assertNotEqual(result.returncode, 0)


    def test_runtime_resolves_verified_fourth_peer(self):
        webui, tika, search = "d"*64, "e"*64, "f"*64
        result, events = self.verify(
            "\n".join((PG_ID, webui, tika, search)),
            webui_id=webui, tika_id=tika,
            auto_searxng_id=search,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("RESOLVE " + search, events)

    def test_runtime_resolves_search_with_partial_rag_peers(self):
        search = "f"*64
        for webui, tika in (
            (None, None),
            ("d"*64, None),
            (None, "e"*64),
        ):
            with self.subTest(webui=webui, tika=tika):
                members = [
                    value for value in (
                        PG_ID, webui, tika, search
                    ) if value
                ]
                result, _ = self.verify(
                    "\n".join(members),
                    webui_id=webui, tika_id=tika,
                    auto_searxng_id=search,
                )
                self.assertEqual(
                    result.returncode, 0, result.stderr
                )

    def test_runtime_rejects_different_registered_peer(self):
        result, _ = self.verify(
            PG_ID + "\n" + "f"*64,
            auto_searxng_id="9"*64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_runtime_rejects_fifth_peer_even_with_trusted_search(self):
        result, events = self.verify(
            "\n".join((
                PG_ID, "d"*64, "e"*64, "f"*64, "9"*64
            )),
            webui_id="d"*64, tika_id="e"*64,
            auto_searxng_id="f"*64,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("RESOLVE ", events)

    def test_runtime_rejects_duplicate_additional_peer(self):
        result, _ = self.verify(
            "\n".join((PG_ID, "f"*64, "f"*64)),
            auto_searxng_id="f"*64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_runtime_preserves_required_webui_membership(self):
        result, _ = self.verify(
            PG_ID + "\n" + "f"*64,
            webui_id="d"*64,
            auto_searxng_id="f"*64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_runtime_preserves_required_tika_membership(self):
        result, _ = self.verify(
            PG_ID + "\n" + "f"*64,
            tika_id="e"*64,
            auto_searxng_id="f"*64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_runtime_rejects_resolved_peer_network_mismatch(self):
        result, _ = self.verify(
            PG_ID + "\n" + "f"*64,
            auto_searxng_id="f"*64,
            searxng_attachment="9"*64,
        )
        self.assertNotEqual(result.returncode, 0)

    def test_runtime_rejects_membership_drift(self):
        result, _ = self.verify(
            PG_ID + "\n" + "f"*64,
            auto_searxng_id="f"*64,
            membership_drift=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("membership changed", result.stderr)

    def test_runtime_does_not_resolve_absent_search(self):
        result, events = self.verify(
            "\n".join((PG_ID, "d"*64, "e"*64)),
            webui_id="d"*64, tika_id="e"*64,
            auto_searxng_id="f"*64,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("RESOLVE ", events)

    def test_explicit_four_peer_interface_remains_exact(self):
        result, events = self.verify(
            PG_ID + "\n" + "f"*64,
            searxng_id="f"*64,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("RESOLVE ", events)

    def test_provisioning_does_not_adopt_search_peer(self):
        for mode in ("provision", "prestart", "registration"):
            with self.subTest(mode=mode):
                result, events = self.verify(
                    PG_ID + "\n" + "f"*64,
                    mode=mode,
                    auto_searxng_id="f"*64,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("RESOLVE ", events)


class RuntimeSearxngResolverTests(unittest.TestCase):
    """Execute the real embedded resolver with inert mocks."""

    def execute(self, *, enabled=True, missing_marker=False,
                bad_directory=False, bad_config_mode=False,
                registration_ok=True, registered_id=None,
                running_state=b"true|false|false|running\n",
                candidate="f"*64, uid=0):

        from contextlib import redirect_stderr
        from io import StringIO
        from types import SimpleNamespace
        from unittest.mock import patch
        import runpy
        import stat
        import sys

        source = VERIFIER.read_text()

        start = "<<'PY_SEARXNG_PEER'\n"
        end = "\nPY_SEARXNG_PEER\n"

        self.assertEqual(source.count(start), 1)
        self.assertEqual(source.count(end), 1)

        code = source.split(start, 1)[1].split(end, 1)[0]
        compiled = compile(code, "<runtime-peer-resolver>", "exec")

        marker = "/var/lib/daia/firstboot-complete"
        config = "/opt/daia/searxng_config.py"
        helper = "/usr/libexec/daia-searxng-verify-registration"

        def metadata(path):
            if path == marker and missing_marker:
                raise FileNotFoundError(path)

            if path in (marker, config, helper):
                mode = 0o755 if path == helper else 0o644

                if path == config and bad_config_mode:
                    mode = 0o666

                return SimpleNamespace(
                    st_mode=stat.S_IFREG | mode,
                    st_uid=0, st_gid=0,
                    st_nlink=1,
                    st_size=0 if path == marker else 100,
                )

            mode = 0o777 if bad_directory else 0o755

            return SimpleNamespace(
                st_mode=stat.S_IFDIR | mode,
                st_uid=0, st_gid=0,
                st_nlink=1, st_size=0,
            )

        calls = []

        def mock_run(command, **kwargs):
            calls.append(command)

            if command[-1] == "--resolve-registered":
                identity = (
                    candidate if registered_id is None
                    else registered_id
                )

                return SimpleNamespace(
                    returncode=0 if registration_ok else 1,
                    stdout=identity.encode() + b"\n",
                )

            if command[:3] == [
                "/usr/bin/docker", "container", "inspect"
            ]:
                return SimpleNamespace(
                    returncode=0,
                    stdout=running_state,
                )

            raise AssertionError("Unexpected command")

        errors = StringIO()
        status = 0

        with patch.object(os, "geteuid", return_value=uid), \
             patch.object(os, "lstat", side_effect=metadata), \
             patch.object(
                 runpy, "run_path",
                 return_value={"enabled": lambda: enabled}
             ), \
             patch.object(subprocess, "run", side_effect=mock_run), \
             patch.object(sys, "argv", ["-", candidate]), \
             redirect_stderr(errors):

            try:
                exec(compiled, {"__name__": "__main__"})
            except SystemExit as error:
                status = error.code

        return status, calls

    def test_trusted_registered_running_peer(self):
        status, calls = self.execute()
        self.assertEqual(status, 0)
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0][-1], "--resolve-registered")
        self.assertEqual(calls[1][-1], "f"*64)

    def test_disabled_feature_refused(self):
        status, calls = self.execute(enabled=False)
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_non_boolean_feature_refused(self):
        status, calls = self.execute(enabled="true")
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_firstboot_incomplete_refused(self):
        status, calls = self.execute(missing_marker=True)
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_untrusted_directory_refused(self):
        status, calls = self.execute(bad_directory=True)
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_writable_configuration_refused(self):
        status, calls = self.execute(bad_config_mode=True)
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_registration_failure_refused(self):
        status, calls = self.execute(registration_ok=False)
        self.assertNotEqual(status, 0)
        self.assertEqual(len(calls), 1)

    def test_stale_registration_refused(self):
        status, calls = self.execute(registered_id="9"*64)
        self.assertNotEqual(status, 0)
        self.assertEqual(len(calls), 1)

    def test_non_running_states_refused(self):
        for state in (
            b"false|false|false|created\n",
            b"false|false|false|exited\n",
            b"true|true|false|paused\n",
            b"true|false|true|restarting\n",
            b"malformed",
        ):
            with self.subTest(state=state):
                status, _ = self.execute(running_state=state)
                self.assertNotEqual(status, 0)

    def test_non_root_refused(self):
        status, calls = self.execute(uid=1000)
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_malformed_candidate_refused(self):
        status, calls = self.execute(candidate="invalid")
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])


if __name__ == "__main__":
    unittest.main()
