#!/usr/bin/env python3
"""Verify an authenticated, locally prepared WhichLLM runtime."""

import hashlib
import json
import os
import re
import stat
import sys
from pathlib import Path

EXPECTED_MANIFEST_SHA256 = "a0c09e2d54d1620a80f796112b57ed4b2c7442bf925b0578e3b3af8b6e010768"


def digest(path):
    fd = os.open(
        path,
        os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC,
    )
    with os.fdopen(fd, "rb") as stream:
        before = os.fstat(stream.fileno())
        if not stat.S_ISREG(before.st_mode) or before.st_nlink != 1:
            raise ValueError("Unsafe runtime file: " + str(path))
        result = hashlib.file_digest(stream, "sha256").hexdigest()
        after = os.fstat(stream.fileno())
        if (
            before.st_dev, before.st_ino, before.st_size,
            before.st_mtime_ns, before.st_ctime_ns,
        ) != (
            after.st_dev, after.st_ino, after.st_size,
            after.st_mtime_ns, after.st_ctime_ns,
        ):
            raise ValueError("Runtime file changed during verification")
        return result


def verify(root, manifest, expected=EXPECTED_MANIFEST_SHA256):
    root = Path(root).absolute()
    manifest = Path(manifest).absolute()

    if root.resolve() != root or not root.is_dir():
        raise ValueError("Unsafe runtime directory")

    if manifest.resolve() != manifest or digest(manifest) != expected:
        raise ValueError("Runtime provenance manifest checksum mismatch")

    raw = manifest.read_bytes()
    if hashlib.sha256(raw).hexdigest() != expected:
        raise ValueError("Manifest changed during read")

    metadata = json.loads(raw)

    if metadata.get("schema_version") != 1:
        raise ValueError("Unsupported runtime provenance schema")

    files = metadata.get("files")

    if not isinstance(files, dict) or not files:
        raise ValueError("Runtime file inventory missing")

    actual = {}

    for path in sorted(root.rglob("*")):
        info = path.lstat()
        relative = path.relative_to(root).as_posix()

        if path.is_symlink() or path.resolve() != path:
            raise ValueError("Runtime symlink: " + relative)

        if info.st_mode & 0o022:
            raise ValueError("Writable runtime entry: " + relative)

        if stat.S_ISDIR(info.st_mode):
            continue

        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise ValueError("Unsafe runtime entry: " + relative)

        if relative.startswith("bin/") and not info.st_mode & 0o111:
            raise ValueError("Nonexecutable runtime launcher")

        actual[relative] = digest(path)

    for name, checksum in files.items():
        path = Path(name)
        if path.is_absolute() or ".." in path.parts:
            raise ValueError("Unsafe manifest path")
        if not isinstance(checksum, str) or not re.fullmatch(
            r"[0-9a-f]{64}", checksum
        ):
            raise ValueError("Invalid manifest checksum")

    if actual != files:
        raise ValueError("Runtime file inventory or checksum mismatch")

    print("WHICHLLM_VERIFIED_FILES=" + str(len(actual)), flush=True)
    print("WHICHLLM_LOCAL_PROVENANCE=PASS", flush=True)

    return True


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(
            "Usage: verify-whichllm-runtime.py RUNTIME MANIFEST"
        )
    try:
        verify(Path(sys.argv[1]), Path(sys.argv[2]))
    except (OSError, ValueError, TypeError, KeyError) as error:
        raise SystemExit("WHICHLLM_LOCAL_PROVENANCE=FAIL: " + str(error))
