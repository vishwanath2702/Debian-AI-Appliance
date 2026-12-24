#!/usr/bin/env python3
"""Fail-closed verification of the pinned Pragna Open WebUI retrieval module."""

import hashlib
import json
import os
import stat
import sys
from pathlib import Path

EXPECTED_MODULE_SHA256 = "67fa5d646e2ca6921bd78822e37d1f11a090b694498600a53f44805b2b0cc8a5"
EXPECTED_PATCH_SHA256 = "0aa24a62228ee199ab9f775048e6596259834475a1318e0d9eacb731d4601c76"
EXPECTED_SOURCE_SHA256 = "8de1b09f5dd92580434d99f8b6e78357b399163beb14f276c088b4b3d7e81568"
EXPECTED_DESTINATION = "/app/backend/open_webui/retrieval/utils.py"


def read_regular_file(path):
    flags = os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW
    fd = os.open(path, flags)
    try:
        before = os.fstat(fd)
        if not stat.S_ISREG(before.st_mode):
            raise ValueError("not a regular file")
        if before.st_size > 500000:
            raise ValueError("file exceeds verification limit")
        with os.fdopen(os.dup(fd), "rb") as stream:
            data = stream.read(500001)
        after = os.fstat(fd)
        if len(data) > 500000 or (
            before.st_dev, before.st_ino, before.st_size,
            before.st_mtime_ns
        ) != (
            after.st_dev, after.st_ino, after.st_size,
            after.st_mtime_ns
        ):
            raise ValueError("file changed during verification")
        return data
    finally:
        os.close(fd)


def verify(module_path, manifest_path):
    module = read_regular_file(module_path)
    manifest_bytes = read_regular_file(manifest_path)
    metadata = json.loads(manifest_bytes)
    if hashlib.sha256(module).hexdigest() != EXPECTED_MODULE_SHA256:
        raise ValueError("retrieval module SHA-256 mismatch")
    expected_fields = {
        "schema_version": 1,
        "component": "open-webui-rag-retrieval",
        "upstream_version": "v0.13.5-slim",
        "upstream_source_sha256": EXPECTED_SOURCE_SHA256,
        "patch_sha256": EXPECTED_PATCH_SHA256,
        "patched_module_sha256": EXPECTED_MODULE_SHA256,
        "container_destination": EXPECTED_DESTINATION,
        "installation_policy": "verified-readonly-bind-mount",
    }
    for key, value in expected_fields.items():
        if metadata.get(key) != value:
            raise ValueError("provenance mismatch: " + key)
    compile(module, EXPECTED_DESTINATION, "exec")
    return True


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: verify-openwebui-rag-module.py MODULE MANIFEST")
    try:
        verify(Path(sys.argv[1]), Path(sys.argv[2]))
    except (OSError, ValueError, SyntaxError, TypeError, KeyError) as error:
        print("Open WebUI RAG module verification failed: "
              + type(error).__name__, file=sys.stderr)
        raise SystemExit(1)
    print("Open WebUI RAG module verification: PASS")
