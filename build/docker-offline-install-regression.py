#!/usr/bin/python3
"""Real offline Docker installation regression.

Run as an ordinary development user:

    python3 -B -u build/docker-offline-install-regression.py \
        --rootfs ABSOLUTE_ROOTFS \
        --archives ABSOLUTE_ARCHIVE_DIRECTORY \
        --manifest ABSOLUTE_SHA256_MANIFEST \
        --work-parent ABSOLUTE_PRIVATE_WORK_DIRECTORY

Requires a trusted, freshly provisioned Debian rootfs without
Docker installed, a verified archive collection, rsync,
Bubblewrap and sudo.

Installs packages only into a disposable rootfs clone.
Service startup is suppressed and external networking
is isolated. The clone and logs are retained for inspection.

This is a privileged integration regression for trusted
build inputs, not a sandbox for arbitrary untrusted packages.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from datetime import datetime

os.umask(0o077)

REPO = Path(__file__).resolve().parents[1]

HELPER = REPO / "runtime/lib/docker-offline-verify.py"

INNER = '\nimport os\nimport sys\nimport stat\nimport json\nimport socket\nimport shutil\nimport hashlib\nimport subprocess\nfrom pathlib import Path\n\nos.umask(0o022)\n\nCFG = json.loads(sys.argv[1])\n\nHELPER = Path("/tmp/loom-offline-helper.py")\nINPUT = Path("/tmp/loom-docker-input")\nTEST = Path("/opt/loom-docker-regression")\nCACHE = TEST / "packages"\nSTATUS = Path("/var/lib/dpkg/status")\n\ndef log(message):\n    print(message, flush=True)\n\ndef guard(condition, message):\n    if not condition:\n        raise RuntimeError("GUARD STOP: " + message)\n    log("PASS: " + message)\n\ndef digest(path):\n    with Path(path).open("rb") as f:\n        return hashlib.file_digest(f, "sha256").hexdigest()\n\ndef command(args, expected=0, timeout=180):\n    args = list(map(str, args))\n\n    log("COMMAND: " + " ".join(args))\n\n    result = subprocess.run(\n        args,\n        stdin=subprocess.DEVNULL,\n        stdout=subprocess.PIPE,\n        stderr=subprocess.STDOUT,\n        text=True,\n        errors="replace",\n        timeout=timeout\n    )\n\n    log(result.stdout)\n    log(f"COMMAND_EXIT={result.returncode}")\n\n    guard(\n        result.returncode == expected,\n        "Expected command exit"\n    )\n\n    return result.stdout\n\ndef installed():\n    result = subprocess.check_output(\n        [\n            "/usr/bin/dpkg-query", "-W",\n            "-f=${Package}\\t${Version}\\t${db:Status-Status}\\n"\n        ],\n        text=True\n    )\n\n    packages = {}\n\n    for line in result.splitlines():\n        name, version, status = line.split("\\t")\n\n        if status == "installed":\n            guard_unique = name not in packages\n\n            if not guard_unique:\n                raise RuntimeError(\n                    "Duplicate installed package: " + name\n                )\n\n            packages[name] = version\n\n    return packages\n\ndef invoke(expected):\n    return command(\n        [\n            "/usr/bin/python3", "-I", "-B", "-u",\n            str(HELPER), "--install", str(CACHE)\n        ],\n        expected=expected,\n        timeout=300\n    )\n\nlog("\\n=== ISOLATION VERIFICATION ===")\n\nguard(\n    os.geteuid() == 0,\n    "Privileged disposable environment"\n)\n\nroot = os.stat("/")\n\nguard(\n    [root.st_dev, root.st_ino] == CFG["clone_identity"],\n    "Root filesystem is the exact disposable clone"\n)\n\nguard(\n    {name for _, name in socket.if_nameindex()} == {"lo"},\n    "No external network interfaces"\n)\n\nguard(\n    not Path("/run/systemd/private").exists()\n    and not Path("/run/docker.sock").exists(),\n    "No host systemd or Docker socket"\n)\n\nguard(\n    not Path("/dev/sda").exists()\n    and not Path("/dev/nvme0n1").exists(),\n    "No host storage devices exposed"\n)\n\nguard(\n    digest(STATUS) == CFG["database_hash"],\n    "Exact target Debian package baseline"\n)\n\nguard(\n    digest(HELPER) == CFG["helper_hash"],\n    "Exact corrected installation helper"\n)\n\ncommand(["/usr/bin/apt-get", "--version"])\n\nlog("\\n=== PREVENT SERVICE STARTUP IN CLONE ===")\n\npolicy = Path("/usr/sbin/policy-rc.d")\n\nguard(\n    not policy.is_symlink(),\n    "No symlink at clone service policy path"\n)\n\nif policy.exists():\n    guard(\n        stat.S_ISREG(policy.lstat().st_mode),\n        "Existing clone service policy is regular"\n    )\n\n    backup = Path("/tmp/original-policy-rc.d")\n    shutil.copy2(policy, backup)\n\n    log("Original clone service policy preserved")\n\npolicy.write_text("#!/bin/sh\\nexit 101\\n")\npolicy.chmod(0o755)\n\ncommand([str(policy)], expected=101)\n\nlog("CLONE_SERVICE_STARTUP=DENIED")\n\nlog("\\n=== VERIFIED ARCHIVE STAGING ===")\n\nguard(\n    not os.path.lexists(TEST),\n    "Fresh isolated test directory"\n)\n\nCACHE.mkdir(parents=True, mode=0o755)\n\nexpected_archives = CFG["archives"]\n\nguard(\n    set(expected_archives)\n    == {p.name for p in INPUT.glob("*.deb")},\n    "Exact archive inventory"\n)\n\nversions = {}\npaths = {}\n\nfor name, checksum in sorted(expected_archives.items()):\n\n    source = INPUT / name\n    destination = CACHE / name\n\n    guard(\n        digest(source) == checksum,\n        "Input archive: " + name\n    )\n\n    shutil.copyfile(source, destination)\n\n    destination.chmod(0o644)\n\n    guard(\n        digest(destination) == checksum,\n        "Staged archive: " + name\n    )\n\n    package = subprocess.check_output(\n        [\n            "/usr/bin/dpkg-deb", "-f",\n            str(destination), "Package"\n        ],\n        text=True\n    ).strip()\n\n    version = subprocess.check_output(\n        [\n            "/usr/bin/dpkg-deb", "-f",\n            str(destination), "Version"\n        ],\n        text=True\n    ).strip()\n\n    guard(\n        package not in versions,\n        "Unique package: " + package\n    )\n\n    versions[package] = version\n    paths[package] = destination\n\nbaseline = installed()\nbaseline_hash = digest(STATUS)\n\nguard(\n    all(\n        package not in baseline\n        for package in (\n            "docker.io", "docker-cli", "containerd"\n        )\n    ),\n    "Fresh Docker installation required"\n)\n\nnew_packages = set(versions) - set(baseline)\n\nguard(\n    bool(new_packages),\n    "Expected non-empty new package set"\n)\n\nguard(\n    all(\n        baseline[package] == version\n        for package, version in versions.items()\n        if package in baseline\n    ),\n    "Already installed dependencies match bundled versions"\n)\n\nlog(f"BASELINE_INSTALLED_PACKAGES={len(baseline)}")\nlog(f"EXPECTED_NEW_PACKAGES={sorted(new_packages)}")\n\nlog("\\n=== NEGATIVE TEST 1: MISSING DOCKER CLI ===")\n\narchive = paths["docker-cli"]\nheld = TEST / archive.name\narchive.rename(held)\n\ntry:\n    result = invoke(1)\n\n    guard(\n        "Required Docker packages missing" in result,\n        "Missing Docker CLI rejected"\n    )\n\n    guard(\n        digest(STATUS) == baseline_hash,\n        "Package database unchanged"\n    )\n\nfinally:\n    held.rename(archive)\n\nlog("MISSING_DOCKER_CLI_TEST=PASS")\n\nguard(\n    "runc" not in baseline,\n    "Required dependency absent before negative test"\n)\n\nlog("\\n=== NEGATIVE TEST 2: MISSING DEPENDENCY ===")\n\narchive = paths["runc"]\nheld = TEST / archive.name\narchive.rename(held)\n\ntry:\n    result = invoke(1)\n\n    guard(\n        "Offline Docker dependency closure failed" in result,\n        "Missing required dependency rejected"\n    )\n\n    guard(\n        digest(STATUS) == baseline_hash,\n        "Package database unchanged"\n    )\n\nfinally:\n    held.rename(archive)\n\nlog("MISSING_DEPENDENCY_TEST=PASS")\n\nlog("\\n=== NEGATIVE TEST 3: CORRUPTED ARCHIVE ===")\n\nbad = CACHE / "invalid-regression.deb"\nbad.write_bytes(b"not a Debian package\\n")\nbad.chmod(0o644)\n\ntry:\n    result = invoke(1)\n\n    guard(\n        "Invalid Debian archive" in result,\n        "Malformed archive rejected"\n    )\n\n    guard(\n        digest(STATUS) == baseline_hash,\n        "Package database unchanged"\n    )\n\nfinally:\n    bad.unlink()\n\nlog("CORRUPTED_ARCHIVE_TEST=PASS")\n\nlog("\\n=== REAL OFFLINE DOCKER INSTALLATION ===")\n\nresult = invoke(0)\n\nfor marker in (\n    "OFFLINE_DOCKER_ACQUISITION=PASS",\n    "OFFLINE_DOCKER_CLOSURE=PASS",\n    "OFFLINE_DOCKER_INSTALL=PASS"\n):\n    guard(marker in result, marker)\n\nguard(\n    "unsandboxed as root" not in result,\n    "No APT root acquisition fallback"\n)\n\nafter = installed()\n\nguard(\n    set(after) - set(baseline) == new_packages,\n    "Exactly the expected new packages installed"\n)\n\nguard(\n    set(baseline) <= set(after),\n    "No pre-existing package removed"\n)\n\nguard(\n    all(after[name] == version\n        for name, version in baseline.items()),\n    "No pre-existing package upgraded or downgraded"\n)\n\nfor package, version in sorted(versions.items()):\n    guard(\n        after.get(package) == version,\n        f"Installed version: {package} {version}"\n    )\n\naudit = command(["/usr/bin/dpkg", "--audit"])\n\nguard(\n    not audit.strip(),\n    "No incomplete package configuration"\n)\n\ncommand(["/usr/bin/docker", "--version"])\ncommand(["/usr/bin/containerd", "--version"])\ncommand(["/usr/sbin/runc", "--version"])\n\nlog(f"FINAL_INSTALLED_PACKAGES={len(after)}")\nlog("REAL_OFFLINE_INSTALLATION=PASS")\n\nlog("\\n=== REPEAT INSTALLATION REGRESSION ===")\n\nresult = invoke(0)\n\nguard(\n    "OFFLINE_DOCKER_INSTALL=PASS" in result,\n    "Repeated installation completes"\n)\n\nguard(\n    "unsandboxed as root" not in result,\n    "Repeat acquisition sandbox preserved"\n)\n\nguard(\n    installed() == after,\n    "Installed package inventory unchanged on repeat"\n)\n\naudit = command(["/usr/bin/dpkg", "--audit"])\n\nguard(\n    not audit.strip(),\n    "Repeated installation leaves clean package database"\n)\n\nlog("REPEAT_INSTALLATION=PASS")\n\nlog("\\n=== FINAL CLONE INTEGRITY ===")\n\nfor name, checksum in expected_archives.items():\n    guard(\n        digest(CACHE / name) == checksum,\n        "Staged archive preserved: " + name\n    )\n\nguard(\n    not Path("/run/docker.sock").exists(),\n    "No Docker daemon socket created in regression"\n)\n\nlog("CLONE_PACKAGE_ACCEPTANCE=PASS")\nlog("DOCKER_DAEMON_ACCEPTANCE=PENDING")\nlog("PHYSICAL_FIRSTBOOT_ACCEPTANCE=PENDING")\n'

def log(message):
    print(
        f"[{datetime.now().astimezone().isoformat(timespec='seconds')}] "
        f"{message}",
        flush=True
    )

def require(condition, message):
    if not condition:
        raise RuntimeError(message)
    log("PASS: " + message)

def digest(path):
    with Path(path).open("rb") as handle:
        return hashlib.file_digest(
            handle, "sha256"
        ).hexdigest()

def directory(path):
    require(
        path.is_absolute()
        and path.is_dir()
        and path.resolve(strict=True) == path,
        f"Canonical directory: {path}"
    )
    return path

def regular(path):
    metadata = path.lstat()

    require(
        stat.S_ISREG(metadata.st_mode)
        and metadata.st_nlink == 1
        and metadata.st_uid in (0, os.getuid())
        and not metadata.st_mode & 0o7022
        and path.resolve(strict=True) == path,
        f"Trusted regular file: {path}"
    )

def mounted_under(path):
    results = []

    for line in Path(
        "/proc/self/mountinfo"
    ).read_text().splitlines():

        target = Path(re.sub(
            r"\\([0-7]{3})",
            lambda match: chr(int(match.group(1), 8)),
            line.split()[4]
        ))

        if target == path or path in target.parents:
            results.append(str(target))

    return results

def manifest_read(path):
    regular(path)

    archives = {}

    for line in path.read_text().splitlines():

        checksum, name = line.split("  ", 1)

        require(
            re.fullmatch(r"[a-f0-9]{64}", checksum)
            and re.fullmatch(
                r"[A-Za-z0-9_.+~:%-]+\.deb", name
            )
            and name not in archives,
            "Valid unique archive manifest entry"
        )

        archives[name] = checksum

    require(bool(archives), "Non-empty archive manifest")

    return archives

def execute(args, timeout=1800, progress=False):
    started = time.monotonic()
    last = 0
    output = []

    process = subprocess.Popen(
        [
            "/usr/bin/timeout", "--kill-after=20s",
            str(timeout), *map(str, args)
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        bufsize=1
    )

    try:
        for line in process.stdout:
            message = line.rstrip()

            # rsync can emit one progress update per file.
            # Preserve meaningful live transfer measurements
            # without generating a 130,000-line report.
            if progress and re.match(
                r"^\s*[\d,]+\s+\d+%", message
            ):
                now = time.monotonic()

                if now-last >= 2 or "100%" in message:
                    if now-last >= 2:
                        log(message)
                        last = now

                continue

            print(message, flush=True)
            output.append(message)

        code = process.wait()

    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=30)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()

        process.stdout.close()

    log(f"COMMAND_EXIT={code}")
    log(
        f"COMMAND_SECONDS="
        f"{time.monotonic()-started:.1f}"
    )

    require(code == 0, "Regression command completed")

    return "\n".join(output)

def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter
    )

    for name in (
        "rootfs", "archives",
        "manifest", "work-parent"
    ):
        parser.add_argument(
            "--" + name,
            type=Path,
            required=True
        )

    options = parser.parse_args()

    require(
        os.getuid() == os.geteuid() != 0,
        "Ordinary non-root development user"
    )

    source = directory(options.rootfs)
    cache = directory(options.archives)
    parent = directory(options.work_parent)

    require(
        source != Path("/")
        and source.stat().st_uid == 0
        and not source.stat().st_mode & 0o7022,
        "Trusted non-host source rootfs"
    )

    require(
        parent.stat().st_uid == os.getuid()
        and stat.S_IMODE(parent.stat().st_mode) == 0o700,
        "Private regression workspace parent"
    )

    for first, second in (
        (source, cache),
        (source, parent),
        (cache, parent)
    ):
        require(
            first != second
            and first not in second.parents
            and second not in first.parents,
            "Non-overlapping regression inputs"
        )

    require(
        not mounted_under(source),
        "Source rootfs has no nested mounts"
    )

    require(
        (source / "etc/os-release").is_file()
        and (source / "usr/bin/apt-get").is_file(),
        "Debian rootfs runtime files present"
    )

    database = source / "var/lib/dpkg/status"
    host_database = Path("/var/lib/dpkg/status")

    regular(database)
    regular(HELPER)

    archives = manifest_read(options.manifest)

    require(
        set(archives)
        == {p.name for p in cache.glob("*.deb")},
        "Exact archive collection"
    )

    protected = {
        database: digest(database),
        host_database: digest(host_database),
        HELPER: digest(HELPER),
        options.manifest: digest(options.manifest)
    }

    for name, checksum in archives.items():
        archive = cache / name

        regular(archive)

        require(
            digest(archive) == checksum,
            "Archive SHA-256: " + name
        )

        protected[archive] = checksum

    require(
        shutil.disk_usage(parent).free >= 15 * 1024**3,
        "At least 15 GiB free for disposable rootfs"
    )

    for tool in (
        "/usr/bin/bwrap",
        "/usr/bin/rsync",
        "/usr/bin/sudo",
        "/usr/bin/timeout"
    ):
        require(
            os.access(tool, os.X_OK),
            "Required executable: " + tool
        )

    workspace = Path(tempfile.mkdtemp(
        prefix="docker-install-regression-",
        dir=parent
    ))

    clone = workspace / "rootfs"
    clone.mkdir(mode=0o700)

    snapshot = workspace / "docker-offline-verify.py"
    snapshot.write_bytes(HELPER.read_bytes())

    require(
        digest(snapshot) == protected[HELPER],
        "Exact helper snapshot"
    )

    (workspace / "inner.py").write_text(INNER)

    log(f"REGRESSION_WORKSPACE={workspace}")

    try:
        log("=== VISIBLE SUDO AUTHENTICATION ===")

        with open(
            "/dev/tty", "r+b", buffering=0
        ) as terminal:

            result = subprocess.run(
                ["/usr/bin/sudo", "-v"],
                stdin=terminal,
                stdout=terminal,
                stderr=terminal,
                timeout=120
            )

        require(
            result.returncode == 0,
            "Sudo authentication completed"
        )

        log("=== CLONE TRUSTED DEBIAN ROOTFS ===")

        execute([
            "/usr/bin/sudo", "-n", "--",
            "/usr/bin/rsync",
            "--archive",
            "--hard-links",
            "--acls",
            "--xattrs",
            "--numeric-ids",
            "--one-file-system",
            "--no-inc-recursive",
            "--info=progress2,stats2",
            "--outbuf=L",
            "--",
            str(source) + "/",
            str(clone) + "/"
        ], progress=True)

        require(
            digest(clone / "var/lib/dpkg/status")
            == protected[database],
            "Exact cloned package database"
        )

        info = clone.stat()

        require(
            info.st_uid == 0
            and not info.st_mode & 0o7022
            and not mounted_under(clone),
            "Trusted disposable clone"
        )

        configuration = {
            "clone_identity": [
                info.st_dev, info.st_ino
            ],
            "database_hash": protected[database],
            "helper_hash": protected[HELPER],
            "archives": archives
        }

        (workspace / "configuration.json").write_text(
            json.dumps(configuration, indent=2) + "\n"
        )

        log("=== ISOLATED REAL PACKAGE INSTALLATION ===")

        command = [
            "/usr/bin/sudo", "-n", "--",
            "/usr/bin/bwrap",
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--unshare-uts",
            "--die-with-parent",
            "--new-session",
            "--bind", str(clone), "/",
            "--proc", "/proc",
            "--dev", "/dev",
            "--tmpfs", "/run",
            "--tmpfs", "/tmp",
            "--tmpfs", "/sys",
            "--ro-bind", str(snapshot),
            "/tmp/loom-offline-helper.py",
            "--ro-bind", str(cache),
            "/tmp/loom-docker-input",
            "--clearenv",
            "--setenv", "PATH",
            "/usr/bin:/bin:/usr/sbin:/sbin",
            "--setenv", "HOME", "/root",
            "--setenv", "LC_ALL", "C",
            "--setenv", "DEBIAN_FRONTEND",
            "noninteractive",
            "--chdir", "/",
            "--cap-drop", "ALL"
        ]

        for capability in (
            "CAP_CHOWN",
            "CAP_DAC_OVERRIDE",
            "CAP_FOWNER",
            "CAP_FSETID",
            "CAP_SETUID",
            "CAP_SETGID",
            "CAP_SETFCAP",
            "CAP_SYS_CHROOT",
            "CAP_KILL"
        ):
            command.extend([
                "--cap-add", capability
            ])

        command.extend([
            "--",
            "/usr/bin/python3",
            "-I", "-B", "-u",
            "-c", INNER,
            json.dumps(configuration)
        ])

        result = execute(command)

        (workspace / "installation-report.txt").write_text(
            result + "\n"
        )

        for marker in (
            "MISSING_DOCKER_CLI_TEST=PASS",
            "MISSING_DEPENDENCY_TEST=PASS",
            "CORRUPTED_ARCHIVE_TEST=PASS",
            "REAL_OFFLINE_INSTALLATION=PASS",
            "REPEAT_INSTALLATION=PASS",
            "CLONE_PACKAGE_ACCEPTANCE=PASS"
        ):
            require(
                marker in result.splitlines(),
                marker
            )

    finally:
        log("=== PROTECTED INPUT VERIFICATION ===")

        for path, checksum in protected.items():
            require(
                digest(path) == checksum,
                "Preserved: " + str(path)
            )

        require(
            not mounted_under(source)
            and not mounted_under(clone),
            "No remaining workspace mounts"
        )

        log(f"RETAINED_REGRESSION_ROOTFS={clone}")

    log("PERMANENT_DOCKER_INSTALL_REGRESSION=PASS")
    log("DOCKER_DAEMON_ACCEPTANCE=PENDING")

if __name__ == "__main__":
    try:
        main()
    except (Exception, KeyboardInterrupt) as error:
        log(
            f"REGRESSION_FAILED="
            f"{type(error).__name__}: {error}"
        )
        sys.exit(1)
