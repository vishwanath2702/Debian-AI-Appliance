"""Offline regression tests for the independent application database."""
import importlib.util
import subprocess
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]

def load(name, path):
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

p = load("app_db_provision", "daia-openwebui-rag-provision.py")
c = load("app_db_credential", "daia-openwebui-pgvector-credentials.py")
ID = "a" * 64
TIKA = "b" * 64
PASSWORD = b"independent_webui_application_secret_0123456789"
RAG = b"independent_vector_secret_0123456789abcd"

def result(stdout="", returncode=0):
    return SimpleNamespace(stdout=stdout, stderr="private", returncode=returncode)

class ApplicationDatabaseTests(unittest.TestCase):
    def test_credential_names_separate(self):
        self.assertEqual(c.APP_SECRET_NAME, p.APP_SECRET_NAME)
        self.assertNotEqual(c.APP_SECRET_NAME, c.SECRET_NAME)
        with patch.object(c, "ensure_credential") as ensure:
            c.ensure_application_credential()
            ensure.assert_called_once_with(c.STATE_DIRECTORY, secret_name=c.APP_SECRET_NAME)
        with self.assertRaises(ValueError):
            c.validate_secret_name("../pgpass")

    def test_application_credential_reader(self):
        with patch.object(p, "open_state_directory", return_value=77), \
             patch.object(p, "validate_secret", side_effect=[PASSWORD, RAG]) as secret, \
             patch.object(p.os, "close") as close:
            self.assertEqual(p.validate_webui_app_credential(), PASSWORD)
            self.assertEqual(secret.call_args_list[0].kwargs, {"secret_name": p.APP_SECRET_NAME})
            self.assertEqual(secret.call_args_list[1].kwargs, {})
            close.assert_called_once_with(77)

    def test_same_secret_refused(self):
        with patch.object(p, "open_state_directory", return_value=77), \
             patch.object(p, "validate_secret", return_value=PASSWORD), \
             patch.object(p.os, "close"):
            with self.assertRaises(p.ProvisioningError):
                p.validate_webui_app_credential()

    def test_secret_name_allowlist(self):
        with patch.object(p.os, "open") as op:
            with self.assertRaises(p.ProvisioningError):
                p.validate_secret(77, secret_name="../pgpass")
            op.assert_not_called()

    def test_scram_roundtrip_and_independent_salt(self):
        a, b = p.app_scram_verifier(PASSWORD), p.app_scram_verifier(PASSWORD)
        self.assertNotEqual(a, b)
        self.assertTrue(p.verify_role_password(PASSWORD, a))
        with self.assertRaises(p.ProvisioningError):
            p.verify_role_password(RAG, a)
        for invalid in (b"short", b"x" * 257, b"x " * 32, "not bytes"):
            with self.assertRaises(p.ProvisioningError):
                p.app_scram_verifier(invalid)

    def test_inventory_exact_and_partial_fails(self):
        for value, expected in (("0|0\n", False), ("1|1\n", True)):
            self.assertIs(p.app_inventory(ID, Mock(return_value=result(value))), expected)
        for value in ("0|1\n", "1|0\n", "", "1|1\nextra\n"):
            with self.assertRaises(p.ProvisioningError):
                p.app_inventory(ID, Mock(return_value=result(value)))

    def test_creation_contract_and_no_plaintext(self):
        runner = Mock(return_value=result())
        self.assertTrue(p.create_app_database(ID, PASSWORD, runner))
        argv = runner.call_args.args[0]
        options = runner.call_args.kwargs
        sql = options["input"]
        self.assertEqual(argv[:4], ["docker", "exec", "-i", ID])
        self.assertIn("require_auth=scram-sha-256", argv[-1])
        self.assertNotIn(PASSWORD.decode(), " ".join(argv) + sql)
        self.assertNotIn("env", options)
        self.assertNotIn("shell", options)
        for token in ("pg_advisory_lock", "NOLOGIN", "NOSUPERUSER",
                      "NOCREATEDB", "NOCREATEROLE", "NOINHERIT",
                      "NOREPLICATION", "NOBYPASSRLS", "TEMPLATE template0",
                      "ALLOW_CONNECTIONS false", "REVOKE ALL ON DATABASE daia_webui FROM PUBLIC",
                      "REVOKE CONNECT ON DATABASE daia_rag, postgres, template1 FROM PUBLIC",
                      "ALTER ROLE daia_webui_app LOGIN"):
            self.assertIn(token, sql)
        self.assertLess(sql.index("REVOKE ALL"), sql.index("ALTER ROLE daia_webui_app LOGIN"))
        self.assertNotIn("DROP ", sql)
        self.assertNotIn("ALTER ROLE daia_openwebui", sql)

    def test_transport_failures_redacted(self):
        for outcome in (result(PASSWORD.decode(), 1), result(None)):
            with self.assertRaises(p.ProvisioningError) as ex:
                p.app_psql(ID, "SELECT 1;", Mock(return_value=outcome))
            self.assertNotIn(PASSWORD.decode(), str(ex.exception))
        for error in (OSError("secret"), subprocess.TimeoutExpired(["private"], 1)):
            with self.assertRaises(p.ProvisioningError):
                p.app_psql(ID, "SELECT 1;", Mock(side_effect=error))
        runner = Mock()
        with self.assertRaises(p.ProvisioningError):
            p.app_psql("daia-pgvector", "", runner)
        runner.assert_not_called()

    def test_verification_transport_and_session(self):
        verifier = p.app_scram_verifier(PASSWORD)
        runner = Mock(side_effect=[result("ok\n"), result(verifier+"\n"), result("ok\n")])
        self.assertTrue(p.verify_app_database(ID, PASSWORD, runner))
        self.assertEqual(runner.call_count, 3)
        for call in runner.call_args_list:
            self.assertNotIn(PASSWORD.decode(), " ".join(call.args[0]))
            self.assertNotIn("env", call.kwargs)
        self.assertIn(PASSWORD.decode(), runner.call_args.kwargs["input"])
        self.assertIn("require_auth=scram-sha-256", runner.call_args.kwargs["input"])
        self.assertIn("current_schema()='public'", p.APP_SESSION_SQL)
        self.assertIn("pg_auth_members", p.APP_VERIFY_SQL)
        self.assertIn("NOT has_database_privilege('daia_openwebui','daia_webui','CONNECT')", p.APP_VERIFY_SQL)
        self.assertIn("datname <> 'daia_webui'", p.APP_VERIFY_SQL)

    def test_bad_acl_password_and_session_block(self):
        verifier = p.app_scram_verifier(PASSWORD)
        for replies in ([result("fail\n")],
                        [result("ok\n"), result(p.app_scram_verifier(RAG)+"\n")],
                        [result("ok\n"), result(verifier+"\n"), result("fail\n")]):
            with self.assertRaises(p.ProvisioningError):
                p.verify_app_database(ID, PASSWORD, Mock(side_effect=replies))

    def test_create_and_reuse_preserve_rag_verification(self):
        for existing in (False, True):
            with patch.object(p.os, "geteuid", return_value=0), \
                 patch.object(p, "authorize_container", return_value=ID), \
                 patch.object(p, "verify_existing_role") as rag, \
                 patch.object(p, "validate_webui_app_credential", return_value=PASSWORD), \
                 patch.object(p, "app_inventory", return_value=existing), \
                 patch.object(p, "create_app_database") as create, \
                 patch.object(p, "verify_app_database") as verify:
                self.assertTrue(p.provision_application(TIKA))
                self.assertEqual(rag.call_count, 2)
                if existing:
                    create.assert_not_called()
                else:
                    create.assert_called_once_with(ID, PASSWORD)
                verify.assert_called_once_with(ID, PASSWORD)

    def test_root_and_rag_authorization_required(self):
        with patch.object(p.os, "geteuid", return_value=1000), \
             patch.object(p, "authorize_container") as auth:
            with self.assertRaises(p.ProvisioningError):
                p.provision_application()
            auth.assert_not_called()
        with patch.object(p.os, "geteuid", return_value=0), \
             patch.object(p, "authorize_container", return_value=ID), \
             patch.object(p, "verify_existing_role", side_effect=p.ProvisioningError("denied")), \
             patch.object(p, "validate_webui_app_credential") as secret, \
             patch.object(p, "create_app_database") as create:
            with self.assertRaises(p.ProvisioningError):
                p.provision_application()
            secret.assert_not_called()
            create.assert_not_called()

    def test_readonly_verification_and_cli(self):
        with patch.object(p, "verify_existing_role") as rag, \
             patch.object(p, "validate_webui_app_credential", return_value=PASSWORD), \
             patch.object(p, "app_inventory", return_value=True), \
             patch.object(p, "verify_app_database", return_value=True), \
             patch.object(p, "create_app_database") as create:
            self.assertEqual(p.main(["--verify-application", ID, "--tika-id", TIKA]), 0)
            rag.assert_called_once_with(ID, webui_id=None, tika_id=TIKA)
            create.assert_not_called()
        with patch.object(p, "provision_application") as provision:
            self.assertEqual(p.main(["--provision-application", "--tika-id", TIKA]), 0)
            provision.assert_called_once_with(tika_id=TIKA)
        with patch.object(p, "provision_application") as provision:
            self.assertEqual(p.main(["--provision-application", "unexpected"]), 1)
            provision.assert_not_called()

if __name__ == "__main__":
    unittest.main()
