#!/usr/bin/python3
"""Secure build-time file staging."""

import ctypes
import hashlib
import os
import re
import secrets
import stat
import sys
from pathlib import Path

DIR_FLAGS = (
    os.O_RDONLY | os.O_DIRECTORY |
    os.O_NOFOLLOW | os.O_CLOEXEC
)

FILE_FLAGS = (
    os.O_RDONLY | os.O_NOFOLLOW |
    os.O_NONBLOCK | os.O_CLOEXEC
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def snapshot(m):
    return (
        m.st_dev, m.st_ino, m.st_mode,
        m.st_uid, m.st_gid, m.st_nlink,
        m.st_size, m.st_mtime_ns, m.st_ctime_ns
    )


def rename_noreplace(source_fd, source, target_fd, target):
    libc = ctypes.CDLL(None, use_errno=True)
    rename = getattr(libc, "renameat2", None)

    require(rename is not None, "renameat2 unavailable")

    rename.argtypes = [
        ctypes.c_int, ctypes.c_char_p,
        ctypes.c_int, ctypes.c_char_p,
        ctypes.c_uint
    ]
    rename.restype = ctypes.c_int

    if rename(
        source_fd, os.fsencode(source),
        target_fd, os.fsencode(target), 1
    ) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), target)


def validate_path(value):
    path = Path(value)

    require(path.is_absolute(), "Absolute path required")
    require(".." not in path.parts, "Parent traversal refused")
    require(path.name not in ("", ".", ".."), "Invalid filename")

    return path


def validate_directory(fd, private_ancestor=False):
    m = os.fstat(fd)

    require(stat.S_ISDIR(m.st_mode), "Not a directory")
    require(m.st_uid in (0, os.geteuid()), "Untrusted owner")

    sticky_root = (
        m.st_uid == 0
        and stat.S_IMODE(m.st_mode) == 0o1777
    )

    private_group_write = (
        private_ancestor
        and m.st_uid == os.geteuid()
        and not m.st_mode & 0o7002
    )

    require(
        sticky_root
        or not m.st_mode & 0o7022
        or private_group_write,
        "Unsafe directory permissions: "
        + os.readlink(f"/proc/self/fd/{fd}")
    )

    return (
        private_ancestor
        or (
            m.st_uid == os.geteuid()
            and stat.S_IMODE(m.st_mode) == 0o700
        )
    )


def open_directory(path, create=False, trusted=False):
    path = Path(path)

    require(path.is_absolute(), "Absolute directory required")
    require(".." not in path.parts, "Parent traversal refused")

    fd = os.open("/", DIR_FLAGS)
    private_ancestor = False

    try:
        if trusted:
            private_ancestor = validate_directory(fd, private_ancestor)

        for name in path.parts[1:]:
            try:
                child = os.open(name, DIR_FLAGS, dir_fd=fd)

            except FileNotFoundError:
                if not create:
                    raise

                created = False

                try:
                    os.mkdir(name, 0o755, dir_fd=fd)
                    created = True
                except FileExistsError:
                    pass

                child = os.open(name, DIR_FLAGS, dir_fd=fd)

                if created:
                    try:
                        os.fchmod(child, 0o755)
                    except BaseException:
                        os.close(child)
                        raise

            os.close(fd)
            fd = child

            if trusted:
                private_ancestor = validate_directory(fd, private_ancestor)

        return fd

    except BaseException:
        os.close(fd)
        raise


def validate_regular(m):
    require(stat.S_ISREG(m.st_mode), "Not a regular file")
    require(m.st_uid in (0, os.geteuid()), "Untrusted file owner")
    require(m.st_nlink == 1, "Hard-linked file refused")
    require(not m.st_mode & 0o7000, "Special mode bits refused")


def digest_file(handle):
    digest = hashlib.sha256()
    size = 0

    while True:
        block = handle.read(1024 * 1024)

        if not block:
            break

        digest.update(block)
        size += len(block)

    return digest.hexdigest(), size


def open_regular(parent, name):
    before = os.stat(
        name, dir_fd=parent, follow_symlinks=False
    )

    validate_regular(before)

    fd = os.open(name, FILE_FLAGS, dir_fd=parent)

    try:
        opened = os.fstat(fd)
        validate_regular(opened)

        require(
            snapshot(before) == snapshot(opened),
            "File replaced before opening"
        )

        return fd, opened

    except BaseException:
        os.close(fd)
        raise


def verify_unchanged(handle, parent, name, before):
    require(
        snapshot(os.fstat(handle.fileno())) == snapshot(before),
        "File changed during reading"
    )

    require(
        snapshot(os.stat(
            name, dir_fd=parent, follow_symlinks=False
        )) == snapshot(before),
        "File pathname replaced"
    )


def verify_existing(parent, name, mode, digest, size):
    fd, metadata = open_regular(parent, name)

    with os.fdopen(fd, "rb") as handle:
        require(
            stat.S_IMODE(metadata.st_mode) == mode,
            "Existing manifest mode mismatch"
        )

        actual_digest, actual_size = digest_file(handle)

        verify_unchanged(handle, parent, name, metadata)

        require(
            actual_digest == digest and actual_size == size,
            "Existing manifest content mismatch"
        )


def stage(source, destination, mode,
          checksum=None, identical_manifest=False):

    source = validate_path(source)
    destination = validate_path(destination)

    require(source != destination, "Identical source and target")
    require(0 <= mode <= 0o777, "Invalid mode")
    require(not mode & 0o022, "Unsafe destination mode")

    if checksum is not None:
        require(
            re.fullmatch(r"[0-9a-f]{64}", checksum),
            "Invalid trusted SHA256"
        )

    if identical_manifest:
        require(
            destination.name == "ollama-release.json"
            and source.name == "ollama-release.json"
            and mode == 0o644
            and checksum is None,
            "Identical-file exception restricted to Ollama manifest"
        )

    source_parent = open_directory(source.parent)
    destination_parent = None
    temporary = None

    try:
        fd, opened = open_regular(source_parent, source.name)

        with os.fdopen(fd, "rb") as input_file:
            if checksum is not None:
                require(opened.st_size > 0, "Empty archive")

            destination_parent = open_directory(
                destination.parent, create=True, trusted=True
            )

            parent_metadata = os.fstat(destination_parent)

            require(
                not parent_metadata.st_mode & 0o7022,
                "Unsafe final destination parent"
            )

            try:
                os.stat(
                    destination.name,
                    dir_fd=destination_parent,
                    follow_symlinks=False
                )
                exists = True

            except FileNotFoundError:
                exists = False

            if exists:
                if not identical_manifest:
                    raise FileExistsError("Destination already exists")

                digest, size = digest_file(input_file)

                verify_unchanged(
                    input_file, source_parent, source.name, opened
                )

                require(size == opened.st_size, "Source size changed")

                verify_existing(
                    destination_parent, destination.name,
                    mode, digest, size
                )

                return

            name = ".loom-stage-" + secrets.token_hex(16)

            output_fd = os.open(
                name,
                os.O_WRONLY | os.O_CREAT |
                os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC,
                0o600, dir_fd=destination_parent
            )

            temporary = name
            digest = hashlib.sha256()
            copied = 0

            with os.fdopen(output_fd, "wb") as output:
                while True:
                    block = input_file.read(1024 * 1024)

                    if not block:
                        break

                    output.write(block)
                    digest.update(block)
                    copied += len(block)

                output.flush()

                require(
                    copied == opened.st_size,
                    "Source size changed"
                )

                verify_unchanged(
                    input_file, source_parent, source.name, opened
                )

                if checksum is not None:
                    require(
                        digest.hexdigest() == checksum,
                        "Trusted SHA256 mismatch"
                    )

                os.fchmod(output.fileno(), mode)
                os.fsync(output.fileno())

                staged = os.fstat(output.fileno())

                require(
                    staged.st_nlink == 1
                    and staged.st_size == copied
                    and stat.S_IMODE(staged.st_mode) == mode,
                    "Staged metadata mismatch"
                )

                require(
                    snapshot(os.stat(
                        temporary,
                        dir_fd=destination_parent,
                        follow_symlinks=False
                    )) == snapshot(staged),
                    "Temporary file replaced"
                )

                current_parent = open_directory(
                    destination.parent, trusted=True
                )

                try:
                    current = os.fstat(current_parent)

                    require(
                        (current.st_dev, current.st_ino)
                        == (parent_metadata.st_dev,
                            parent_metadata.st_ino),
                        "Destination parent replaced"
                    )
                finally:
                    os.close(current_parent)

                rename_noreplace(
                    destination_parent, temporary,
                    destination_parent, destination.name
                )

                temporary = None

    finally:
        if destination_parent is not None:
            try:
                if temporary is not None:
                    os.unlink(temporary, dir_fd=destination_parent)
            finally:
                os.close(destination_parent)

        os.close(source_parent)


def main():
    if len(sys.argv) not in (4, 5):
        print(
            "Usage: stage-build-file.py SOURCE DESTINATION MODE "
            "[SHA256|--identical-ollama-manifest]",
            file=sys.stderr
        )
        return 2

    try:
        require(
            re.fullmatch(r"0?[0-7]{3}", sys.argv[3]),
            "Invalid octal mode"
        )

        option = sys.argv[4] if len(sys.argv) == 5 else None
        identical = option == "--identical-ollama-manifest"

        stage(
            sys.argv[1], sys.argv[2],
            int(sys.argv[3], 8),
            checksum=None if identical else option,
            identical_manifest=identical
        )

    except (OSError, ValueError) as error:
        print(f"Build staging refused: {error}", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
