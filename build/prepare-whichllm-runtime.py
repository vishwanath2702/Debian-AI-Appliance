#!/usr/bin/env python3
"""Prepare a DAIA-compatible WhichLLM runtime without modifying upstream wheels."""

import argparse
import ast
from pathlib import Path
import shutil


NEEDLE = "click_type=CONTEXT_LENGTH"
REPLACEMENT = "parser=_daia_parse_context_length"
HELPER = """
def _daia_parse_context_length(value):
    from whichllm.utils import parse_context_length
    return parse_context_length(str(value))

"""


def prepare(source: Path, destination: Path) -> None:
    if not source.is_dir() or source.is_symlink():
        raise ValueError("Source runtime must be a real directory")
    if destination.exists() or destination.is_symlink():
        raise ValueError("Destination must not exist")

    cli = source / "whichllm" / "cli.py"
    if not cli.is_file() or cli.is_symlink():
        raise ValueError("WhichLLM CLI source unavailable")

    original = cli.read_text()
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

    shutil.copytree(source, destination, symlinks=False)
    (destination / "whichllm" / "cli.py").write_text(updated)
    patch_integrated_gpu_compatibility(destination)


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
