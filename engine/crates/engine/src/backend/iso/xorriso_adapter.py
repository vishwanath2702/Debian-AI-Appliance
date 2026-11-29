#!/usr/bin/python3
"""Loom GRUB packaging permission adapter."""

import os
import sys


def rewrite(args):
    if args == ["-as", "mkisofs", "-help"]:
        return list(args)

    if args[:2] != ["-as", "mkisofs"]:
        raise ValueError("Unexpected xorriso command")

    if args.count("-o") != 1:
        raise ValueError("Expected one output option")

    output_index = args.index("-o")

    if output_index + 1 >= len(args):
        raise ValueError("Missing output path")

    rational = [
        i for i, arg in enumerate(args)
        if arg in ("-r", "-rational-rock")
    ]

    if len(rational) != 1:
        raise ValueError(
            "Expected one rational Rock Ridge option"
        )

    conflicts = (
        "-uid", "-gid",
        "-file-mode", "-dir-mode",
        "-R", "-rock", "--norock",
        "-no-rock", "-no-rr",
        "-rr_reloc_dir",
        "-chmod", "-chmod_r",
        "-chown", "-chown_r",
        "-chgrp", "-chgrp_r",
        "--",
    )

    for arg in args:
        if any(
            arg == option
            or arg.startswith(option + "=")
            for option in conflicts
        ):
            raise ValueError(
                "Conflicting packaging option: " + arg
            )

    index = rational[0]

    if index != output_index + 2:
        raise ValueError(
            "Unexpected GRUB Rock Ridge option position"
        )

    result = list(args)
    result[index:index + 1] = [
        "-R", "-uid", "0", "-gid", "0"
    ]

    return result


def main():
    try:
        executable = os.environ[
            "LOOM_PACKAGING_XORRISO"
        ]

        if not executable:
            raise ValueError("Empty xorriso executable")

        arguments = rewrite(sys.argv[1:])

        os.execvp(
            executable,
            [executable] + arguments
        )

    except (KeyError, ValueError, OSError) as error:
        print(
            "Loom xorriso adapter refused: " + str(error),
            file=sys.stderr
        )
        return 1


if __name__ == "__main__":
    sys.exit(main())
