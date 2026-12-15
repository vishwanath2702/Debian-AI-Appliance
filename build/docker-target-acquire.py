#!/usr/bin/python3
"""Acquire Docker packages using isolated target APT state."""

import hashlib
import os
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlsplit


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def safe_directory(path):
    path = Path(path)
    require(path.is_absolute(), "Absolute directory required")
    require(path.is_dir(), f"Missing directory: {path}")
    require(path.resolve(strict=True) == path,
            f"Noncanonical directory: {path}")
    require(not any(c in str(path) for c in '"\\\n\r'),
            f"Unsafe APT path: {path}")
    return path


def identity(info):
    return (
        info.st_dev, info.st_ino, info.st_mode,
        info.st_uid, info.st_gid, info.st_nlink,
        info.st_size, info.st_mtime_ns, info.st_ctime_ns,
    )


def read_regular(path):
    path = Path(path)
    require(path.resolve(strict=True) == path,
            f"Noncanonical file: {path}")

    before = path.lstat()

    require(stat.S_ISREG(before.st_mode),
            f"Not a regular file: {path}")
    require(before.st_nlink == 1,
            f"Hardlinked file: {path}")
    require(before.st_uid in (0, os.geteuid()),
            f"Untrusted owner: {path}")
    require(not before.st_mode & 0o7022,
            f"Unsafe file mode: {path}")

    fd = os.open(
        path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC
    )

    with os.fdopen(fd, "rb") as stream:
        require(identity(os.fstat(stream.fileno())) ==
                identity(before), f"File changed: {path}")

        data = stream.read()

        require(identity(os.fstat(stream.fileno())) ==
                identity(before), f"File changed: {path}")

    require(identity(path.lstat()) == identity(before),
            f"File replaced: {path}")

    return data


def target_architecture(status):
    architectures = set()

    for paragraph in status.decode("utf-8").split("\n\n"):
        if "Status: install ok installed" not in paragraph.splitlines():
            continue

        for line in paragraph.splitlines():
            if line.startswith("Architecture: "):
                architecture = line.split(": ", 1)[1]

                if architecture != "all":
                    architectures.add(architecture)

    require(len(architectures) == 1,
            f"Ambiguous target architecture: {architectures}")

    architecture = architectures.pop()

    require(re.fullmatch(r"[a-z0-9][a-z0-9-]*", architecture),
            "Invalid architecture")

    return architecture


def repository_lines(data):
    repositories = []

    for line in data.decode("utf-8").splitlines():
        line = line.split("#", 1)[0].strip()

        if not line:
            continue

        fields = line.split()

        require(len(fields) >= 4 and fields[0] == "deb",
                f"Unsupported repository declaration: {line}")

        url = urlsplit(fields[1])

        require(
            url.scheme == "https"
            and url.hostname in (
                "deb.debian.org", "security.debian.org"
            )
            and url.netloc == url.hostname
            and url.path.rstrip("/") in (
                "/debian", "/debian-security"
            )
            and not url.query
            and not url.fragment,
            f"Unapproved repository: {fields[1]}",
        )

        for field in fields[2:]:
            require(
                re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", field),
                f"Invalid repository field: {field}",
            )

        repositories.append(" ".join(fields))

    return repositories



def deb822_repository_lines(data, architecture):
    repositories = []

    allowed = {
        "types", "uris", "suites", "components",
        "signed-by", "architectures", "enabled",
    }

    for paragraph in re.split(
        r"\n[ \t]*\n", data.decode("utf-8")
    ):
        fields = {}

        for line in paragraph.splitlines():
            if not line.strip() or line.lstrip().startswith("#"):
                continue

            require(
                not line[0].isspace() and ":" in line,
                "Unsupported Deb822 continuation",
            )

            key, value = line.split(":", 1)
            key = key.lower()

            require(key in allowed and key not in fields,
                    f"Unsupported Deb822 field: {key}")

            fields[key] = value.strip()

        if not fields:
            continue

        require(fields.get("enabled", "yes") in ("yes", "no"),
                "Invalid Deb822 Enabled field")

        if fields.get("enabled") == "no":
            continue

        require(fields.get("types") == "deb",
                "Only binary Debian repositories supported")

        require(
            fields.get("signed-by") in (
                "/usr/share/keyrings/debian-archive-keyring.gpg",
                "/usr/share/keyrings/debian-archive-keyring.pgp",
            ),
            "Unapproved Deb822 signing keyring",
        )

        require(
            fields.get("architectures", architecture).split()
            == [architecture],
            "Unsupported Deb822 architectures",
        )

        for key in ("uris", "suites", "components"):
            require(fields.get(key), f"Missing Deb822 field: {key}")

        for uri in fields["uris"].split():
            for suite in fields["suites"].split():
                require(
                    suite in (
                        "trixie", "trixie-updates",
                        "trixie-security", "trixie-backports",
                    ),
                    f"Unapproved Deb822 suite: {suite}",
                )

                line = (
                    f"deb {uri} {suite} "
                    + fields["components"]
                )

                repositories.extend(
                    repository_lines(line.encode("utf-8"))
                )

    return repositories


def prepare(root, sandbox, archives):
    root = safe_directory(root)
    sandbox = safe_directory(sandbox)
    archives = safe_directory(archives)

    require(root != Path("/"), "Host root is prohibited")
    require(not any(sandbox.iterdir()), "Sandbox is not empty")
    require(not any(archives.iterdir()), "Archive staging is not empty")
    require(sandbox != archives, "Overlapping APT directories")

    status = read_regular(root / "var/lib/dpkg/status")
    architecture = target_architecture(status)

    arch_file = root / "var/lib/dpkg/arch"

    if os.path.lexists(arch_file):
        declared = read_regular(arch_file).decode().split()
        require(declared == [architecture],
                "Target architecture declaration mismatch")

    apt = safe_directory(root / "etc/apt")
    sources = apt / "sources.list"
    repositories = []

    if os.path.lexists(sources):
        repositories.extend(repository_lines(read_regular(sources)))

    sourceparts = apt / "sources.list.d"

    if os.path.lexists(sourceparts):
        safe_directory(sourceparts)

        for source in sorted(sourceparts.iterdir()):
            if source.suffix == ".sources":
                repositories.extend(
                    deb822_repository_lines(
                        read_regular(source), architecture
                    )
                )

            if source.suffix == ".list":
                repositories.extend(
                    repository_lines(read_regular(source))
                )

    require(repositories, "No approved target repositories")

    keyring_dir = safe_directory(root / "usr/share/keyrings")
    keyring = None

    for name in (
        "debian-archive-keyring.pgp",
        "debian-archive-keyring.gpg",
    ):
        candidate = keyring_dir / name

        if os.path.lexists(candidate):
            keyring = candidate
            break

    require(keyring is not None, "Target Debian keyring missing")

    keyring_data = read_regular(keyring)
    require(keyring_data, "Empty Debian keyring")

    for directory in (
        "apt.conf.d", "sources.list.d",
        "preferences.d", "trusted.gpg.d",
        "auth.conf.d", "lists/partial", "logs",
    ):
        (sandbox / directory).mkdir(
            parents=True, exist_ok=False
        )

    for name in (
        "apt.conf", "auth.conf", "extended_states",
        "preferences",
    ):
        (sandbox / name).touch()

    (sandbox / "status").write_bytes(status)

    (sandbox / "sources.list").write_text(
        "\n".join(dict.fromkeys(repositories)) + "\n",
        encoding="utf-8",
    )

    # APT expects binary OpenPGP keyrings with a .gpg suffix.
    (sandbox / "trusted.gpg.d/debian-archive.gpg").write_bytes(
        keyring_data
    )

    preferences = apt / "preferences"

    if os.path.lexists(preferences):
        (sandbox / "preferences").write_bytes(
            read_regular(preferences)
        )

    preferenceparts = apt / "preferences.d"

    if os.path.lexists(preferenceparts):
        safe_directory(preferenceparts)

        for source in sorted(preferenceparts.iterdir()):
            require(
                re.fullmatch(
                    r"[A-Za-z0-9_-]+(?:\.pref)?", source.name
                ),
                f"Unsupported preference filename: {source}",
            )

            (sandbox / "preferences.d" / source.name).write_bytes(
                read_regular(source)
            )

    settings = {
        "Dir::Etc": str(sandbox),
        "Dir::Etc::main": str(sandbox / "apt.conf"),
        "Dir::Etc::parts": str(sandbox / "apt.conf.d"),
        "Dir::Etc::sourcelist": str(sandbox / "sources.list"),
        "Dir::Etc::sourceparts": str(sandbox / "sources.list.d"),
        "Dir::Etc::preferences": str(sandbox / "preferences"),
        "Dir::Etc::preferencesparts": str(sandbox / "preferences.d"),
        "Dir::Etc::trusted": str(sandbox / "absent-trusted.gpg"),
        "Dir::Etc::trustedparts": str(sandbox / "trusted.gpg.d"),
        "Dir::Etc::netrc": str(sandbox / "auth.conf"),
        "Dir::Etc::netrcparts": str(sandbox / "auth.conf.d"),
        "Dir::State": str(sandbox),
        "Dir::State::status": str(sandbox / "status"),
        "Dir::State::lists": str(sandbox / "lists"),
        "Dir::State::extended_states": str(sandbox / "extended_states"),
        "Dir::Cache": str(sandbox),
        "Dir::Cache::archives": str(archives),
        "Dir::Cache::pkgcache": "",
        "Dir::Cache::srcpkgcache": "",
        "Dir::Log": str(sandbox / "logs"),
        "APT::Architecture": architecture,
        "APT::Install-Recommends": "false",
        "APT::Install-Suggests": "false",
        "APT::Get::AllowUnauthenticated": "false",
        "APT::Update::Error-Mode": "any",
        "Acquire::AllowInsecureRepositories": "false",
        "Acquire::AllowWeakRepositories": "false",
        "Acquire::AllowDowngradeToInsecureRepositories": "false",
        "Acquire::Check-Valid-Until": "true",
        "Acquire::Check-Date": "true",
        "Acquire::https::Verify-Peer": "true",
        "Acquire::https::Verify-Host": "true",
        "Acquire::Languages": "none",
        "Acquire::Retries": "2",
        "Acquire::http::Timeout": "60",
        "Acquire::https::Timeout": "60",
    }

    config = sandbox / "isolated.conf"

    config.write_text(
        "".join(f'{key} "{value}";\n'
                for key, value in settings.items())
        + f'APT::Architectures {{ "{architecture}"; }};\n',
        encoding="utf-8",
    )

    environment = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(sandbox),
        "LC_ALL": "C",
        "APT_CONFIG": str(config),
    }

    print(f"TARGET_ARCHITECTURE={architecture}", flush=True)

    for repository in dict.fromkeys(repositories):
        print(f"TARGET_REPOSITORY={repository}", flush=True)

    print(
        "TARGET_KEYRING_SHA256="
        + hashlib.sha256(keyring_data).hexdigest(),
        flush=True,
    )

    return environment, status


def acquire(root, archives):
    require(os.geteuid() != 0,
            "Acquisition must not run as root")

    root = safe_directory(root)
    archives = safe_directory(archives)

    with tempfile.TemporaryDirectory(
        prefix="loom-docker-acquire-"
    ) as temporary:
        sandbox = Path(temporary)

        environment, status = prepare(
            root, sandbox, archives
        )

        subprocess.run(
            ["/usr/bin/apt-get", "update"],
            env=environment,
            stdin=subprocess.DEVNULL,
            check=True,
            timeout=1800,
        )

        subprocess.run(
            [
                "/usr/bin/apt-get",
                "--download-only", "--yes",
                "--no-install-recommends", "--no-remove",
                "install", "docker.io", "docker-cli",
            ],
            env=environment,
            stdin=subprocess.DEVNULL,
            check=True,
            timeout=3600,
        )

        require(
            read_regular(root / "var/lib/dpkg/status") == status,
            "Target package state changed during acquisition",
        )

    print("TARGET_DOCKER_ACQUISITION=PASS", flush=True)




def acquire_build_payload(root, payload):
    import shutil

    root = safe_directory(root)
    payload = safe_directory(payload)

    require(root != Path("/"), "Host root prohibited")

    config = read_regular(payload / "config/pragna.conf")

    flags = re.findall(
        rb'(?m)^DAIA_ENABLE_DOCKER="(true|false)"$',
        config,
    )

    require(len(flags) == 1, "Invalid Docker configuration")

    if flags[0] == b"false":
        print("DOCKER_TARGET_ACQUISITION=DISABLED", flush=True)
        return

    parent = payload / "payload/packages"
    parent.mkdir(parents=True, exist_ok=True)
    safe_directory(parent)

    destination = parent / "docker"

    require(not destination.is_symlink(),
            "Unsafe Docker destination")

    verifier = payload / "lib/docker-offline-verify.py"
    read_regular(verifier)

    with tempfile.TemporaryDirectory(
        prefix=".docker-target-", dir=parent
    ) as temporary:
        staging = Path(temporary) / "archives"
        staging.mkdir()

        acquire(root, staging)

        for name in ("lock", "partial"):
            item = staging / name
            if item.is_dir() and not item.is_symlink():
                shutil.rmtree(item)
            elif item.exists():
                item.unlink()

        archives = sorted(staging.glob("*.deb"))

        require(archives, "No Docker archives acquired")
        require(set(staging.iterdir()) == set(archives),
                "Unexpected acquisition output")

        for archive in archives:
            read_regular(archive)
            archive.chmod(0o644)

        staging.chmod(0o755)

        subprocess.run(
            [
                "/usr/bin/python3", "-I", "-B", "-u",
                str(verifier), str(root), str(staging),
            ],
            stdin=subprocess.DEVNULL,
            check=True,
        )

        backup = Path(temporary) / "previous"

        if destination.exists():
            safe_directory(destination)
            destination.rename(backup)

        try:
            staging.rename(destination)
        except BaseException:
            if backup.exists():
                backup.rename(destination)
            raise

    print("DOCKER_TARGET_PAYLOAD=PASS", flush=True)


if __name__ == "__main__":
    try:
        if len(sys.argv) == 4 and sys.argv[1] == "--build-payload":
            acquire_build_payload(
                Path(sys.argv[2]), Path(sys.argv[3])
            )
        else:
            require(len(sys.argv) == 3,
                    "Usage: docker-target-acquire.py ROOTFS ARCHIVES")

            acquire(Path(sys.argv[1]), Path(sys.argv[2]))

    except Exception as error:
        print(f"ACQUISITION_FAILED={error}", file=sys.stderr)
        sys.exit(1)
