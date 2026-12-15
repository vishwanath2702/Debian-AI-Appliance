#!/usr/bin/env python3
"""Read-only Debian host dependency resolution for Loom."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "build/host-dependencies.json"

SYSTEM_PATH = (
    "/usr/sbin:/usr/bin:/sbin:/bin"
)

PACKAGE_PATTERN = re.compile(r"[a-z0-9][a-z0-9+.-]*")


def run(command):
    return subprocess.run(
        command,
        text=True,
        capture_output=True,
        timeout=120,
        check=False,
        env={
            **os.environ,
            "LC_ALL": "C",
            "PATH": SYSTEM_PATH,
        },
    )


def package_installed(package):
    result = run([
        "/usr/bin/dpkg-query",
        "-W",
        "-f=${Status}",
        package,
    ])
    return (
        result.returncode == 0
        and result.stdout.strip() == "install ok installed"
    )


def command_available(command):
    return shutil.which(command, path=SYSTEM_PATH) is not None


def parse_version(text):
    match = re.search(r"\b(\d+)\.(\d+)\.(\d+)\b", text)

    if not match:
        raise ValueError(f"Unrecognized version: {text!r}")

    return tuple(int(part) for part in match.groups())


def rust_version(command):
    executable = shutil.which(command, path=SYSTEM_PATH)

    if not executable:
        return None

    result = run([executable, "--version"])

    if result.returncode != 0:
        return None

    return parse_version(result.stdout)


def validate_policy(policy):
    if policy["schema_version"] != 1:
        raise ValueError("Unsupported dependency schema")

    if policy["distribution"] != "debian":
        raise ValueError("Unsupported distribution policy")

    if policy["release"] != "trixie":
        raise ValueError("Unsupported release policy")

    if policy["architecture"] != "amd64":
        raise ValueError("Unsupported architecture policy")

    if policy["rust"]["backports_suite"] != "trixie-backports":
        raise ValueError("Unexpected Rust backports suite")

    packages = [
        entry["package"]
        for entry in policy["dependencies"]
    ] + policy["rust"]["packages"]

    if any(
        not PACKAGE_PATTERN.fullmatch(package)
        for package in packages
    ):
        raise ValueError("Invalid Debian package name")

    if len(packages) != len(set(packages)):
        raise ValueError("Duplicate dependency package")

    if set(policy["rust"]["packages"]) != {"rustc", "cargo"}:
        raise ValueError("Unexpected Rust package set")

    parse_version(policy["rust"]["minimum_version"])


def verify_host(policy):
    release = {}

    for line in Path("/etc/os-release").read_text().splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            release[key] = value.strip('"')

    if release.get("ID") != policy["distribution"]:
        raise ValueError("Unsupported host distribution")

    if release.get("VERSION_CODENAME") != policy["release"]:
        raise ValueError("Unsupported host release")

    result = run(["/usr/bin/dpkg", "--print-architecture"])

    if (
        result.returncode != 0
        or result.stdout.strip() != policy["architecture"]
    ):
        raise ValueError("Unsupported host architecture")


def resolve(policy):
    missing = []

    for entry in policy["dependencies"]:
        package = entry["package"]

        installed = package_installed(package)

        absent = [
            command for command in entry["commands"]
            if not command_available(command)
        ]

        if not installed or absent:
            missing.append(package)

    minimum = parse_version(
        policy["rust"]["minimum_version"]
    )

    versions = {
        command: rust_version(command)
        for command in ("rustc", "cargo")
    }

    rust_required = any(
        version is None or version < minimum
        for version in versions.values()
    )

    return {
        "missing_packages": sorted(set(missing)),
        "rust_versions": versions,
        "rust_provisioning_required": rust_required,
    }


def parse_simulation(output):
    changes = []

    for line in output.splitlines():
        match = re.match(
            r"^(Inst|Remv|Purg)\s+(\S+)(.*)$",
            line,
        )

        if not match:
            continue

        action, package, details = match.groups()

        if action in ("Remv", "Purg"):
            kind = "remove"
        elif details.lstrip().startswith("["):
            kind = "upgrade"
        else:
            kind = "install"

        changes.append({
            "package": package,
            "action": kind,
            "details": details.strip(),
        })

    return changes


def validate_transaction(changes):
    removals = [
        item["package"] for item in changes
        if item["action"] == "remove"
    ]

    upgrades = [
        item["package"] for item in changes
        if item["action"] == "upgrade"
    ]

    if removals:
        raise ValueError(
            f"Package removals rejected: {removals}"
        )

    # Upgrades require a separate explicit policy and approval.
    if upgrades:
        raise ValueError(
            f"Package upgrades require review: {upgrades}"
        )


def simulate(packages, suite=None):
    if not packages:
        return []

    command = [
        "/usr/bin/apt-get",
        "-s",
        "--no-remove",
        "--no-install-recommends",
    ]

    if suite:
        command.extend(["-t", suite])

    command.extend(["install", *packages])

    result = run(command)

    print(result.stdout, end="", flush=True)

    if result.stderr:
        print(result.stderr, file=sys.stderr, flush=True)

    if result.returncode != 0:
        raise ValueError("APT simulation failed")

    changes = parse_simulation(result.stdout)
    validate_transaction(changes)

    return changes


def main():
    if os.geteuid() == 0:
        print("Run dependency resolution as a non-root user")
        return 1

    try:
        policy = json.loads(MANIFEST.read_text())
        validate_policy(policy)
        verify_host(policy)

        plan = resolve(policy)

        print(
            json.dumps(plan, indent=2),
            flush=True,
        )

        packages = plan["missing_packages"]

        if packages:
            simulate(packages)

        if plan["rust_provisioning_required"]:
            simulate(
                policy["rust"]["packages"],
                policy["rust"]["backports_suite"],
            )

        if packages or plan["rust_provisioning_required"]:
            print("HOST_DEPENDENCIES=APPROVAL_REQUIRED")
            return 2

        print("HOST_DEPENDENCIES=SATISFIED")
        return 0

    except (
        OSError,
        ValueError,
        KeyError,
        subprocess.TimeoutExpired,
    ) as error:
        print(
            f"HOST_DEPENDENCIES=FAIL: {error}",
            file=sys.stderr,
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
