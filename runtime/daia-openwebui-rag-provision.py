#!/usr/bin/env python3
"""Fail-closed DAIA Open WebUI PostgreSQL provisioning boundary.

No database mutation is permitted until the offline image's
execution and credential-transport contracts are verified.
"""

import os
import re
import stat
import subprocess
import sys

STATE_DIRECTORY = "/var/lib/daia/pgvector"
SECRET_NAME = "openwebui-password"
AUTHORIZER = "/usr/libexec/daia-pgvector-authorize-start"


class ProvisioningError(Exception):
    pass


def validate_container_id(value):
    if not re.fullmatch(r"[0-9a-f]{64}", value):
        raise ProvisioningError("Invalid authorized container identity")
    return value


def authorize_container(runner=subprocess.run, webui_id=None, tika_id=None):
    command = [AUTHORIZER, "runtime"]
    if webui_id is not None:
        command.append(validate_container_id(webui_id))
    if tika_id is not None:
        command.extend(["--tika-id", validate_container_id(tika_id)])
    result = runner(
        command,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise ProvisioningError("PostgreSQL authorization failed")
    return validate_container_id(result.stdout.strip())


def validate_secret(directory_fd, *, secret_name=SECRET_NAME):
    if secret_name not in (SECRET_NAME, APP_SECRET_NAME):
        raise ProvisioningError("Unsupported credential name")
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
    fd = os.open(secret_name, flags, dir_fd=directory_fd)
    try:
        metadata = os.fstat(fd)
        if (
            not stat.S_ISREG(metadata.st_mode)
            or metadata.st_uid != 0
            or metadata.st_gid != 0
            or stat.S_IMODE(metadata.st_mode) != 0o600
            or metadata.st_nlink != 1
            or not 32 <= metadata.st_size <= 256
        ):
            raise ProvisioningError("Unsafe application credential")
        data = os.read(fd, 257)
        if len(data) != metadata.st_size:
            raise ProvisioningError("Application credential changed")
        if not re.fullmatch(rb"[A-Za-z0-9_-]+", data):
            raise ProvisioningError("Invalid application credential format")
        after = os.fstat(fd)
        if (metadata.st_dev, metadata.st_ino, metadata.st_size,
            metadata.st_mtime_ns, metadata.st_ctime_ns) != (
            after.st_dev, after.st_ino, after.st_size,
            after.st_mtime_ns, after.st_ctime_ns):
            raise ProvisioningError("Application credential changed")
        return data
    finally:
        os.close(fd)


def open_state_directory():
    """Open root-owned state by directory descriptors, rejecting symlinks."""
    if STATE_DIRECTORY != "/var/lib/daia/pgvector":
        raise ProvisioningError("Unexpected credential state directory")

    flags = (
        os.O_RDONLY | os.O_DIRECTORY |
        os.O_NOFOLLOW | os.O_CLOEXEC
    )
    fd = os.open("/", flags)
    try:
        for component in ("var", "lib", "daia", "pgvector"):
            metadata = os.fstat(fd)
            if (
                not stat.S_ISDIR(metadata.st_mode)
                or metadata.st_uid != 0
                or metadata.st_gid != 0
                or metadata.st_mode & 0o022
            ):
                raise ProvisioningError(
                    "Untrusted credential directory ancestor"
                )

            next_fd = os.open(component, flags, dir_fd=fd)
            os.close(fd)
            fd = next_fd

        metadata = os.fstat(fd)
        if (
            not stat.S_ISDIR(metadata.st_mode)
            or metadata.st_uid != 0
            or metadata.st_gid != 0
            or metadata.st_mode & 0o077
        ):
            raise ProvisioningError("Unsafe credential state directory")
        return fd
    except BaseException:
        os.close(fd)
        raise


def validate_application_credential():
    """Return verified secret bytes without loading external Python code."""
    fd = open_state_directory()
    try:
        return validate_secret(fd)
    finally:
        os.close(fd)


def verify_postgres_ready(container_id, runner=subprocess.run):
    """Check readiness using only the authorized immutable container ID."""
    validate_container_id(container_id)
    result = runner(
        [
            "docker", "exec", container_id,
            "pg_isready",
            "-h", "/var/run/postgresql",
            "-U", "daia_rag",
            "-d", "daia_rag",
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise ProvisioningError("PostgreSQL is not ready")
    return True


from hashlib import sha256

ROLE_SQL_SHA256 = "03a30f4cb76f3def015f38de5e11550bb70f69e452fa1e069f861e2e80afd644"
ROLE_SQL_STATEMENTS = ('\\set ON_ERROR_STOP on', '\\set ECHO none', '\\set QUIET on', 'BEGIN;', "DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'daia_openwebui') THEN RAISE EXCEPTION 'DAIA Open WebUI role already exists'; END IF; END $$;", "SELECT format('CREATE ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION PASSWORD %L', 'daia_openwebui', :'app_password') \\gexec", 'GRANT CONNECT ON DATABASE daia_rag TO daia_openwebui;', 'CREATE SCHEMA daia_openwebui AUTHORIZATION daia_openwebui;', 'ALTER ROLE daia_openwebui IN DATABASE daia_rag SET search_path = daia_openwebui, public;', 'COMMIT;')

PGVECTOR_CONNINFO = (
    "host=127.0.0.1 port=5432 dbname=daia_rag user=daia_rag "
    "passfile=/run/secrets/daia-pgvector-pgpass "
    "require_auth=scram-sha-256"
)


def execute_role_sql(container_id, password, statements,
                     runner=subprocess.run):
    """Execute a validated role contract through authenticated psql stdin.

    This function does not authorize its own invocation. The caller must
    first verify the immutable PostgreSQL identity, the secret, and the
    trusted role contract. No credential is passed through argv or env.
    """
    validate_container_id(container_id)

    if (
        not isinstance(password, bytes)
        or not re.fullmatch(rb"[A-Za-z0-9_-]{32,256}", password)
    ):
        raise ProvisioningError("Invalid role credential")

    if (
        not isinstance(statements, tuple)
        or len(statements) < 7
        or statements[:4] != (
            r"\set ON_ERROR_STOP on",
            r"\set ECHO none",
            r"\set QUIET on",
            "BEGIN;",
        )
        or statements[-1] != "COMMIT;"
        or not all(isinstance(line, str) for line in statements)
    ):
        raise ProvisioningError("Invalid role SQL contract")

    actual_digest = sha256(
        "\n".join(statements).encode("utf-8")
    ).hexdigest()
    if actual_digest != ROLE_SQL_SHA256:
        raise ProvisioningError("Unapproved role SQL contract")

    script = (
        "\\set QUIET on\n"
        "\\set ECHO none\n"
        "\\set ON_ERROR_STOP on\n"
        "\\set app_password "
        + password.decode("ascii")
        + "\n"
        + "\n".join(statements)
        + "\n"
    )

    command = [
        "docker", "exec", "-i", container_id,
        "psql", "-X", "-w", "-v", "ON_ERROR_STOP=1",
        "-d", PGVECTOR_CONNINFO,
    ]

    try:
        result = runner(
            command,
            input=script,
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise ProvisioningError(
            "PostgreSQL role execution unavailable"
        ) from None

    if result.returncode != 0:
        # Never surface psql output: it may contain credential material.
        raise ProvisioningError("PostgreSQL role execution failed")

    return True


ROLE_VERIFY_SQL = """
SELECT CASE WHEN
    EXISTS (
        SELECT 1 FROM pg_roles
        WHERE rolname = 'daia_openwebui'
          AND rolcanlogin
          AND NOT rolsuper
          AND NOT rolcreatedb
          AND NOT rolcreaterole
          AND NOT rolreplication
          AND NOT rolbypassrls
    )
    AND EXISTS (
        SELECT 1
        FROM pg_namespace n
        JOIN pg_roles r ON r.oid = n.nspowner
        WHERE n.nspname = 'daia_openwebui'
          AND r.rolname = 'daia_openwebui'
    )
    AND EXISTS (
        SELECT 1
        FROM pg_db_role_setting s
        JOIN pg_roles r ON r.oid = s.setrole
        JOIN pg_database d ON d.oid = s.setdatabase
        WHERE r.rolname = 'daia_openwebui'
          AND d.datname = 'daia_rag'
          AND 'search_path=daia_openwebui, public' =
              ANY(s.setconfig)
    )
    AND has_database_privilege(
        'daia_openwebui', 'daia_rag', 'CONNECT'
    )
    AND NOT has_schema_privilege(
        'daia_openwebui', 'public', 'CREATE'
    )
THEN 'ok' ELSE 'fail' END;
"""


def verify_role_state(container_id, runner=subprocess.run):
    """Read-only verification of the dedicated database role."""
    validate_container_id(container_id)

    command = [
        "docker", "exec", container_id,
        "psql", "-X", "-w", "-A", "-t",
        "-v", "ON_ERROR_STOP=1",
        "-d", PGVECTOR_CONNINFO,
        "-c", ROLE_VERIFY_SQL,
    ]

    try:
        result = runner(
            command,
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired):
        raise ProvisioningError(
            "PostgreSQL role verification unavailable"
        ) from None

    if result.returncode != 0 or result.stdout != "ok\n":
        raise ProvisioningError(
            "PostgreSQL application role contract mismatch"
        )

    return True



def read_role_verifier(container_id, runner=subprocess.run):
    """Read the existing role verifier from authorized PostgreSQL."""
    validate_container_id(container_id)

    sql = (
        "SELECT rolpassword FROM pg_authid "
        "WHERE rolname = 'daia_openwebui';"
    )
    command = [
        "docker", "exec", container_id,
        "psql", "-X", "-w", "-q", "-A", "-t",
        "-v", "ON_ERROR_STOP=1",
        "-d", PGVECTOR_CONNINFO,
        "-c", sql,
    ]

    try:
        result = runner(
            command,
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise ProvisioningError(
            "PostgreSQL role lookup unavailable"
        ) from error

    if result.returncode != 0 or not isinstance(result.stdout, str):
        raise ProvisioningError("PostgreSQL role lookup failed")

    output = result.stdout
    if output == "":
        return None

    if (
        len(output) > 512
        or not output.endswith("\n")
        or output.count("\n") != 1
    ):
        raise ProvisioningError("Invalid PostgreSQL role lookup result")

    return output[:-1]


def verify_role_password(password, verifier):
    """Verify stored credential against PostgreSQL SCRAM-SHA-256."""
    import base64
    import binascii
    import hashlib
    import hmac

    if (
        not isinstance(password, bytes)
        or re.fullmatch(rb"[A-Za-z0-9_-]{32,256}", password) is None
        or not isinstance(verifier, str)
    ):
        raise ProvisioningError("Invalid role credential proof")

    match = re.fullmatch(
        r"SCRAM-SHA-256\$([0-9]{4,7}):"
        r"([A-Za-z0-9+/]+={0,2})\$"
        r"([A-Za-z0-9+/]+={0,2}):"
        r"([A-Za-z0-9+/]+={0,2})",
        verifier,
    )
    if match is None:
        raise ProvisioningError("Unsupported PostgreSQL role verifier")

    iterations = int(match.group(1))
    if not 4096 <= iterations <= 1000000:
        raise ProvisioningError("Invalid SCRAM iteration count")

    try:
        def decode(value):
            return base64.b64decode(
                value + "=" * (-len(value) % 4),
                validate=True,
            )

        salt = decode(match.group(2))
        expected_stored = decode(match.group(3))
        expected_server = decode(match.group(4))
    except (ValueError, binascii.Error) as error:
        raise ProvisioningError("Malformed SCRAM verifier") from error

    if (
        not 8 <= len(salt) <= 64
        or len(expected_stored) != 32
        or len(expected_server) != 32
    ):
        raise ProvisioningError("Invalid SCRAM verifier dimensions")

    salted = hashlib.pbkdf2_hmac(
        "sha256", password, salt, iterations
    )
    client_key = hmac.new(
        salted, b"Client Key", hashlib.sha256
    ).digest()
    stored_key = hashlib.sha256(client_key).digest()
    server_key = hmac.new(
        salted, b"Server Key", hashlib.sha256
    ).digest()

    if not (
        hmac.compare_digest(stored_key, expected_stored)
        and hmac.compare_digest(server_key, expected_server)
    ):
        raise ProvisioningError(
            "Existing PostgreSQL role credential mismatch"
        )

    return True


def provision(tika_id=None):
    if os.geteuid() != 0:
        raise ProvisioningError("Root privileges required")

    if tika_id is None:
        container_id = authorize_container()
    else:
        container_id = authorize_container(
            tika_id=validate_container_id(tika_id)
        )
    password = validate_application_credential()
    verify_postgres_ready(container_id)

    existing_verifier = read_role_verifier(container_id)

    if existing_verifier is not None:
        # Existing roles require credential and privilege verification.
        verify_role_password(password, existing_verifier)
        verify_role_state(container_id)
        return True

    execute_role_sql(
        container_id, password, ROLE_SQL_STATEMENTS
    )
    verify_role_state(container_id)

    created_verifier = read_role_verifier(container_id)
    verify_role_password(password, created_verifier)
    return True



def verify_existing_role(expected_container_id, webui_id=None, tika_id=None):
    """Read-only proof for one authorized PostgreSQL container.

    Never creates roles, changes credentials, or adopts an unverified
    database identity.
    """
    if os.geteuid() != 0:
        raise ProvisioningError("Root privileges required")

    validate_container_id(expected_container_id)
    if webui_id is not None:
        webui_id = validate_container_id(webui_id)
    if tika_id is not None:
        tika_id = validate_container_id(tika_id)

    if tika_id is not None:
        container_id = authorize_container(
            webui_id=webui_id, tika_id=tika_id
        )
    elif webui_id is not None:
        container_id = authorize_container(webui_id=webui_id)
    else:
        container_id = authorize_container()

    if container_id != expected_container_id:
        raise ProvisioningError(
            "PostgreSQL container identity changed"
        )

    password = validate_application_credential()
    verify_postgres_ready(container_id)

    verifier = read_role_verifier(container_id)
    if verifier is None:
        raise ProvisioningError(
            "Open WebUI database role is missing"
        )

    verify_role_password(password, verifier)
    verify_role_state(container_id)
    return True


# Step 0047B: independent Open WebUI application database.
APP_SECRET_NAME = "openwebui-app-password"

APP_INVENTORY_SQL = """
SELECT (EXISTS (SELECT FROM pg_roles WHERE rolname='daia_webui_app'))::int
       || '|' ||
       (EXISTS (SELECT FROM pg_database WHERE datname='daia_webui'))::int;
"""

# The cluster is dedicated to Loom. Refuse an unexpected database on fresh
# provisioning instead of altering its ACL. The original RAG role must have
# an explicit CONNECT grant before PUBLIC is restricted.
APP_CREATE_SQL = r"""
DO $$
BEGIN
    IF EXISTS (SELECT FROM pg_roles WHERE rolname='daia_webui_app')
       OR EXISTS (SELECT FROM pg_database WHERE datname='daia_webui')
       OR EXISTS (SELECT FROM pg_database WHERE datname NOT IN
           ('daia_rag','postgres','template0','template1'))
       OR NOT EXISTS (
           SELECT FROM pg_database d, LATERAL
               aclexplode(coalesce(d.datacl, acldefault('d',d.datdba))) a
           JOIN pg_roles r ON r.oid=a.grantee
           WHERE d.datname='daia_rag' AND r.rolname='daia_openwebui'
             AND a.privilege_type='CONNECT')
    THEN RAISE EXCEPTION 'Application database precondition failed';
    END IF;
END $$;
CREATE ROLE daia_webui_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE
    NOINHERIT NOREPLICATION NOBYPASSRLS PASSWORD :'app_verifier';
CREATE DATABASE daia_webui OWNER daia_webui_app TEMPLATE template0
    ALLOW_CONNECTIONS false;
BEGIN;
REVOKE ALL ON DATABASE daia_webui FROM PUBLIC;
REVOKE CONNECT ON DATABASE daia_rag, postgres, template1 FROM PUBLIC;
ALTER ROLE daia_webui_app IN DATABASE daia_webui SET search_path = public;
ALTER DATABASE daia_webui ALLOW_CONNECTIONS true;
ALTER ROLE daia_webui_app LOGIN;
COMMIT;
"""

APP_VERIFY_SQL = """
SELECT CASE WHEN
    EXISTS (SELECT FROM pg_roles r WHERE r.rolname='daia_webui_app'
      AND r.rolcanlogin AND NOT r.rolsuper AND NOT r.rolcreatedb
      AND NOT r.rolcreaterole AND NOT r.rolinherit
      AND NOT r.rolreplication AND NOT r.rolbypassrls
      AND NOT EXISTS (SELECT FROM pg_auth_members m
                      WHERE m.member=r.oid OR m.roleid=r.oid))
    AND EXISTS (SELECT FROM pg_database d JOIN pg_roles r ON r.oid=d.datdba
      WHERE d.datname='daia_webui' AND r.rolname='daia_webui_app'
        AND d.datallowconn AND NOT d.datistemplate
        AND NOT EXISTS (SELECT FROM
            aclexplode(coalesce(d.datacl, acldefault('d',d.datdba))) a
            WHERE a.grantee=0))
    AND has_database_privilege('daia_webui_app','daia_webui','CONNECT')
    AND NOT has_database_privilege('daia_openwebui','daia_webui','CONNECT')
    AND has_database_privilege('daia_openwebui','daia_rag','CONNECT')
    AND NOT EXISTS (SELECT FROM pg_database
        WHERE datname <> 'daia_webui' AND datallowconn
          AND has_database_privilege('daia_webui_app',oid,'CONNECT'))
    AND EXISTS (SELECT FROM pg_db_role_setting s
      JOIN pg_roles r ON r.oid=s.setrole
      JOIN pg_database d ON d.oid=s.setdatabase
      WHERE r.rolname='daia_webui_app' AND d.datname='daia_webui'
        AND 'search_path=public'=ANY(s.setconfig))
THEN 'ok' ELSE 'fail' END;
"""

APP_SESSION_SQL = """
SELECT CASE WHEN current_database()='daia_webui'
    AND current_user='daia_webui_app'
    AND current_schema()='public'
    AND has_schema_privilege(current_user,'public','USAGE')
    AND has_schema_privilege(current_user,'public','CREATE')
THEN 'ok' ELSE 'fail' END;
"""


def app_psql(container_id, script, runner=subprocess.run):
    """Use only the authorized immutable ID and authenticated admin passfile."""
    validate_container_id(container_id)
    try:
        result = runner(
            ["docker", "exec", "-i", container_id, "psql", "-X", "-w",
             "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-d",
             PGVECTOR_CONNINFO],
            input=script, capture_output=True, text=True, check=False,
            timeout=90,
        )
    except (OSError, subprocess.TimeoutExpired):
        raise ProvisioningError("Application PostgreSQL execution unavailable") from None
    if result.returncode != 0 or not isinstance(result.stdout, str):
        # psql may echo sensitive input on failure; never relay it.
        raise ProvisioningError("Application PostgreSQL execution failed")
    return result.stdout


def validate_webui_app_credential():
    fd = open_state_directory()
    try:
        password = validate_secret(fd, secret_name=APP_SECRET_NAME)
        rag_password = validate_secret(fd)
        if password == rag_password:
            raise ProvisioningError("Application and RAG credentials must differ")
        return password
    finally:
        os.close(fd)


def app_scram_verifier(password):
    """Generate the PostgreSQL SCRAM verifier without sending plaintext SQL."""
    import base64
    import hashlib
    import hmac
    import secrets

    if not isinstance(password, bytes) or not re.fullmatch(
        rb"[A-Za-z0-9_-]{32,256}", password
    ):
        raise ProvisioningError("Invalid application password")
    salt = secrets.token_bytes(24)
    salted = hashlib.pbkdf2_hmac("sha256", password, salt, 4096)
    client_key = hmac.new(salted, b"Client Key", hashlib.sha256).digest()
    stored_key = hashlib.sha256(client_key).digest()
    server_key = hmac.new(salted, b"Server Key", hashlib.sha256).digest()

    def b64(value):
        return base64.b64encode(value).decode("ascii")

    return ("SCRAM-SHA-256$4096:" + b64(salt) + "$"
            + b64(stored_key) + ":" + b64(server_key))


def app_inventory(container_id, runner=subprocess.run):
    output = app_psql(container_id, APP_INVENTORY_SQL, runner)
    if output == "0|0\n":
        return False
    if output == "1|1\n":
        return True
    raise ProvisioningError("Partial or ambiguous application database state")


def create_app_database(container_id, password, runner=subprocess.run):
    # Hold a session-level lock across CREATE DATABASE (which cannot run in
    # a transaction). The SQL rechecks fresh state under this lock.
    verifier = app_scram_verifier(password)
    script = (
        "\\set ECHO none\n\\set app_verifier " + verifier + "\n"
        "SELECT pg_advisory_lock(48470047);\n" + APP_CREATE_SQL
    )
    app_psql(container_id, script, runner)
    return True


def verify_app_database(container_id, password, runner=subprocess.run):
    if app_psql(container_id, APP_VERIFY_SQL, runner) != "ok\n":
        raise ProvisioningError("Application role or database ACL mismatch")
    verifier = app_psql(
        container_id,
        "SELECT rolpassword FROM pg_authid WHERE rolname='daia_webui_app';",
        runner,
    )
    if len(verifier) > 512 or verifier.count("\n") != 1 or not verifier.endswith("\n"):
        raise ProvisioningError("Invalid application password verifier")
    verify_role_password(password, verifier[:-1])
    # Real SCRAM login as the application role. Password is used solely by
    # psql's client-side meta-command (stdin), not argv/env or server SQL.
    if not isinstance(password, bytes) or not re.fullmatch(
        rb"[A-Za-z0-9_-]{32,256}", password
    ):
        raise ProvisioningError("Invalid application password")
    script = (
        "\\set ECHO none\n"
        '\\connect -reuse-previous=off "host=127.0.0.1 port=5432 dbname=daia_webui '
        "user=daia_webui_app require_auth=scram-sha-256 password="
        + password.decode("ascii") + '"\n' + APP_SESSION_SQL
    )
    if app_psql(container_id, script, runner) != "ok\n":
        raise ProvisioningError("Application database login or schema mismatch")
    return True


def provision_application(tika_id=None):
    if os.geteuid() != 0:
        raise ProvisioningError("Root privileges required")
    container_id = authorize_container(tika_id=tika_id)
    verify_existing_role(container_id, tika_id=tika_id)
    password = validate_webui_app_credential()
    if not app_inventory(container_id):
        # Authorization has already succeeded; no SQLite import, DROP or
        # credential rotation is allowed on this fresh-install path.
        create_app_database(container_id, password)
    verify_app_database(container_id, password)
    verify_existing_role(container_id, tika_id=tika_id)
    return True


def verify_existing_application(expected_container_id, webui_id=None, tika_id=None):
    # Existing RAG verification also validates the immutable identity and
    # refuses non-root callers. This entry point performs no database writes.
    verify_existing_role(expected_container_id, webui_id=webui_id, tika_id=tika_id)
    password = validate_webui_app_credential()
    if not app_inventory(expected_container_id):
        raise ProvisioningError("Application database is absent")
    return verify_app_database(expected_container_id, password)


def application_cli(argv):
    """Separate command namespace; original RAG CLI stays unchanged."""
    args = list(argv[1:])
    tika_id = None
    if len(args) >= 2 and args[-2] == "--tika-id":
        tika_id = validate_container_id(args.pop())
        args.pop()
    if argv[0] == "--provision-application" and not args:
        return provision_application(tika_id=tika_id)
    if argv[0] == "--verify-application" and len(args) in (1, 2):
        ids = [validate_container_id(value) for value in args]
        return verify_existing_application(
            ids[0], webui_id=ids[1] if len(ids) == 2 else None, tika_id=tika_id
        )
    raise ProvisioningError("Unexpected application provisioning arguments")


def main(argv=None):
    if argv is None:
        argv = sys.argv[1:]

    try:
        if argv and argv[0] in ("--provision-application", "--verify-application"):
            application_cli(argv)
        elif argv == []:
            provision()
        elif len(argv) == 2 and argv[0] == "--tika-id":
            provision(tika_id=validate_container_id(argv[1]))
        elif len(argv) == 2 and argv[0] == "--verify-only":
            verify_existing_role(argv[1])
        elif len(argv) == 3 and argv[0] == "--verify-only":
            verify_existing_role(argv[1], validate_container_id(argv[2]))
        elif (
            len(argv) == 4
            and argv[0] == "--verify-only"
            and argv[2] == "--tika-id"
        ):
            verify_existing_role(
                argv[1], tika_id=validate_container_id(argv[3])
            )
        elif (
            len(argv) == 5
            and argv[0] == "--verify-only"
            and argv[3] == "--tika-id"
        ):
            verify_existing_role(
                argv[1],
                validate_container_id(argv[2]),
                tika_id=validate_container_id(argv[4]),
            )
        else:
            raise ProvisioningError(
                "Unexpected RAG provisioning arguments"
            )
    except (ProvisioningError, OSError) as exc:
        print(
            "DAIA RAG provisioning blocked: " + str(exc),
            file=sys.stderr,
        )
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
