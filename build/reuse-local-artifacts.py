#!/usr/bin/env python3
"""Discover and securely reuse pinned local Loom payloads."""

import argparse
from contextlib import contextmanager
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import stat
import sys
import time

import yaml


ROOT = Path(__file__).resolve().parent.parent
INSTALLED_ROOT = Path("/opt/daia")
CHUNK = 8 * 1024 * 1024

MANIFESTS = {
    "open-webui": "open-webui.yaml",
    "pgvector": "pgvector.yaml",
    "tika": "tika.yaml",
    "searxng": "searxng.yaml",
    "embedding-model": "nomic-embed-text.yaml",
}

DIR_FLAGS = (
    os.O_RDONLY | os.O_DIRECTORY |
    os.O_NOFOLLOW | os.O_CLOEXEC
)

FILE_FLAGS = (
    os.O_RDONLY | os.O_NOFOLLOW |
    os.O_CLOEXEC | os.O_NONBLOCK
)


def load_approval():
    spec = importlib.util.spec_from_file_location(
        "loom_reuse_approval",
        ROOT / "build/transaction-approval.py",
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


APPROVAL = load_approval()


def relative_parts(value):
    if not isinstance(value, str):
        raise ValueError("Invalid relative path")

    parts = value.split("/")

    if any(
        part in ("", ".", "..")
        for part in parts
    ):
        raise ValueError(f"Unsafe relative path: {value}")

    return parts


def validate_hash(value):
    if (
        not isinstance(value, str)
        or not re.fullmatch(r"[0-9a-f]{64}", value)
    ):
        raise ValueError("Invalid pinned SHA256")

    return value


@contextmanager
def directory(path, create=False):
    path = Path(path)

    if not path.is_absolute() or ".." in path.parts:
        raise ValueError(f"Unsafe directory: {path}")

    fd = os.open("/", DIR_FLAGS)

    try:
        for part in path.parts[1:]:
            try:
                child = os.open(
                    part, DIR_FLAGS, dir_fd=fd
                )
            except FileNotFoundError:
                if not create:
                    raise

                try:
                    os.mkdir(part, 0o700, dir_fd=fd)
                except FileExistsError:
                    pass

                child = os.open(
                    part, DIR_FLAGS, dir_fd=fd
                )

            os.close(fd)
            fd = child

        yield fd

    finally:
        os.close(fd)


def fingerprint(info):
    return (
        info.st_dev,
        info.st_ino,
        info.st_size,
        info.st_mtime_ns,
        info.st_ctime_ns,
    )


@contextmanager
def regular_file(path):
    path = Path(path)

    with directory(path.parent) as parent:
        fd = os.open(
            path.name, FILE_FLAGS, dir_fd=parent
        )

        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())

            if not stat.S_ISREG(info.st_mode):
                raise ValueError(f"Nonregular file: {path}")

            yield stream, info


def inspect_file(path, expected_hash):
    validate_hash(expected_hash)

    with regular_file(path) as (stream, before):
        actual = hashlib.file_digest(
            stream, "sha256"
        ).hexdigest()

        after = os.fstat(stream.fileno())

        if fingerprint(before) != fingerprint(after):
            raise RuntimeError(f"File changed: {path}")

        if actual != expected_hash:
            raise ValueError(f"SHA256 mismatch: {path}")

        return before.st_size


def config_value(text, name):
    matches = re.findall(
        rf'^{re.escape(name)}="([^"]*)"$',
        text,
        re.MULTILINE,
    )

    if len(matches) != 1:
        raise ValueError(f"Invalid configuration: {name}")

    return matches[0]


def load_contracts(root):
    root = Path(root)

    acquisition = json.loads(
        (root / "build/laptop-acquisition.json").read_text()
    )

    if acquisition.get("schema_version") != 1:
        raise ValueError("Invalid acquisition schema")

    assets = acquisition["assets"]
    by_id = {asset["id"]: asset for asset in assets}

    if len(by_id) != len(assets):
        raise ValueError("Duplicate acquisition asset")

    config = (
        root / "payload/config/pragna.conf"
    ).read_text()

    contracts = []

    for name, filename in MANIFESTS.items():
        asset = by_id[name]

        manifest = yaml.safe_load(
            (
                root / "payload/artifact-manifests"
                / filename
            ).read_text()
        )

        if manifest.get("schema_version") != 1:
            raise ValueError("Invalid artifact schema")

        entries = manifest["artifacts"]

        if len(entries) != 1:
            raise ValueError("Unexpected artifact count")

        item = entries[0]
        destination = item["source"]
        installed = item["destination"]
        expected_hash = validate_hash(item["sha256"])

        relative_parts(destination)
        relative_parts(installed)

        if not destination.startswith("payload/images/"):
            raise ValueError("Unexpected image destination")

        if not installed.startswith(
            "opt/daia/payload/images/"
        ):
            raise ValueError("Unexpected installed source")

        if item["mode"] != "0644":
            raise ValueError("Unexpected artifact mode")

        if destination != config_value(
            config, asset["destination_key"]
        ):
            raise ValueError("Destination policy mismatch")

        if expected_hash != config_value(
            config, asset["archive_hash_key"]
        ):
            raise ValueError("Hash policy mismatch")

        contracts.append({
            "id": name,
            "source": installed.removeprefix("opt/daia/"),
            "destination": destination,
            "sha256": expected_hash,
        })

    ollama = json.loads(
        (root / "build/ollama-release.json").read_text()
    )

    if (
        ollama.get("schema_version") != 1
        or ollama.get("component") != "ollama"
        or ollama.get("architecture") != "amd64"
        or ollama.get("asset") !=
            "ollama-linux-amd64.tar.zst"
    ):
        raise ValueError("Invalid Ollama release policy")

    destination = by_id["ollama"]["destination"]

    if destination != (
        "payload/packages/ollama/"
        "ollama-linux-amd64.tar.zst"
    ):
        raise ValueError("Invalid Ollama destination")

    contracts.append({
        "id": "ollama",
        "source": destination,
        "destination": destination,
        "sha256": validate_hash(ollama["sha256"]),
    })

    destinations = [
        item["destination"] for item in contracts
    ]

    if len(set(destinations)) != len(destinations):
        raise ValueError("Duplicate artifact destination")

    return contracts


def discover(root, installed_root, contracts):
    plan = {"artifacts": []}

    for contract in contracts:
        relative_parts(contract["source"])
        relative_parts(contract["destination"])

        source = installed_root / contract["source"]
        destination = root / contract["destination"]
        expected_hash = contract["sha256"]
        name = contract["id"]

        try:
            inspect_file(destination, expected_hash)
        except FileNotFoundError:
            pass
        else:
            print(f"ARTIFACT_READY={name}", flush=True)
            continue

        try:
            size = inspect_file(source, expected_hash)
        except FileNotFoundError:
            print(f"ARTIFACT_MISSING={name}", flush=True)
            continue
        except ValueError as error:
            print(
                f"REUSE_CANDIDATE_REJECTED={name}: {error}",
                flush=True,
            )
            continue

        entry = {
            "id": name,
            "source": str(source),
            "destination": str(destination),
            "sha256": expected_hash,
            "bytes": size,
        }

        plan["artifacts"].append(entry)

        print(
            f"REUSE_CANDIDATE_VERIFIED={name}:{size}",
            flush=True,
        )

    return plan


def copy_verified(entry):
    source = Path(entry["source"])
    destination = Path(entry["destination"])
    expected_hash = validate_hash(entry["sha256"])
    expected_size = entry["bytes"]

    with regular_file(source) as (stream, before):
        if before.st_size != expected_size:
            raise RuntimeError("Approved source size changed")

        with directory(
            destination.parent, create=True
        ) as parent:

            info = os.fstat(parent)

            if (
                info.st_uid != os.geteuid()
                or info.st_mode & 0o002
            ):
                raise RuntimeError(
                    "Unsafe destination directory"
                )

            temporary = (
                ".loom-reuse-" + secrets.token_hex(16)
            )

            fd = os.open(
                temporary,
                os.O_WRONLY | os.O_CREAT |
                os.O_EXCL | os.O_NOFOLLOW |
                os.O_CLOEXEC,
                0o600,
                dir_fd=parent,
            )

            try:
                digest = hashlib.sha256()
                processed = 0
                last = time.monotonic()

                with os.fdopen(fd, "wb") as output:
                    while chunk := stream.read(CHUNK):
                        processed += len(chunk)

                        if processed > expected_size:
                            raise RuntimeError(
                                "Source exceeded approved size"
                            )

                        output.write(chunk)
                        digest.update(chunk)

                        now = time.monotonic()

                        if (
                            now - last >= 2
                            or processed == expected_size
                        ):
                            print(
                                f"REUSE_PROGRESS={entry['id']}:"
                                f"{processed}/{expected_size}",
                                flush=True,
                            )
                            last = now

                    if (
                        processed != expected_size
                        or digest.hexdigest() != expected_hash
                    ):
                        raise RuntimeError(
                            "Copied artifact failed verification"
                        )

                    if fingerprint(before) != fingerprint(
                        os.fstat(stream.fileno())
                    ):
                        raise RuntimeError(
                            "Source changed during copying"
                        )

                    output.flush()
                    os.fsync(output.fileno())

                # Atomic publication without overwriting.
                os.link(
                    temporary,
                    destination.name,
                    src_dir_fd=parent,
                    dst_dir_fd=parent,
                    follow_symlinks=False,
                )

                os.fsync(parent)

                print(
                    f"REUSE_PUBLISHED={entry['id']}",
                    flush=True,
                )

            finally:
                os.unlink(temporary, dir_fd=parent)

    inspect_file(destination, expected_hash)


def execute_reuse(
    root,
    installed_root,
    contracts,
    request_approval=APPROVAL.request_approval,
    copier=copy_verified,
):
    plan = discover(root, installed_root, contracts)

    if not plan["artifacts"]:
        return "NOT_REQUIRED"

    required = sum(
        item["bytes"] for item in plan["artifacts"]
    )

    if shutil.disk_usage(root).free < required:
        raise RuntimeError("Insufficient reuse storage")

    operation = "local-artifact-reuse"

    approval = request_approval(operation, plan)

    if approval is None:
        return "DENIED"

    if not APPROVAL.verify_approval(
        approval, operation, plan
    ):
        raise RuntimeError("Invalid reuse approval")

    current = discover(
        root, installed_root, contracts
    )

    if current != plan:
        raise RuntimeError(
            "Reuse plan changed after approval"
        )

    for entry in plan["artifacts"]:
        copier(entry)

    return "REUSED"


def main():
    parser = argparse.ArgumentParser(
        description=__doc__
    )

    parser.add_argument(
        "--execute",
        action="store_true",
        help="Request approval and copy verified payloads",
    )

    args = parser.parse_args()

    if os.geteuid() == 0:
        raise RuntimeError("Run as a normal user")

    contracts = load_contracts(ROOT)

    if args.execute:
        result = execute_reuse(
            ROOT, INSTALLED_ROOT, contracts
        )

        print(f"LOCAL_REUSE_RESULT={result}")
        return 2 if result == "DENIED" else 0

    plan = discover(
        ROOT, INSTALLED_ROOT, contracts
    )

    print(json.dumps(plan, indent=2))
    print(
        "VERIFIED_REUSE_BYTES=" +
        str(sum(
            item["bytes"]
            for item in plan["artifacts"]
        ))
    )

    print("MODE=READ_ONLY")
    print("REUSE_EXECUTION=NONE")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, RuntimeError, KeyError) as error:
        print(f"LOCAL_REUSE_ERROR={error}", file=sys.stderr)
        raise SystemExit(1)
