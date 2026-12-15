#!/usr/bin/env python3
"""Invocation-local approval for exact Loom transaction plans."""

from dataclasses import dataclass
import hashlib
import hmac
import json
import re
import sys


OPERATIONS = frozenset({
    "apt-index-refresh",
    "backports-configuration",
    "package-installation",
    "artifact-download",
    "local-artifact-reuse",
})

PACKAGE = re.compile(
    r"[a-z0-9][a-z0-9+.-]*(?::[a-z0-9-]+)?"
)

VERSION = re.compile(r"[A-Za-z0-9.+:~_-]+")


@dataclass(frozen=True)
class Approval:
    operation: str
    digest: str


def canonical_plan(operation, plan):
    if operation not in OPERATIONS:
        raise ValueError("Unsupported approval operation")

    if not isinstance(plan, dict) or not plan:
        raise ValueError("Missing transaction plan")

    return json.dumps(
        {
            "operation": operation,
            "plan": plan,
        },
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=True,
        allow_nan=False,
    ).encode("utf-8")


def plan_digest(operation, plan):
    return hashlib.sha256(
        canonical_plan(operation, plan)
    ).hexdigest()


def validate_package_plan(plan):
    if set(plan) != {"packages"}:
        raise ValueError("Unexpected package plan schema")

    packages = plan["packages"]

    if not isinstance(packages, list) or not packages:
        raise ValueError("Empty or invalid package transaction")

    seen = set()

    for item in packages:
        if not isinstance(item, dict):
            raise ValueError("Invalid package transaction entry")

        if set(item) != {
            "package",
            "action",
            "installed_version",
            "candidate_version",
        }:
            raise ValueError("Unexpected package entry schema")

        name = item["package"]
        action = item["action"]
        old = item["installed_version"]
        new = item["candidate_version"]

        if not isinstance(name, str) or not PACKAGE.fullmatch(name):
            raise ValueError("Invalid package name")

        if name in seen:
            raise ValueError("Duplicate package transaction entry")

        seen.add(name)

        if action not in {"install", "upgrade"}:
            raise ValueError("Prohibited package operation")

        if not isinstance(new, str) or not VERSION.fullmatch(new):
            raise ValueError("Invalid candidate version")

        if action == "install" and old is not None:
            raise ValueError("Invalid installation state")

        if action == "upgrade":
            if not isinstance(old, str) or not VERSION.fullmatch(old):
                raise ValueError("Invalid installed version")

            if old == new:
                raise ValueError("Unexpected unchanged upgrade")


def request_approval(
    operation,
    plan,
    input_stream=None,
    output_stream=None,
):
    """Record a validated routine Loom transaction.

    Routine acquisition is authorized by invoking the
    corresponding Loom execution command. Privileged
    operations retain their native system safeguards.
    """
    if operation == "package-installation":
        validate_package_plan(plan)

    digest = plan_digest(operation, plan)

    if output_stream is None:
        output_stream = sys.stdout

    print(
        json.dumps(
            {"operation": operation, "plan": plan},
            indent=2,
            sort_keys=True,
            ensure_ascii=True,
        ),
        file=output_stream,
        flush=True,
    )

    print(
        f"TRANSACTION_SHA256={digest}",
        file=output_stream,
        flush=True,
    )

    print(
        "APPROVAL=AUTHORIZED_ROUTINE_OPERATION",
        file=output_stream,
        flush=True,
    )

    return Approval(operation, digest)


def verify_approval(approval, operation, plan):
    if not isinstance(approval, Approval):
        return False

    if approval.operation != operation:
        return False

    if operation == "package-installation":
        validate_package_plan(plan)

    expected = plan_digest(operation, plan)

    return hmac.compare_digest(
        approval.digest,
        expected,
    )
