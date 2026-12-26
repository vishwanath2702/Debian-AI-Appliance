"""PostgreSQL-only startup tests; no Docker or live database required."""
import hashlib
import importlib.machinery
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(ROOT/path))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module

entry = load("pg_start_entry", "daia-openwebui-rag-entrypoint.py")
auth = load("pg_start_auth", "daia-openwebui-rag-authorize")
reg = load("pg_start_registration", "daia-openwebui-register-container")
ID = "a"*64
PEER = "b"*64
TIKA = "c"*64
APP = "application-password-12345678901234567890"
RAG = "vector-password-12345678901234567890"

class PostgreSQLStartupTests(unittest.TestCase):
    def test_app_url_and_override_group(self):
        with patch.object(entry.os, "environ", {"DATABASE_URL":"sqlite:///bad.db",
            "DATABASE_TYPE":"sqlite","DATABASE_USER":"wrong","DATABASE_PASSWORD":"wrong",
            "DATABASE_HOST":"wrong","DATABASE_PORT":"1","DATABASE_NAME":"wrong",
            "DATABASE_SCHEMA":"wrong","DATABASE_ENABLE_IAM_TOKEN_AUTH":"True",
            "WEBUI_NAME":"Keep"}):
            entry.configure_application_database("a:b@c")
            self.assertEqual(os.environ["DATABASE_URL"],
                "postgresql://daia_webui_app:a%3Ab%40c@daia-pgvector:5432/daia_webui")
            self.assertEqual(set(os.environ), {"DATABASE_URL","WEBUI_NAME"})

    def test_app_secret_validation_and_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/"password"
            path.write_text(APP)
            path.chmod(0o600)
            # Root ownership is simulated, real descriptor and mode checks remain.
            real_fstat=os.fstat
            def root_owned(fd):
                value=list(real_fstat(fd))
                value[4]=value[5]=0
                return os.stat_result(value)
            # os.stat_result reconstructed from tuple may omit ns timestamps;
            # the identity must remain stable across the two reads.
            with patch.object(entry.os,"fstat",side_effect=root_owned):
                self.assertEqual(entry.read_application_password(path),APP)
                path.chmod(0o644)
                with self.assertRaises(ValueError):
                    entry.read_application_password(path)
                path.chmod(0o600)
                link=Path(tmp)/"link"
                link.symlink_to(path)
                with self.assertRaises(OSError):
                    entry.read_application_password(link)

    def test_application_db_probe(self):
        driver=MagicMock()
        cursor=driver.connect.return_value.__enter__.return_value.cursor.return_value.__enter__.return_value
        cursor.fetchone.return_value=("daia_webui","daia_webui_app")
        with patch.dict(sys.modules, {"psycopg": driver}):
            # Probe only the mocked driver; no real database traffic.
            entry.verify_application_connection(APP)
            self.assertEqual(driver.connect.call_args.kwargs["password"],APP)
            self.assertEqual(driver.connect.call_args.kwargs["require_auth"],"scram-sha-256")
            cursor.fetchone.return_value=("daia_rag","daia_openwebui")
            with self.assertRaises(ValueError):
                entry.verify_application_connection(APP)

    def test_fail_closed_on_missing_wrong_or_unreachable_app_db(self):
        for password,error in [(APP,RuntimeError("private")),(RAG,None),(None,None)]:
            with self.subTest(password_present=password is not None), \
                 patch.object(entry.os, "environ", {}), \
                 patch.object(entry,"read_password",return_value=RAG), \
                 patch.object(entry,"read_application_password",
                              side_effect=FileNotFoundError() if password is None else None,
                              return_value=password), \
                 patch.object(entry,"verify_application_connection",side_effect=error), \
                 patch.object(entry.os,"execvp") as execute:
                self.assertEqual(entry.main(),1)
                execute.assert_not_called()

    def test_authorization_requires_both_proofs(self):
        def res(stdout="", rc=0):
            return SimpleNamespace(stdout=stdout,returncode=rc)
        for last, ok in [(res(),True),(res(rc=1),False),(res("unexpected"),False)]:
            with patch.object(auth.os,"geteuid",return_value=0), \
                 patch.object(auth,"checked_command",side_effect=[res(ID+"\n"),res(),res(),last]) as check:
                if ok:
                    self.assertTrue(auth.preflight(PEER,TIKA))
                else:
                    with self.assertRaises(auth.AuthorizationError):
                        auth.preflight(PEER,TIKA)
                self.assertEqual(check.call_args_list[2].args[0][1:],
                    ["--verify-only",ID,PEER,"--tika-id",TIKA])
                self.assertEqual(check.call_args_list[3].args[0][1:],
                    ["--verify-application",ID,PEER,"--tika-id",TIKA])

    def test_entrypoint_digest_and_command_bound(self):
        self.assertEqual(hashlib.sha256((ROOT/"daia-openwebui-rag-entrypoint.py").read_bytes()).hexdigest(),
                         reg.OPENWEBUI_ENTRYPOINT_SHA256)
        def result(text):
            return SimpleNamespace(stdout=text+"\n")
        for cmd,ok in [('["python3","/usr/local/bin/daia-openwebui-rag-entrypoint.py"]',True),
                       ('["bash","start.sh"]',False)]:
            with patch.object(reg.subprocess,"run",side_effect=[
                result("no-new-privileges:true|false"),result("daia-rag-internal"),result(cmd)]):
                if ok:
                    reg.inspect_container_security(ID)
                else:
                    with self.assertRaises(PermissionError):
                        reg.inspect_container_security(ID)

    def test_source_startup_order_and_mount(self):
        shell=(ROOT/"modules/openwebui.sh").read_text()
        self.assertLess(shell.index('"$provision_helper" "${provision_args[@]}"'),
                        shell.index('"$credential_helper" --application'))
        self.assertLess(shell.index('"$credential_helper" --application'),
                        shell.index('"$provision_helper" --provision-application'))
        self.assertIn("src=/var/lib/daia/pgvector/openwebui-app-password,"
            "dst=/run/secrets/daia-openwebui-app-password,readonly",shell)
        self.assertNotIn("--env DATABASE_URL=",shell)

if __name__ == "__main__":
    unittest.main()
