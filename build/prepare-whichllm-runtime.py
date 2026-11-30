#!/usr/bin/env python3
"""Prepare a DAIA-compatible WhichLLM runtime without modifying upstream wheels."""

import argparse
import ast
from pathlib import Path
import shutil
import os
import stat


NEEDLE = "click_type=CONTEXT_LENGTH"
REPLACEMENT = "parser=_daia_parse_context_length"
HELPER = """
def _daia_parse_context_length(value):
    from whichllm.utils import parse_context_length
    return parse_context_length(str(value))

"""


def copy_regular_tree(source: Path, destination: Path) -> None:
    """Copy a private source tree without following symlinks."""

    directory_flags = (
        os.O_RDONLY
        | os.O_DIRECTORY
        | os.O_NOFOLLOW
        | os.O_CLOEXEC
    )

    file_flags = (
        os.O_RDONLY
        | os.O_NOFOLLOW
        | os.O_NONBLOCK
        | os.O_CLOEXEC
    )

    def identity(info):
        return (
            info.st_dev,
            info.st_ino,
            info.st_size,
            info.st_mtime_ns,
            info.st_ctime_ns,
        )

    def copy_directory(fd, target):
        before = os.fstat(fd)

        for name in sorted(os.listdir(fd)):
            info = os.stat(
                name,
                dir_fd=fd,
                follow_symlinks=False,
            )

            output = target / name

            if stat.S_ISDIR(info.st_mode):
                child = os.open(
                    name,
                    directory_flags,
                    dir_fd=fd,
                )

                try:
                    if identity(os.fstat(child)) != identity(info):
                        raise ValueError("Source directory changed")

                    output.mkdir(mode=0o700)
                    copy_directory(child, output)
                    output.chmod(0o755)

                finally:
                    os.close(child)

            elif stat.S_ISREG(info.st_mode):
                if info.st_nlink != 1:
                    raise ValueError("Hard-linked source file: " + name)

                child = os.open(
                    name,
                    file_flags,
                    dir_fd=fd,
                )

                with os.fdopen(child, "rb") as incoming:
                    opened = os.fstat(incoming.fileno())

                    if (
                        not stat.S_ISREG(opened.st_mode)
                        or identity(opened) != identity(info)
                        or opened.st_nlink != 1
                    ):
                        raise ValueError("Source file changed")

                    with output.open("xb") as outgoing:
                        shutil.copyfileobj(
                            incoming,
                            outgoing,
                            length=1024 * 1024,
                        )

                        os.fchmod(
                            outgoing.fileno(),
                            0o755 if opened.st_mode & 0o111
                            else 0o644,
                        )

                    if identity(os.fstat(incoming.fileno())) != identity(opened):
                        raise ValueError("Source file changed during copy")

            else:
                raise ValueError(
                    "Symlink or special source entry: " + name
                )

        if identity(os.fstat(fd)) != identity(before):
            raise ValueError("Source directory changed during copy")

    source_fd = os.open(source, directory_flags)

    try:
        copy_directory(source_fd, destination)
    finally:
        os.close(source_fd)


def prepare(source: Path, destination: Path) -> None:
    source = source.absolute()
    destination = destination.absolute()

    if (
        not source.is_dir()
        or source.is_symlink()
        or source.resolve() != source
    ):
        raise ValueError("Source runtime must be a real directory")

    if (
        destination.exists()
        or destination.is_symlink()
        or destination.parent.resolve() != destination.parent
        or destination.is_relative_to(source)
    ):
        raise ValueError("Unsafe or existing destination")

    # mkdir is exclusive. Only a newly created destination
    # belongs to this invocation.
    destination.mkdir(mode=0o700)

    try:
        copy_regular_tree(source, destination)

        cli = destination / "whichllm" / "cli.py"

        if not cli.is_file() or cli.is_symlink():
            raise ValueError("WhichLLM CLI source unavailable")

        original = cli.read_text(encoding="utf-8")

        if original.count(NEEDLE) != 4:
            raise ValueError("Unexpected upstream CLI compatibility contract")

        if "_daia_parse_context_length" in original:
            raise ValueError("Compatibility patch already present")

        updated = original.replace(NEEDLE, REPLACEMENT)
        tree = ast.parse(updated)

        imports = [
            node for node in tree.body
            if isinstance(node, (ast.Import, ast.ImportFrom))
        ]

        if not imports:
            raise ValueError("CLI imports missing")

        position = max(node.end_lineno for node in imports)

        parts = updated.splitlines(keepends=True)
        parts.insert(position, "\n" + HELPER)

        updated = "".join(parts)
        ast.parse(updated)

        cli.write_text(updated, encoding="utf-8")

        patch_integrated_gpu_compatibility(destination)

        destination.chmod(0o755)

    except BaseException:
        shutil.rmtree(destination)
        raise


INTEL_SHARED_MEMORY_NEEDLE = (
    "    if gpu.shared_memory and vram_bytes < 2 * _GiB "
    "and not gpu.vram_overridden:\n"
    "        return usable_ram"
)

INTEL_SHARED_MEMORY_REPLACEMENT = (
    "    if gpu.shared_memory and vram_bytes < 2 * _GiB "
    "and not gpu.vram_overridden:\n"
    "        if gpu.vendor == 'intel':\n"
    "            return 0\n"
    "        return usable_ram"
)


def patch_integrated_gpu_compatibility(destination: Path) -> None:
    path = destination / "whichllm" / "engine" / "compatibility.py"
    if not path.is_file() or path.is_symlink():
        raise ValueError("Upstream compatibility source unavailable")

    original = path.read_text()
    if original.count(INTEL_SHARED_MEMORY_NEEDLE) != 1:
        raise ValueError("Unexpected upstream shared-memory GPU contract")

    updated = original.replace(
        INTEL_SHARED_MEMORY_NEEDLE,
        INTEL_SHARED_MEMORY_REPLACEMENT,
    )
    ast.parse(updated)
    path.write_text(updated)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    prepare(args.source, args.destination)


if __name__ == "__main__":
    main()
