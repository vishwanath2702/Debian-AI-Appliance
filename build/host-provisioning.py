#!/usr/bin/env python3
"""Controlled host provisioning transaction controller.

Privileged execution uses the system APT executable.
Repository Python code remains unprivileged.
"""

import importlib.util
import os
import json
from pathlib import Path
import re
import subprocess
import sys


BUILD = Path(__file__).resolve().parent


def load_module(name, filename):
    spec = importlib.util.spec_from_file_location(
        name,
        BUILD / filename,
    )

    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)

    return module


RESOLVER = load_module(
    "loom_host_dependency_resolver",
    "resolve-host-dependencies.py",
)

APPROVAL = load_module(
    "loom_host_transaction_approval",
    "transaction-approval.py",
)


INSTALL_PATTERN = re.compile(
    r"^Inst\s+(\S+)"
    r"(?:\s+\[([^\]]+)\])?"
    r"\s+\((\S+)(?:\s+.*)?\)(?:\s+\[\])?\s*$"
)


def compare_versions(left, operator, right):
    result = subprocess.run(
        [
            "/usr/bin/dpkg",
            "--compare-versions",
            left,
            operator,
            right,
        ],
        capture_output=True,
        timeout=10,
        check=False,
    )

    if result.returncode not in (0, 1):
        raise ValueError("Debian version comparison failed")

    return result.returncode == 0


def parse_transaction(output):
    packages = []

    for line in output.splitlines():
        if line.startswith(("Remv ", "Purg ")):
            raise ValueError("Package removal prohibited")

        if not line.startswith("Inst "):
            continue

        match = INSTALL_PATTERN.fullmatch(line)

        if not match:
            raise ValueError(
                f"Unrecognized APT transaction line: {line}"
            )

        package, old, new = match.groups()

        action = "upgrade" if old is not None else "install"

        packages.append({
            "package": package,
            "action": action,
            "installed_version": old,
            "candidate_version": new,
        })

    plan = {
        "packages": sorted(
            packages,
            key=lambda item: item["package"],
        )
    }

    APPROVAL.validate_package_plan(plan)

    for item in plan["packages"]:
        if item["action"] == "upgrade":
            if not compare_versions(
                item["candidate_version"],
                "gt",
                item["installed_version"],
            ):
                raise ValueError(
                    "Package downgrade or unchanged version "
                    f"prohibited: {item['package']}"
                )

    return plan


def exact_package_arguments(plan):
    APPROVAL.validate_package_plan(plan)

    arguments = []

    for item in plan["packages"]:
        if item["action"] == "upgrade":
            if not compare_versions(
                item["candidate_version"],
                "gt",
                item["installed_version"],
            ):
                raise ValueError("Package downgrade prohibited")

        arguments.append(
            item["package"] + "=" + item["candidate_version"]
        )

    return arguments


def requirements_satisfied(state):
    return (
        not state["missing_packages"]
        and not state["rust_provisioning_required"]
    )


def execute_provisioning(
    inspect,
    simulate,
    install,
    request_approval=APPROVAL.request_approval,
):
    """Execute the controller using injected backend functions.

    inspect(): returns current dependency state.
    simulate(arguments): returns APT simulation output.
    install(arguments): executes the approved exact transaction.

    No backend may be invoked with installation privileges
    before approval and transaction revalidation.
    """

    state = inspect()

    if requirements_satisfied(state):
        return "SATISFIED"

    requested = list(state["missing_packages"])

    if state["rust_provisioning_required"]:
        requested.extend([
            "rustc/trixie-backports",
            "cargo/trixie-backports",
        ])

    requested = sorted(set(requested))

    initial_plan = parse_transaction(
        simulate(requested)
    )

    exact = exact_package_arguments(initial_plan)

    exact_plan = parse_transaction(
        simulate(exact)
    )

    if initial_plan != exact_plan:
        raise ValueError(
            "Exact-version simulation changed the transaction"
        )

    approval = request_approval(
        "package-installation",
        exact_plan,
    )

    if not APPROVAL.verify_approval(
        approval,
        "package-installation",
        exact_plan,
    ):
        return "DENIED"

    if inspect() != state:
        raise ValueError(
            "Host dependency state changed after approval"
        )

    revalidated = parse_transaction(
        simulate(exact)
    )

    if not APPROVAL.verify_approval(
        approval,
        "package-installation",
        revalidated,
    ):
        raise ValueError(
            "Transaction changed after approval"
        )

    install(exact)

    final_state = inspect()

    if not requirements_satisfied(final_state):
        raise RuntimeError(
            "Post-installation dependency verification failed"
        )

    return "PROVISIONED"


def inspect_real_host():
    policy = json.loads(
        (BUILD / "host-dependencies.json").read_text()
    )

    RESOLVER.validate_policy(policy)
    RESOLVER.verify_host(policy)

    return RESOLVER.resolve(policy)



APT_OPTIONS = (
    "--no-remove",
    "--no-install-recommends",
    "-o", "APT::Install-Suggests=false",
    "-o", "APT::Get::AllowUnauthenticated=false",
    "-o", "APT::Get::AllowDowngrades=false",
    "-o", "APT::Get::AllowChangeHeldPackages=false",
    "-o", "APT::Get::AutomaticRemove=false",
    "-o", "Acquire::AllowInsecureRepositories=false",
    "-o", "Acquire::AllowDowngradeToInsecureRepositories=false",
    "-o", "Acquire::Check-Valid-Until=true",
    "-o", "Acquire::Check-Date=true",
    "-o", "Acquire::https::Verify-Peer=true",
    "-o", "Acquire::https::Verify-Host=true",
)

SAFE_ENV = {
    "PATH": "/usr/sbin:/usr/bin:/sbin:/bin",
    "LC_ALL": "C",
    "TERM": os.environ.get("TERM", "dumb"),
}


def held_packages():
    result = subprocess.run(
        ["/usr/bin/apt-mark", "showhold"],
        env=SAFE_ENV,
        text=True,
        capture_output=True,
        check=True,
        timeout=60,
    )

    return set(result.stdout.splitlines())


def reject_held(plan, held):
    held_names = {
        name.partition(":")[0] for name in held
    }

    for item in plan["packages"]:
        if item["package"].partition(":")[0] in held_names:
            raise ValueError(
                "Held package modification prohibited: "
                + item["package"]
            )


def verify_installed(arguments):
    for argument in arguments:
        name, separator, version = argument.partition("=")

        if not separator or not version:
            raise ValueError("Exact package version required")

        result = subprocess.run(
            [
                "/usr/bin/dpkg-query",
                "-W",
                "-f=${Status}\t${Version}",
                name,
            ],
            env=SAFE_ENV,
            capture_output=True,
            text=True,
            check=True,
            timeout=30,
        )

        expected = "install ok installed\t" + version

        if result.stdout.strip() != expected:
            raise RuntimeError(
                "Installed package verification failed: "
                + name
            )



NATIVE = load_module(
    "loom_native_apt_planner",
    "native-apt-planner.py",
)


def validate_repository_origins(plan, cache):
    APPROVAL.validate_package_plan(plan)

    for item in plan["packages"]:
        name = item["package"]
        version = item["candidate_version"]

        package = cache[name]

        matches = [
            candidate
            for candidate in package.versions
            if candidate.version == version
        ]

        if len(matches) != 1:
            raise ValueError(
                "Exact repository version unavailable: "
                + name
            )

        candidate = NATIVE.validate_candidate(matches[0])

        for origin in candidate.origins:
            if origin.archive == "now":
                continue

            if origin.site not in {
                "deb.debian.org",
                "security.debian.org",
            }:
                raise ValueError(
                    "Unapproved repository host: "
                    + str(origin.site)
                )

            if origin.codename not in {
                "trixie",
                "trixie-updates",
                "trixie-security",
                "trixie-backports",
            }:
                raise ValueError(
                    "Unapproved Debian release: "
                    + str(origin.codename)
                )

        print(
            f"REPOSITORY_ORIGIN_VERIFIED={name}={version}",
            flush=True,
        )



def validate_source_text(content):
    forbidden_fields = {
        "trusted",
        "allow-insecure",
        "allow-weak",
        "allow-downgrade-to-insecure",
    }

    verification_fields = {
        "check-valid-until",
        "check-date",
    }

    true_values = {"yes", "true", "1"}
    false_values = {"no", "false", "0"}

    for line in content.splitlines():
        line = line.strip()

        if not line or line.startswith("#"):
            continue

        # Deb822 source fields.
        if ":" in line:
            key, value = line.split(":", 1)
            key = key.strip().lower()
            value = value.strip().lower()

            if (
                key in forbidden_fields
                and value not in false_values
            ):
                raise ValueError(
                    "Unsafe APT source override: " + key
                )

            if (
                key in verification_fields
                and value not in true_values
            ):
                raise ValueError(
                    "APT verification disabled: " + key
                )

        # Traditional one-line source options.
        if re.match(r"^deb(?:-src)?\s", line):
            match = re.match(
                r"^deb(?:-src)?\s+\[([^\]]*)\]",
                line,
            )

            if match:
                for option in match.group(1).split():
                    key, separator, value = option.partition("=")

                    key = key.lower()
                    value = value.lower()

                    if (
                        key in forbidden_fields
                        and value not in false_values
                    ):
                        raise ValueError(
                            "Unsafe APT source option: " + key
                        )

                    if (
                        key in verification_fields
                        and value not in true_values
                    ):
                        raise ValueError(
                            "APT verification disabled: " + key
                        )


def validate_system_sources():
    directory = Path("/etc/apt/sources.list.d")

    paths = [Path("/etc/apt/sources.list")]

    paths.extend(sorted(directory.glob("*.list")))
    paths.extend(sorted(directory.glob("*.sources")))

    for path in paths:
        if path.is_symlink():
            raise ValueError(
                "APT source symlink requires review: "
                + str(path)
            )

        if not path.exists():
            continue

        info = path.stat()

        if (
            not path.is_file()
            or info.st_uid != 0
            or info.st_mode & 0o022
        ):
            raise ValueError(
                "Unsafe APT source ownership or permissions: "
                + str(path)
            )

        validate_source_text(path.read_text())

    print("APT_SOURCE_OVERRIDE_CHECK=PASS")



def validate_native_transaction(plan):
    validate_system_sources()
    cache, compare = NATIVE.open_cache()

    try:
        validate_repository_origins(plan, cache)
    finally:
        cache.clear()


def native_bindings_available():
    try:
        import apt
        import apt_pkg
    except ImportError:
        return False

    return True


def require_native_bindings():
    if not native_bindings_available():
        raise RuntimeError(
            "Native APT bindings are unavailable. "
            "Secure bootstrap is required before provisioning."
        )


def simulate_real(arguments):
    result = subprocess.run(
        [
            "/usr/bin/apt-get",
            "-s",
            *APT_OPTIONS,
            "install",
            *arguments,
        ],
        env=SAFE_ENV,
        capture_output=True,
        text=True,
        check=True,
        timeout=180,
    )

    plan = parse_transaction(result.stdout)

    reject_held(plan, held_packages())
    validate_native_transaction(plan)

    print(result.stdout, flush=True)

    return result.stdout




def verify_preinstall_boundary():
    validate_system_sources()

    result = subprocess.run(
        ["/usr/bin/dpkg", "--audit"],
        env=SAFE_ENV,
        capture_output=True,
        text=True,
        check=True,
        timeout=60,
    )

    if result.stdout.strip() or result.stderr.strip():
        raise RuntimeError(
            "Package database requires review before installation"
        )

    print("PREINSTALL_BOUNDARY=PASS", flush=True)


def install_real(arguments):
    if os.geteuid() == 0:
        raise RuntimeError(
            "Loom provisioning must run unprivileged"
        )

    if not sys.stdin.isatty():
        raise RuntimeError(
            "Package installation requires an interactive terminal"
        )

    if not arguments or any(
        not re.fullmatch(
            r"[a-z0-9][a-z0-9+.-]*(?::[a-z0-9-]+)?"
            r"=[A-Za-z0-9.+:~_-]+",
            argument,
        )
        for argument in arguments
    ):
        raise ValueError("Invalid exact package arguments")

    verify_preinstall_boundary()
    print(
        "APT will display its final installation transaction.",
        flush=True,
    )

    subprocess.run(
        [
            "/usr/bin/sudo",
            "--",
            "/usr/bin/apt-get",
            *APT_OPTIONS,
            "-o", "APT::Get::Assume-Yes=false",
            "-o", "APT::Get::Assume-No=false",
            "-o", "APT::Get::Trivial-Only=false",
            "install",
            *arguments,
        ],
        env=SAFE_ENV,
        check=True,
    )

    verify_installed(arguments)

    audit = subprocess.check_output(
        ["/usr/bin/dpkg", "--audit"],
        env=SAFE_ENV,
        text=True,
        timeout=60,
    )

    if audit.strip():
        raise RuntimeError(
            "Package database audit failed: " + audit
        )

    print("EXACT_PACKAGE_VERIFICATION=PASS")



BACKPORTS_PATH = Path(
    "/etc/apt/sources.list.d/loom-backports.sources"
)

BACKPORTS_CONTENT = (
    "Types: deb\n"
    "URIs: https://deb.debian.org/debian\n"
    "Suites: trixie-backports\n"
    "Components: main\n"
    "Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg\n"
)

REFRESH_OPTIONS = (
    "-o", "APT::Get::AllowUnauthenticated=false",
    "-o", "Acquire::AllowInsecureRepositories=false",
    "-o", "Acquire::AllowDowngradeToInsecureRepositories=false",
    "-o", "Acquire::Check-Valid-Until=true",
    "-o", "Acquire::Check-Date=true",
    "-o", "Acquire::https::Verify-Peer=true",
    "-o", "Acquire::https::Verify-Host=true",
    "-o", "APT::Update::Error-Mode=any",
)


def confirm_operation(operation, plan):
    approval = APPROVAL.request_approval(operation, plan)

    if not APPROVAL.verify_approval(
        approval, operation, plan
    ):
        raise RuntimeError(
            "Operation declined: " + operation
        )


def refresh_indexes():
    plan = {
        "operation": "refresh Debian package indexes",
        "install_packages": False,
    }

    confirm_operation("apt-index-refresh", plan)

    subprocess.run(
        [
            "/usr/bin/sudo", "--",
            "/usr/bin/apt-get",
            *REFRESH_OPTIONS,
            "update",
        ],
        env=SAFE_ENV,
        check=True,
    )

    print("APT_INDEX_REFRESH=PASS", flush=True)


def backports_candidate_available():
    for package in ("rustc", "cargo"):
        result = subprocess.run(
            ["/usr/bin/apt-cache", "policy", package],
            env=SAFE_ENV,
            capture_output=True,
            text=True,
            check=True,
            timeout=30,
        )

        if "trixie-backports/main" not in result.stdout:
            return False

    return True


def configure_backports():
    if BACKPORTS_PATH.is_symlink():
        raise RuntimeError("Unsafe backports source symlink")

    if BACKPORTS_PATH.exists():
        info = BACKPORTS_PATH.stat()

        if (
            not BACKPORTS_PATH.is_file()
            or info.st_uid != 0
            or info.st_mode & 0o022
            or BACKPORTS_PATH.read_text() != BACKPORTS_CONTENT
        ):
            raise RuntimeError(
                "Existing backports source requires review"
            )

        print("BACKPORTS_CONFIGURATION=EXISTING")
        return

    keyring = Path(
        "/usr/share/keyrings/debian-archive-keyring.gpg"
    )

    info = keyring.stat()

    if (
        not keyring.is_file()
        or info.st_uid != 0
        or info.st_mode & 0o022
    ):
        raise RuntimeError("Unsafe Debian archive keyring")

    plan = {
        "destination": str(BACKPORTS_PATH),
        "content": BACKPORTS_CONTENT,
        "overwrite": False,
    }

    confirm_operation("backports-configuration", plan)

    # Fixed privileged operation; never execute repository files
    # as root. Publish with an exclusive hard link.
    root_command = r"""
set -eu
umask 077
destination=/etc/apt/sources.list.d/loom-backports.sources
temporary=$(/usr/bin/mktemp /etc/apt/sources.list.d/.loom-XXXXXX)
trap '/usr/bin/rm -f -- "$temporary"' EXIT
/usr/bin/cat > "$temporary"
/usr/bin/chmod 0644 "$temporary"
/usr/bin/ln -T -- "$temporary" "$destination"
"""

    subprocess.run(
        [
            "/usr/bin/sudo", "--",
            "/bin/bash", "-c", root_command,
        ],
        input=BACKPORTS_CONTENT,
        text=True,
        env=SAFE_ENV,
        check=True,
    )

    if BACKPORTS_PATH.read_text() != BACKPORTS_CONTENT:
        raise RuntimeError(
            "Backports publication verification failed"
        )

    print("BACKPORTS_CONFIGURATION=CREATED")


def prepare_package_sources(state):
    if requirements_satisfied(state):
        return

    refresh_indexes()

    if state["rust_provisioning_required"]:
        if not backports_candidate_available():
            configure_backports()
            refresh_indexes()

        if not backports_candidate_available():
            raise RuntimeError(
                "Compatible Rust repository unavailable"
            )

    print("PACKAGE_SOURCE_PREPARATION=PASS")


def main():
    if os.geteuid() == 0:
        print(
            "Run Loom as a normal user, not root.",
            file=sys.stderr,
        )
        return 1

    if sys.argv[1:] not in ([], ["--execute"]):
        print("Usage: host-provisioning.py [--execute]")
        return 2

    try:
        state = inspect_real_host()

        print(json.dumps(state, indent=2), flush=True)

        if requirements_satisfied(state):
            print("HOST_PROVISIONING=SATISFIED")
            return 0

        if sys.argv[1:] != ["--execute"]:
            print("HOST_PROVISIONING=BACKEND_REQUIRED")
            return 2

        require_native_bindings()
        validate_system_sources()
        prepare_package_sources(state)

        result = execute_provisioning(
            inspect_real_host,
            simulate_real,
            install_real,
        )

        print("HOST_PROVISIONING=" + result)

        return 0 if result in {
            "SATISFIED", "PROVISIONED"
        } else 2

    except (
        OSError,
        ValueError,
        RuntimeError,
        subprocess.SubprocessError,
    ) as error:
        print(
            f"HOST_PROVISIONING=FAIL: {error}",
            file=sys.stderr,
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
