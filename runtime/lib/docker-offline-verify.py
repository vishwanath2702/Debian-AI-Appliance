#!/usr/bin/python3
"""Verify and install bundled Docker packages without remote repositories."""

import os
import pwd
import socket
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


def verify(root, cache, install=False):
    if install:
        require(
            os.geteuid() == 0 and root == Path("/"),
            "Installation requires root and live root",
        )
        require(
            {name for _, name in socket.if_nameindex()}
            == {"lo"},
            "Installation requires isolated network",
        )

        for directory in (cache, *cache.parents):
            info = directory.lstat()
            require(
                stat.S_ISDIR(info.st_mode)
                and info.st_uid == 0
                and not info.st_mode & 0o7022,
                f"Untrusted install directory: {directory}",
            )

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
        prefix="loom-docker-verify-", dir="/tmp"
    ) as directory:

        sandbox = Path(directory)

        # APT's unprivileged acquisition user must be
        # able to traverse the temporary directory.
        sandbox.chmod(0o755)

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
            (sandbox / name).chmod(0o755)

        if os.geteuid() == 0:
            account = pwd.getpwnam("_apt")

            for name in ("lists/partial", "archives/partial"):
                partial = sandbox / name
                os.chown(
                    partial, account.pw_uid, account.pw_gid
                )
                partial.chmod(0o700)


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
Dir::Etc::trusted "{sandbox}/absent-trusted.gpg";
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
APT::Get::AllowUnauthenticated "false";
APT::Get::Allow-Downgrades "false";
APT::Get::Download "true";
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
            destination.chmod(0o644)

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

            contents = execute(
                [
                    "/usr/bin/dpkg-deb", "--contents",
                    str(destination),
                ],
                env,
            )

            require(
                contents.returncode == 0,
                f"Invalid Debian archive data: {archive}",
            )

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

        # A successful simulation alone does not establish
        # that APT can acquire the selected local archives.
        result = execute(
            [
                "/usr/bin/apt-get",
                "--yes",
                "--download-only",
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
            "Offline Docker acquisition failed",
        )

        require(
            "unsandboxed as root" not in result.stdout,
            "APT acquisition sandbox fallback",
        )

        require(
            status.read_bytes() == data,
            "Package status changed during acquisition",
        )

        print(
            "OFFLINE_DOCKER_ACQUISITION=PASS",
            flush=True,
        )

        print(
            "OFFLINE_DOCKER_CLOSURE=PASS",
            flush=True,
        )

        if install:
            # Use the same verified archive snapshots and
            # empty repository configuration. Only the
            # actual package state and logs are switched
            # to the installed appliance.
            require(
                status.read_bytes() == data,
                "Package status changed before installation",
            )

            env["HOME"] = "/root"
            env["DEBIAN_FRONTEND"] = "noninteractive"

            print(
                "OFFLINE_DOCKER_INSTALL=STARTING",
                flush=True,
            )

            subprocess.run(
                [
                    "/usr/bin/apt-get",
                    "--yes",
                    "--no-install-recommends",
                    "--no-remove",
                    "-o",
                    "Dir::State::status=/var/lib/dpkg/status",
                    "-o",
                    "Dir::State::extended_states=/var/lib/apt/extended_states",
                    "-o",
                    "Dir::Log=/var/log/apt",
                    "install",
                    *local_archives,
                ],
                env=env,
                stdin=subprocess.DEVNULL,
                check=True,
            )

            for package in sorted(packages):
                result = execute(
                    [
                        "/usr/bin/dpkg-query",
                        "-W",
                        "-f=${Status}",
                        package,
                    ],
                    env,
                )

                require(
                    result.returncode == 0
                    and result.stdout.strip()
                        == "install ok installed",
                    f"Package installation not verified: {package}",
                )

            print(
                "OFFLINE_DOCKER_INSTALL=PASS",
                flush=True,
            )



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
        if len(sys.argv) == 3 and sys.argv[1] == "--install":
            verify(
                Path("/"),
                Path(sys.argv[2]),
                install=True,
            )
            return 0

        if (len(sys.argv) == 4
                and sys.argv[1] == "--build-payload"):
            verify_build_payload(
                Path(sys.argv[2]), Path(sys.argv[3])
            )
            return 0

        require(
            len(sys.argv) == 3,
            "Usage: docker-offline-verify.py ROOTFS CACHE "
            "| --install CACHE "
            "| --build-payload ROOTFS PAYLOAD",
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
