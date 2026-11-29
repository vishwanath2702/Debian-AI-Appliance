#!/usr/bin/python3
"""Verify Docker dependency closure without repositories or installation."""

import os
import re
import sys
import stat
import shutil
import tempfile
import subprocess
from pathlib import Path


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def regular(path):
    metadata = path.lstat()
    require(
        stat.S_ISREG(metadata.st_mode)
        and metadata.st_nlink == 1
        and metadata.st_uid in (0, os.geteuid())
        and not metadata.st_mode & 0o7022
        and path.resolve(strict=True) == path,
        f"Unsafe input: {path}",
    )
    return metadata


def execute(args, env):
    return subprocess.run(
        args,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        timeout=180,
    )


def verify(root, cache):
    require(root.is_absolute(), "Root must be absolute")
    require(cache.is_absolute(), "Cache must be absolute")

    for path in (root, cache):
        require(
            path.is_dir() and path.resolve() == path,
            f"Unsafe directory: {path}",
        )

    status = root / "var/lib/dpkg/status"
    regular(status)

    data = status.read_bytes()
    require(data, "Empty package status")

    architectures = set()

    for paragraph in data.decode("utf-8").split("\n\n"):
        if not re.search(
            r"(?m)^Status: install ok installed$",
            paragraph,
        ):
            continue

        match = re.search(
            r"(?m)^Architecture: (\S+)$",
            paragraph,
        )

        if match and match.group(1) != "all":
            architectures.add(match.group(1))

    require(
        len(architectures) == 1,
        f"Unsupported architecture set: {architectures}",
    )

    architecture = next(iter(architectures))

    require(
        re.fullmatch(r"[a-z0-9-]+", architecture),
        "Invalid architecture",
    )

    archives = sorted(cache.glob("*.deb"))
    require(archives, "Empty Docker archive collection")

    with tempfile.TemporaryDirectory(
        prefix="loom-docker-verify-"
    ) as directory:

        sandbox = Path(directory)

        for name in (
            "lists/partial",
            "archives/partial",
            "sources.list.d",
            "apt.conf.d",
            "preferences.d",
            "trusted.gpg.d",
            "auth.conf.d",
            "packages",
            "logs",
        ):
            (sandbox / name).mkdir(parents=True)

        for name in (
            "sources.list",
            "preferences",
            "extended_states",
            "apt.conf",
            "auth.conf",
        ):
            (sandbox / name).touch()

        (sandbox / "status").write_bytes(data)

        config = sandbox / "isolated.conf"

        config.write_text(f"""
Dir::Etc "{sandbox}";
Dir::Etc::main "{sandbox}/apt.conf";
Dir::Etc::parts "{sandbox}/apt.conf.d";
Dir::Etc::sourcelist "{sandbox}/sources.list";
Dir::Etc::sourceparts "{sandbox}/sources.list.d";
Dir::Etc::preferences "{sandbox}/preferences";
Dir::Etc::preferencesparts "{sandbox}/preferences.d";
Dir::Etc::trustedparts "{sandbox}/trusted.gpg.d";
Dir::Etc::netrc "{sandbox}/auth.conf";
Dir::Etc::netrcparts "{sandbox}/auth.conf.d";
Dir::State "{sandbox}";
Dir::State::status "{sandbox}/status";
Dir::State::lists "{sandbox}/lists";
Dir::State::extended_states "{sandbox}/extended_states";
Dir::Cache "{sandbox}";
Dir::Cache::archives "{sandbox}/archives";
Dir::Cache::pkgcache "";
Dir::Cache::srcpkgcache "";
Dir::Log "{sandbox}/logs";
APT::Architecture "{architecture}";
APT::Architectures {{ "{architecture}"; }};
APT::Install-Recommends "false";
APT::Install-Suggests "false";
APT::Get::Simulate "true";
APT::Get::Download "false";
Debug::NoLocking "true";
Acquire::Retries "0";
""", encoding="utf-8")

        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(sandbox),
            "LC_ALL": "C",
            "APT_CONFIG": str(config),
        }

        packages = set()
        local_archives = []

        for archive in archives:
            before = regular(archive)

            destination = sandbox / "packages" / archive.name
            shutil.copyfile(archive, destination)

            after = regular(archive)

            require(
                (
                    before.st_dev,
                    before.st_ino,
                    before.st_size,
                    before.st_mtime_ns,
                    before.st_ctime_ns,
                ) == (
                    after.st_dev,
                    after.st_ino,
                    after.st_size,
                    after.st_mtime_ns,
                    after.st_ctime_ns,
                ),
                f"Archive changed during verification: {archive}",
            )

            fields = {}

            for field in ("Package", "Version", "Architecture"):
                result = execute(
                    [
                        "/usr/bin/dpkg-deb", "-f",
                        str(destination), field,
                    ],
                    env,
                )

                require(
                    result.returncode == 0,
                    f"Invalid Debian archive: {archive}",
                )

                fields[field] = result.stdout.strip()

            require(
                fields["Architecture"] in (
                    architecture, "all"
                ),
                f"Incompatible package: {archive}",
            )

            require(
                fields["Package"] not in packages,
                f"Duplicate package: {fields['Package']}",
            )

            packages.add(fields["Package"])
            local_archives.append(str(destination))

            print(
                "PACKAGE_VERIFIED="
                + fields["Package"]
                + " "
                + fields["Version"],
                flush=True,
            )

        require(
            {"docker.io", "docker-cli"} <= packages,
            "Required Docker packages missing",
        )

        result = execute(
            [
                "/usr/bin/apt-get",
                "--simulate",
                "--no-download",
                "--no-install-recommends",
                "--no-remove",
                "install",
                *local_archives,
            ],
            env,
        )

        print(result.stdout, flush=True)

        require(
            result.returncode == 0,
            "Offline Docker dependency closure failed",
        )

        require(
            status.read_bytes() == data,
            "Package status changed during verification",
        )

        print("OFFLINE_DOCKER_CLOSURE=PASS", flush=True)



def verify_build_payload(root, payload):
    require(
        payload.is_absolute()
        and payload.is_dir()
        and payload.resolve() == payload,
        "Unsafe build payload directory",
    )

    config = payload / "config/pragna.conf"
    regular(config)

    require(
        config.stat().st_size <= 1024 * 1024,
        "Oversized appliance configuration",
    )

    assignments = [
        line.strip()
        for line in config.read_text(
            encoding="utf-8"
        ).splitlines()
        if re.match(
            r"^\s*(?:export\s+)?DAIA_ENABLE_DOCKER\s*=",
            line,
        )
    ]

    require(
        len(assignments) == 1
        and assignments[0] in (
            'DAIA_ENABLE_DOCKER="true"',
            'DAIA_ENABLE_DOCKER="false"',
        ),
        "Invalid Docker flag",
    )

    if assignments[0] == 'DAIA_ENABLE_DOCKER="false"':
        print(
            "OFFLINE_DOCKER_CLOSURE=DISABLED",
            flush=True,
        )
        return

    verify(root, payload / "payload/packages/docker")


def main():
    try:
        if (len(sys.argv) == 4
                and sys.argv[1] == "--build-payload"):
            verify_build_payload(
                Path(sys.argv[2]), Path(sys.argv[3])
            )
            return 0

        require(
            len(sys.argv) == 3,
            "Usage: docker-offline-verify.py ROOTFS CACHE",
        )

        verify(Path(sys.argv[1]), Path(sys.argv[2]))
        return 0

    except Exception as error:
        print(
            f"OFFLINE_DOCKER_CLOSURE=FAIL: {error}",
            file=sys.stderr,
            flush=True,
        )
        return 1


if __name__ == "__main__":
    sys.exit(main())
