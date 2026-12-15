#!/usr/bin/env python3
"""Initialize Loom build directories without acquiring artifacts."""

import os
from pathlib import Path
import stat
import sys


ROOT = Path(__file__).resolve().parent.parent

# Shared build infrastructure, not appliance-specific payloads.
DIRECTORIES = (
    "iso",
    "build/assets",
    "work",
    "output",
)

DIRECTORY_FLAGS = (
    os.O_RDONLY
    | os.O_DIRECTORY
    | os.O_NOFOLLOW
    | os.O_CLOEXEC
)


def validate_directory(fd, label):
    info = os.fstat(fd)

    if not stat.S_ISDIR(info.st_mode):
        raise ValueError(f"Not a directory: {label}")

    if info.st_uid != os.geteuid():
        raise ValueError(f"Unexpected directory owner: {label}")

    if stat.S_IMODE(info.st_mode) & 0o002:
        raise ValueError(f"World-writable directory: {label}")


def inspect_path(root_fd, relative):
    """Validate existing path components before creating anything."""
    fd = os.dup(root_fd)

    try:
        for component in Path(relative).parts:
            try:
                child = os.open(
                    component,
                    DIRECTORY_FLAGS,
                    dir_fd=fd,
                )
            except FileNotFoundError:
                return

            os.close(fd)
            fd = child
            validate_directory(fd, relative)
    finally:
        os.close(fd)


def ensure_path(root_fd, relative):
    """Create missing directories without following symlinks."""
    fd = os.dup(root_fd)

    try:
        for component in Path(relative).parts:
            try:
                os.mkdir(component, 0o700, dir_fd=fd)
                print(
                    f"WORKSPACE_CREATED={relative}:{component}",
                    flush=True,
                )
            except FileExistsError:
                pass

            child = os.open(
                component,
                DIRECTORY_FLAGS,
                dir_fd=fd,
            )

            os.close(fd)
            fd = child
            validate_directory(fd, relative)

        print(f"WORKSPACE_READY={relative}", flush=True)
    finally:
        os.close(fd)


def initialize(root):
    root = Path(root)

    if os.geteuid() == 0:
        raise ValueError("Workspace initialization requires a non-root user")

    root_fd = os.open(root, DIRECTORY_FLAGS)

    try:
        validate_directory(root_fd, str(root))

        # Reject unsafe existing paths before any creation.
        for relative in DIRECTORIES:
            inspect_path(root_fd, relative)

        for relative in DIRECTORIES:
            ensure_path(root_fd, relative)

    finally:
        os.close(root_fd)


def main():
    os.umask(0o077)

    print("WORKSPACE_INITIALIZATION=START", flush=True)

    try:
        initialize(ROOT)
    except (OSError, ValueError) as error:
        print(
            f"WORKSPACE_INITIALIZATION=FAIL: {error}",
            file=sys.stderr,
            flush=True,
        )
        return 1

    print("WORKSPACE_INITIALIZATION=PASS", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
