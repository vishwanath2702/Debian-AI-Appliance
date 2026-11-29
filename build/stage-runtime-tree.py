#!/usr/bin/python3
"""Stage a runtime tree without importing unsafe filesystem objects."""

import ctypes
import os
import shutil
import stat
import sys
import tempfile
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def identity(metadata):
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_uid,
        metadata.st_gid,
        metadata.st_nlink,
    )


def snapshot(metadata):
    return identity(metadata) + (
        metadata.st_size,
        metadata.st_mtime_ns,
        metadata.st_ctime_ns,
    )


def validate(metadata, device, name):
    require(
        metadata.st_dev == device,
        f"Filesystem boundary: {name}"
    )

    require(
        metadata.st_uid in (0, os.geteuid()),
        f"Untrusted owner: {name}"
    )

    require(
        not metadata.st_mode & 0o7000,
        f"Special permission bits: {name}"
    )

    if stat.S_ISREG(metadata.st_mode):
        require(
            metadata.st_nlink == 1,
            f"Hard-linked file: {name}"
        )
    else:
        require(
            stat.S_ISDIR(metadata.st_mode),
            f"Unsupported filesystem object: {name}"
        )


def excluded(name):
    name = name.lower()

    return (
        name == "__pycache__"
        or name.endswith((".pyc", ".pyo"))
    )


def safe_mode(metadata):
    return stat.S_IMODE(metadata.st_mode) & ~0o022


def copy_tree(source_fd, target, device):
    before = os.fstat(source_fd)
    validate(before, device, str(target))

    for name in sorted(os.listdir(source_fd)):
        metadata = os.stat(
            name,
            dir_fd=source_fd,
            follow_symlinks=False
        )

        validate(metadata, device, name)

        if excluded(name):
            continue

        destination = target / name

        if stat.S_ISDIR(metadata.st_mode):
            child = os.open(
                name,
                os.O_RDONLY | os.O_DIRECTORY |
                os.O_NOFOLLOW | os.O_CLOEXEC,
                dir_fd=source_fd
            )

            try:
                require(
                    identity(os.fstat(child)) == identity(metadata),
                    f"Directory replaced: {name}"
                )

                destination.mkdir(mode=0o700)
                copy_tree(child, destination, device)

            finally:
                os.close(child)

        else:
            fd = os.open(
                name,
                os.O_RDONLY | os.O_NOFOLLOW |
                os.O_NONBLOCK | os.O_CLOEXEC,
                dir_fd=source_fd
            )

            with os.fdopen(fd, "rb") as source:
                opened = os.fstat(source.fileno())

                require(
                    snapshot(opened) == snapshot(metadata),
                    f"File replaced: {name}"
                )

                with destination.open("xb") as output:
                    shutil.copyfileobj(source, output)
                    output.flush()
                    os.fchmod(output.fileno(), safe_mode(metadata))

                require(
                    snapshot(os.fstat(source.fileno()))
                    == snapshot(opened),
                    f"File changed during staging: {name}"
                )

    require(
        snapshot(os.fstat(source_fd)) == snapshot(before),
        f"Directory changed during staging: {target}"
    )

    target.chmod(safe_mode(before))


def publish_directory(source, destination):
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
        -100, os.fsencode(source),
        -100, os.fsencode(destination), 1
    ) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), str(destination))


def stage(source, destination):
    source = Path(source)
    destination = Path(destination)

    require(source.is_absolute(), "Source must be absolute")
    require(destination.is_absolute(), "Destination must be absolute")
    require(source.resolve(strict=True) == source, "Unsafe source path")

    parent = destination.parent

    require(
        parent.resolve(strict=True) == parent,
        "Unsafe destination parent"
    )

    require(
        not os.path.lexists(destination),
        "Destination already exists"
    )

    require(
        source != destination
        and source not in destination.parents
        and destination not in source.parents,
        "Source and destination overlap"
    )

    parent_before = parent.lstat()

    require(
        stat.S_ISDIR(parent_before.st_mode)
        and parent_before.st_uid in (0, os.geteuid())
        and not parent_before.st_mode & 0o7022,
        "Untrusted destination parent"
    )

    source_fd = os.open(
        source,
        os.O_RDONLY | os.O_DIRECTORY |
        os.O_NOFOLLOW | os.O_CLOEXEC
    )

    try:
        metadata = os.fstat(source_fd)
        validate(metadata, metadata.st_dev, str(source))

        with tempfile.TemporaryDirectory(
            prefix=".loom-runtime-",
            dir=parent
        ) as temporary:

            tree = Path(temporary) / "tree"
            tree.mkdir(mode=0o700)

            copy_tree(source_fd, tree, metadata.st_dev)

            parent_after = parent.lstat()

            # Our temporary directory changes the parent's
            # link count. All other identity fields must match.
            require(
                identity(parent_before)[:-1]
                == identity(parent_after)[:-1],
                "Destination parent replaced"
            )

            require(
                not os.path.lexists(destination),
                "Destination appeared during staging"
            )

            publish_directory(tree, destination)

    finally:
        os.close(source_fd)


def main():
    if len(sys.argv) != 3:
        print(
            "Usage: stage-runtime-tree.py SOURCE DESTINATION",
            file=sys.stderr
        )
        return 2

    try:
        stage(sys.argv[1], sys.argv[2])
    except (OSError, ValueError) as error:
        print(
            f"Runtime staging refused: {error}",
            file=sys.stderr
        )
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
