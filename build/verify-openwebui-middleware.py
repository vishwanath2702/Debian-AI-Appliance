#!/usr/bin/env python3
"""Fail-closed verifier for the pinned Pragna Open WebUI middleware."""
import hashlib
import json
import os
import stat
import sys
from pathlib import Path

EXPECTED_SOURCE = "919b4dc69c6356d65ed1198467710f00933de3b08825f5c5b96a5f3d5f066f7d"
EXPECTED_MODULE = "a1c050babc33be31cc1bbecad1d8f488cb0924241afea2d2f8a06abdf3e2aa3d"
EXPECTED_PATCH = "dcd5f02481ee5c73d858cd8d261b6d0debf248450e6650a90d2bbdf3242ce085"
DESTINATION = "/app/backend/open_webui/utils/middleware.py"

EXPECTED_FIELDS = {
    "schema_version": 1,
    "component": "open-webui-builtin-tools-opt-in",
    "upstream_version": "v0.13.5-slim",
    "upstream_source_path": "app/backend/open_webui/utils/middleware.py",
    "upstream_source_sha256": EXPECTED_SOURCE,
    "patched_module_sha256": EXPECTED_MODULE,
    "patch_sha256": EXPECTED_PATCH,
    "policy": "unspecified-builtin-tools-disabled",
    "deployment_status": "staged-not-active",
    "explicit_model_capability_preserved": True,
    "internal_note_exception_preserved": True,
    "patch_path": (
        "payload/patches/open-webui/v0.13.5/"
        "builtin-tools-opt-in.patch"
    ),
}

def read_regular(path):
    fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        before = os.fstat(fd)
        if not stat.S_ISREG(before.st_mode):
            raise ValueError("not a regular file")
        if not 0 < before.st_size <= 500000:
            raise ValueError("invalid file size")
        with os.fdopen(os.dup(fd), "rb") as stream:
            data = stream.read(500001)
        after = os.fstat(fd)
        identity = lambda s: (
            s.st_dev, s.st_ino, s.st_size,
            s.st_mtime_ns, s.st_ctime_ns
        )
        if len(data) != before.st_size or identity(before) != identity(after):
            raise ValueError("file changed during verification")
        return data
    finally:
        os.close(fd)

def verify(module_path, manifest_path):
    module = read_regular(module_path)
    metadata = json.loads(read_regular(manifest_path))
    if hashlib.sha256(module).hexdigest() != EXPECTED_MODULE:
        raise ValueError("middleware SHA256 mismatch")
    if not isinstance(metadata, dict):
        raise ValueError("invalid manifest")
    for key, value in EXPECTED_FIELDS.items():
        if metadata.get(key) != value:
            raise ValueError("provenance mismatch: " + key)
    compile(module, DESTINATION, "exec")
    return True

if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: verify-openwebui-middleware.py MODULE MANIFEST")
    try:
        verify(Path(sys.argv[1]), Path(sys.argv[2]))
    except (OSError, ValueError, SyntaxError, TypeError) as error:
        print(
            "Open WebUI middleware verification failed: "
            + type(error).__name__,
            file=sys.stderr
        )
        raise SystemExit(1)
    print("Open WebUI middleware verification: PASS")
