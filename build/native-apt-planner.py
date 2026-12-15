#!/usr/bin/env python3
"""Unprivileged native APT transaction planning for Loom."""

import importlib.util
import json
import os
from pathlib import Path
import re
import sys

BUILD = Path(__file__).resolve().parent

spec = importlib.util.spec_from_file_location(
    "loom_native_apt_approval",
    BUILD / "transaction-approval.py",
)
APPROVAL = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = APPROVAL
spec.loader.exec_module(APPROVAL)

PACKAGE = re.compile(
    r"[a-z0-9][a-z0-9+.-]*(?::[a-z0-9-]+)?"
)

ALLOWED_ORIGINS = {
    "Debian": {
        "stable",
        "stable-updates",
        "stable-security",
        "trixie",
        "trixie-updates",
        "trixie-security",
    },
    "Debian Backports": {
        "stable-backports",
        "trixie-backports",
    },
}


def origin_allowed(origin):
    return (
        origin.trusted
        and origin.component == "main"
        and origin.archive in ALLOWED_ORIGINS.get(
            origin.origin, set()
        )
    )


def validate_candidate(version):
    if version is None:
        raise ValueError("Missing package candidate")

    if version.architecture not in {"amd64", "all"}:
        raise ValueError("Unsupported package architecture")

    origins = [
        origin for origin in version.origins
        if origin.archive != "now"
    ]

    if not origins:
        raise ValueError("No repository origin")

    if not all(origin_allowed(origin) for origin in origins):
        raise ValueError("Unapproved or untrusted repository")

    return version


def classify_change(package, compare):
    if package.marked_delete:
        raise ValueError("Package removal prohibited")

    if package.marked_downgrade:
        raise ValueError("Package downgrade prohibited")

    if not PACKAGE.fullmatch(package.name):
        raise ValueError("Invalid package name")

    candidate = validate_candidate(package.candidate)

    installed = (
        package.installed.version
        if package.installed else None
    )

    if installed is None:
        action = "install"
    else:
        ordering = compare(candidate.version, installed)

        if ordering <= 0:
            raise ValueError(
                "Downgrade or unchanged transaction prohibited"
            )

        action = "upgrade"

    return {
        "package": package.name,
        "action": action,
        "installed_version": installed,
        "candidate_version": candidate.version,
    }


def collect_plan(cache, compare):
    if cache.broken_count:
        raise ValueError("Broken dependency transaction")

    packages = [
        classify_change(package, compare)
        for package in cache.get_changes()
    ]

    plan = {
        "packages": sorted(
            packages,
            key=lambda item: item["package"],
        )
    }

    APPROVAL.validate_package_plan(plan)

    return plan


def select_backports(package, compare):
    candidates = []

    for version in package.versions:
        try:
            validate_candidate(version)
        except ValueError:
            continue

        if any(
            origin.origin == "Debian Backports"
            and origin_allowed(origin)
            for origin in version.origins
        ):
            candidates.append(version)

    if not candidates:
        raise ValueError(
            f"No approved backports version: {package.name}"
        )

    selected = candidates[0]

    for version in candidates[1:]:
        if compare(version.version, selected.version) > 0:
            selected = version

    return selected


def create_plan(cache, requested, compare):
    if cache.broken_count or cache.get_changes():
        raise ValueError("APT cache is not clean")

    if not requested:
        raise ValueError("Empty package request")

    try:
        for request in requested:
            name, separator, suite = request.partition("/")

            if not PACKAGE.fullmatch(name):
                raise ValueError("Invalid package request")

            if separator and (
                suite != "trixie-backports"
                or name not in {"rustc", "cargo"}
            ):
                raise ValueError("Unsupported backports request")

            package = cache[name]

            if separator:
                package.candidate = select_backports(
                    package, compare
                )

            candidate = validate_candidate(package.candidate)

            if package.installed:
                ordering = compare(
                    candidate.version,
                    package.installed.version,
                )

                if ordering < 0:
                    raise ValueError("Downgrade prohibited")

                if ordering == 0:
                    continue

            package.mark_install(
                auto_fix=True,
                auto_inst=True,
                from_user=True,
            )

        plan = collect_plan(cache, compare)

        planned = {
            item["package"]: item["candidate_version"]
            for item in plan["packages"]
        }

        for request in requested:
            name = request.partition("/")[0]
            package = cache[name]

            if name not in planned and not package.installed:
                raise ValueError("Requested package missing")

        return plan

    finally:
        cache.clear()


def open_cache():
    if os.geteuid() == 0:
        raise ValueError("Native planner must run unprivileged")

    import apt
    import apt_pkg

    apt_pkg.init_config()

    settings = {
        "APT::Install-Recommends": "false",
        "APT::Install-Suggests": "false",
        "APT::Get::AllowUnauthenticated": "false",
        "APT::Get::AllowDowngrades": "false",
        "APT::Get::AllowChangeHeldPackages": "false",
        "Acquire::AllowInsecureRepositories": "false",
        "Acquire::AllowDowngradeToInsecureRepositories": "false",
        "Acquire::Check-Valid-Until": "true",
        "Acquire::Check-Date": "true",
        "Acquire::https::Verify-Peer": "true",
        "Acquire::https::Verify-Host": "true",
    }

    for key, value in settings.items():
        apt_pkg.config.set(key, value)

    apt_pkg.init_system()

    return apt.Cache(memonly=True), apt_pkg.version_compare


def main():
    if len(sys.argv) < 2:
        print("Usage: native-apt-planner.py PACKAGE ...")
        return 2

    try:
        cache, compare = open_cache()

        plan = create_plan(
            cache, sys.argv[1:], compare
        )

        print(json.dumps(plan, indent=2, sort_keys=True))

        print(
            "TRANSACTION_SHA256="
            + APPROVAL.plan_digest(
                "package-installation", plan
            )
        )

        print("NATIVE_APT_PLANNING=PASS")
        print("PACKAGE_COMMIT_EXECUTED=NO")

        return 0

    except (OSError, ValueError, KeyError, RuntimeError) as error:
        print(
            f"NATIVE_APT_PLANNING=FAIL: {error}",
            file=sys.stderr,
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
