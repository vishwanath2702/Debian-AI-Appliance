
import os
import re
import stat
import shutil
import signal
import hashlib
import tempfile
import threading
import subprocess
from pathlib import Path
from datetime import datetime

os.umask(0o077)

ROOT = Path(__file__).resolve().parent.parent
GIB = 1024 ** 3

OWNERSHIP = (
    "workflow::iso::tests::secure_exporter_verifier_accepts_trusted_system_executable",
    "workflow::iso::tests::secure_exporter_verifier_rejects_system_symlinks",
)

IPC = (
    "export_ipc::tests::"
    "trusted_export_ipc_directory_accepts_isolated_root_fixture"
)

DEFERRED = {
    "model_realization::tests::restricted_runner_prepares_readonly_modelfile_for_ollama",
}

EXCLUDED = {
    "benchmark.py",
    "daia-bundle-4245-next.py",
    "daia-bundle-4245.py",
    "daia-hardware-diagnostics-20261112-133755.json",
    "daia-whichllm-consolidated-bundle.py",
    "daia-whichllm-guarded-edit.py",
}

def log(message):
    print(
        f"[{datetime.now().astimezone().isoformat(timespec='seconds')}] "
        f"{message}",
        flush=True
    )

def require(condition, message):
    if not condition:
        raise RuntimeError(message)

def git(*args):
    return subprocess.check_output(
        ["git", *args],
        cwd=ROOT,
        stdin=subprocess.DEVNULL,
        timeout=120,
        env={
            **os.environ,
            "GIT_OPTIONAL_LOCKS": "0",
            "GIT_TERMINAL_PROMPT": "0"
        }
    )

def fingerprint(path):
    info = path.lstat()
    require(
        stat.S_ISREG(info.st_mode),
        f"Not a regular file: {path}"
    )
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(
            lambda: stream.read(1024 * 1024), b""
        ):
            digest.update(block)
    return (
        digest.hexdigest(),
        stat.S_IMODE(info.st_mode)
    )

def run(command, label, timeout=3600):
    log(f"=== {label} ===")

    process = subprocess.Popen(
        command,
        cwd=ROOT,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        bufsize=1,
        start_new_session=True,
        close_fds=True
    )

    stopped = threading.Event()
    expired = threading.Event()

    def terminate():
        expired.set()
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    def heartbeat():
        while not stopped.wait(15):
            free = shutil.disk_usage("/var/tmp").free
            log(f"HEARTBEAT: SSD_FREE={free/GIB:.2f} GiB")
            if free < 5 * GIB:
                terminate()
                return

    timer = threading.Timer(timeout, terminate)
    monitor = threading.Thread(
        target=heartbeat, daemon=True
    )

    timer.start()
    monitor.start()
    output = []

    try:
        for line in process.stdout:
            output.append(line)
            log(line.rstrip("\n"))

        result = process.wait()
        log(f"COMMAND_EXIT_STATUS={result}")

    finally:
        stopped.set()
        timer.cancel()

        if process.poll() is None:
            terminate()
            process.wait()

        monitor.join()
        timer.join()
        process.stdout.close()

    require(
        not expired.is_set(),
        f"Timeout or storage guard: {label}"
    )

    require(
        result == 0,
        f"{label}: exit status {result}"
    )

    return "".join(output)

def summary(output):
    matches = re.findall(
        r"test result: (ok|FAILED)\. "
        r"(\d+) passed; "
        r"(\d+) failed; "
        r"(\d+) ignored; "
        r"(\d+) measured; "
        r"(\d+) filtered out",
        output
    )

    require(
        len(matches) == 1,
        "Missing or ambiguous test summary"
    )

    state, *counts = matches[0]
    return (state, *map(int, counts))


def python_regression(source, sandbox, marker, cargo):
    """Run Python regression within the existing isolated boundary."""

    log("=== ISOLATED PYTHON REGRESSION ===")

    # These three modules validate trusted root-owned paths.
    # They must execute in namespace-root mode, not host root.
    primary_root = {
        "test_openwebui_trusted_imports.py": (12, 12, 0),
        "test_searxng_config_trusted.py": (12, 12, 0),
        "test_tika_trusted_imports.py": (5, 5, 0),
    }

    ordinary_skips = {
        "test_openwebui_rag_provision.py": 2,
        "test_pgvector_archive.py": 3,
        "test_pgvector_registration.py": 10,
        "test_pgvector_shutdown.py": 8,
    }

    supplemental_root = {
        "test_openwebui_rag_provision.py": (22, 20, 2),
        "test_pgvector_archive.py": (5, 5, 0),
        "test_pgvector_registration.py": (45, 44, 1),
        "test_pgvector_shutdown.py": (13, 13, 0),
    }

    runtime = sorted(
        (source / "runtime/tests").glob("test_*.py")
    )

    build = sorted(
        (source / "build/tests").glob("test_*.py")
    )

    require(runtime and build, "Python test inventory missing")

    for path in runtime + build:
        require(
            path.is_file()
            and not path.is_symlink()
            and re.fullmatch(
                r"test_[A-Za-z0-9_]+\.py",
                path.name
            ),
            f"Unsafe Python test source: {path}"
        )

    runtime_names = {path.name for path in runtime}
    build_names = {path.name for path in build}

    require(
        (
            set(primary_root)
            | set(supplemental_root)
            | set(ordinary_skips)
        ) <= runtime_names,
        "Required security regression modules missing"
    )

    require(
        not set(primary_root) & set(supplemental_root),
        "Overlapping root execution assignments"
    )

    require(
        set(ordinary_skips) == set(supplemental_root),
        "Ordinary and supplemental ownership mapping mismatch"
    )

    require(
        "test_cleanup_privileged.py" in build_names,
        "Privileged cleanup regression missing"
    )

    log(f"PYTHON_RUNTIME_MODULES_DISCOVERED={len(runtime)}")
    log(f"PYTHON_BUILD_MODULES_DISCOVERED={len(build)}")

    for module in sorted(primary_root):
        log("PRIMARY_NAMESPACE_ROOT_MODULE=" + module)

    for module in sorted(supplemental_root):
        log("SUPPLEMENTAL_NAMESPACE_ROOT_MODULE=" + module)

    run(
        sandbox() + [
            cargo, "build",
            "--locked", "--offline",
            "--jobs", "4",
            "-p", "registry",
            "--bin", "daia-artifact-plan"
        ],
        "PYTHON ARTIFACT PLANNER COMPILATION",
        timeout=900
    )

    run(
        sandbox() + [
            "/usr/bin/test", "-x",
            "/scratch/target/debug/daia-artifact-plan"
        ],
        "ARTIFACT PLANNER EXECUTABLE CHECK"
    )

    log("PYTHON_ARTIFACT_PLANNER=PASS")

    run(
        sandbox() + [
            "/usr/bin/cp", "-a",
            "/repository",
            "/scratch/python-source"
        ],
        "PRIVATE WRITABLE PYTHON SOURCE COPY"
    )

    awk_options = []
    awk_path = Path("/usr/bin/awk")

    if (
        awk_path.is_symlink()
        and "/etc/alternatives/awk" in os.readlink(awk_path)
    ):
        resolved = awk_path.resolve(strict=True)
        info = resolved.stat()

        require(
            resolved.is_relative_to("/usr")
            and info.st_uid == 0
            and stat.S_ISREG(info.st_mode)
            and not info.st_mode & 0o022,
            "Unsafe AWK alternative"
        )

        awk_options = [
            "--dir", "/etc/alternatives",
            "--symlink", str(resolved),
            "/etc/alternatives/awk"
        ]

    run(
        sandbox(True) + awk_options + [
            "--dir", "/root",
            "/bin/sh", "-ec",
            (
                'test "$(id -u)" = 0; '
                'test "$(stat -c %u /root)" = 0; '
                'printf "PYTHON_NAMESPACE_ROOT=PASS\n"'
            )
        ],
        "PYTHON NAMESPACE ROOT PREFLIGHT"
    )

    failures = []

    ordinary_runtime_results = {}
    primary_root_results = {}
    supplemental_results = {}
    build_results = {}

    cleanup_result = None

    def execute(
        directory,
        module,
        mode,
        expected=None,
        expected_skips=0,
    ):
        root_mode = mode != "ordinary"

        log(
            f"PYTHON_MODULE_START={mode}:"
            f"{directory}/{module}"
        )

        options = list(awk_options)

        if root_mode:
            options += ["--dir", "/root"]

        try:
            output = run(
                sandbox(root_mode) + options + [
                    "/bin/sh", "-ec",
                    (
                        "cd /scratch/python-source; "
                        "ulimit -c 0; "
                        "exec /usr/bin/env "
                        "QT_QPA_PLATFORM=offscreen "
                        "LC_ALL=C.UTF-8 "
                        "PYTHONFAULTHANDLER=1 "
                        "PYTHONDONTWRITEBYTECODE=1 "
                        "DAIA_TEST_PRIVILEGED_CLEANUP=0 "
                        "DAIA_TEST_ARTIFACT_PLANNER="
                        "/scratch/target/debug/daia-artifact-plan "
                        "/usr/bin/python3 -B -u "
                        "-X faulthandler -m unittest "
                        'discover -s "$1" -p "$2" -v'
                    ),
                    "loom-python-regression",
                    directory,
                    module
                ],
                f"PYTHON {mode}: {directory}/{module}",
                timeout=300
            )

            counts = re.findall(
                r"(?m)^Ran (\d+) tests? in ",
                output
            )

            statuses = re.findall(
                r"(?m)^OK(?: \((.+)\))?$",
                output
            )

            require(
                len(counts) == 1
                and len(statuses) == 1,
                f"Missing unittest summary: {module}"
            )

            count = int(counts[0])
            status = statuses[0]

            require(
                not status
                or re.fullmatch(r"skipped=\d+", status),
                f"Unexpected unittest status: {module}: {status}"
            )

            skipped = (
                int(status.split("=")[1])
                if status else 0
            )

            class_skips = len(re.findall(
                r"(?m)^setUpClass .* \.\.\. skipped ",
                output
            ))

            # Class-level skips are not included in testsRun.
            passed = count - skipped + class_skips

            require(
                count > 0
                and 0 <= passed <= count,
                f"Invalid test accounting: {module}"
            )

            for line in output.splitlines():
                if " ... skipped " in line:
                    log(
                        f"PYTHON_SKIP_DETAIL={mode}:"
                        f"{module}:{line}"
                    )

            result = (count, passed, skipped)

            if expected is not None:
                require(
                    result == expected,
                    f"Unexpected exact test accounting: "
                    f"{module}: actual={result!r}, "
                    f"expected={expected!r}"
                )
            else:
                require(
                    skipped == expected_skips,
                    f"Unexpected skips: {module}: "
                    f"{skipped}, expected {expected_skips}"
                )

            log(
                f"PYTHON_MODULE_RESULT={mode}:"
                f"{directory}/{module}:{result!r}"
            )

            log(
                f"PYTHON_CLASS_SKIP_EVENTS={mode}:"
                f"{module}:{class_skips}"
            )

            return result

        except RuntimeError as error:
            if (
                "Timeout or storage guard" in str(error)
                or marker.exists()
            ):
                raise

            failures.append(
                (mode, directory, module, str(error))
            )

            log(
                f"PYTHON_MODULE_FAILED={mode}:"
                f"{directory}/{module}:{error}"
            )

            return None

    # Run the three corrected modules first.
    # Abort early if the namespace-root mapping is not verified.
    for module, expected in sorted(primary_root.items()):
        result = execute(
            "runtime/tests",
            module,
            "primary-root",
            expected=expected,
        )

        require(
            result is not None,
            f"Primary namespace-root regression failed: {module}"
        )

        require(
            not marker.exists(),
            "Unexpected privileged command attempt"
        )

        primary_root_results[module] = result

    log("PRIMARY_ROOT_EXECUTION_MAPPING=PASS")
    log(
        "PYTHON_PRIMARY_ROOT_MODULES_PASSED="
        + str(len(primary_root_results))
    )

    log(
        "PYTHON_PRIMARY_ROOT_TESTS_PASSED="
        + str(sum(
            result[1]
            for result in primary_root_results.values()
        ))
    )

    ordinary_runtime = [
        path for path in runtime
        if path.name not in primary_root
    ]

    for index, path in enumerate(ordinary_runtime, 1):
        log(
            f"PYTHON_MODULE_PROGRESS=ordinary-runtime:"
            f"{index}/{len(ordinary_runtime)}"
        )

        result = execute(
            "runtime/tests",
            path.name,
            "ordinary",
            expected_skips=ordinary_skips.get(path.name, 0),
        )

        if result is not None:
            ordinary_runtime_results[path.name] = result

        require(
            not marker.exists(),
            "Unexpected privileged command attempt"
        )

    for index, path in enumerate(build, 1):
        log(
            f"PYTHON_MODULE_PROGRESS=build:"
            f"{index}/{len(build)}"
        )

        if path.name == "test_cleanup_privileged.py":
            cleanup_result = execute(
                "build/tests",
                path.name,
                "ordinary",
                expected=(5, 0, 5),
            )

        else:
            result = execute(
                "build/tests",
                path.name,
                "ordinary",
                expected_skips=0,
            )

            if result is not None:
                build_results[path.name] = result

        require(
            not marker.exists(),
            "Unexpected privileged command attempt"
        )

    for module, expected in sorted(supplemental_root.items()):
        result = execute(
            "runtime/tests",
            module,
            "supplemental-root",
            expected=expected,
        )

        if result is not None:
            supplemental_results[module] = result

        require(
            not marker.exists(),
            "Unexpected privileged command attempt"
        )

    combined_runtime = {
        **ordinary_runtime_results,
        **primary_root_results,
    }

    require(
        len(combined_runtime)
        == len(ordinary_runtime_results)
        + len(primary_root_results),
        "Duplicate primary runtime accounting"
    )

    log(
        "PYTHON_ORDINARY_RUNTIME_MODULES_PASSED="
        + str(len(ordinary_runtime_results))
    )

    log(
        "PYTHON_ORDINARY_RUNTIME_TESTS_PASSED="
        + str(sum(
            result[1]
            for result in ordinary_runtime_results.values()
        ))
    )

    log(
        "PYTHON_RUNTIME_MODULES_PASSED="
        + str(len(combined_runtime))
    )

    log(
        "PYTHON_RUNTIME_TESTS_PASSED="
        + str(sum(
            result[1]
            for result in combined_runtime.values()
        ))
    )

    log(
        "PYTHON_RUNTIME_SKIP_EVENTS="
        + str(sum(
            result[2]
            for result in combined_runtime.values()
        ))
    )

    log(
        "PYTHON_BUILD_MODULES_PASSED="
        + str(len(build_results))
    )

    log(
        "PYTHON_BUILD_TESTS_PASSED="
        + str(sum(
            result[1]
            for result in build_results.values()
        ))
    )

    log(
        "PYTHON_BUILD_SKIP_EVENTS="
        + str(sum(
            result[2]
            for result in build_results.values()
        ))
    )

    log(
        "PYTHON_SUPPLEMENTAL_ROOT_MODULES_PASSED="
        + str(len(supplemental_results))
    )

    for module, result in sorted(supplemental_results.items()):
        log(
            f"PYTHON_SUPPLEMENTAL_ROOT_ACCOUNTING="
            f"{module}:{result!r}"
        )

    log("SUPPLEMENTAL_ROOT_RESULTS_COUNTED_SEPARATELY=YES")
    log(f"PYTHON_FAILED_MODULES={len(failures)}")

    for failure in failures:
        log(f"PYTHON_FAILED_MODULE={failure!r}")

    require(
        cleanup_result == (5, 0, 5),
        "Unexpected privileged cleanup accounting"
    )

    log("PYTHON_PRIVILEGED_CLEANUP_DEFERRED=5")

    require(
        not failures
        and set(combined_runtime) == runtime_names
        and set(primary_root_results) == set(primary_root)
        and set(supplemental_results) == set(supplemental_root)
        and set(build_results) == (
            build_names - {"test_cleanup_privileged.py"}
        ),
        "Python regression incomplete or failed"
    )

    log("PYTHON_CROSS_UID_TESTS_DEFERRED=2")
    log("RECORDED_PRIVILEGE_ATTEMPTS=0")
    log("PYTHON_REGRESSION=PASS")



def cli_regression(sandbox, marker, cargo):
    """Discover and execute the complete main CLI unit-test suite."""
    base = [
        cargo, "test",
        "--locked", "--offline",
        "--jobs", "4",
        "-p", "cli", "--bin", "daia",
    ]

    discovery = run(
        sandbox() + base + ["--", "--list"],
        "COMPILE AND DISCOVER MAIN CLI TESTS",
    )

    listed = re.findall(
        r"(?m)^(.+): test$",
        discovery,
    )

    discovered = set(listed)

    require(
        discovered and len(discovered) == len(listed),
        "Missing or duplicate main CLI test names",
    )

    required = {
        "model_exporter_build_selection_tests::"
        "disabled_ignores_existing_exporter_binaries",

        "model_exporter_build_selection_tests::"
        "disabled_does_not_require_exporter_binaries",

        "model_exporter_build_selection_tests::"
        "enabled_requires_complete_binary_pair",

        "model_exporter_build_selection_tests::"
        "invalid_mode_is_rejected",

        "model_exporter_build_selection_tests::"
        "enabled_rejects_symlinked_binary",
    }

    require(
        required <= discovered,
        "Required exporter build-selection tests missing",
    )

    log(f"MAIN_CLI_TESTS_DISCOVERED={len(discovered)}")

    output = run(
        sandbox() + base + [
            "--", "--test-threads=1"
        ],
        "COMPLETE MAIN CLI REGRESSION",
    )

    require(
        summary(output) ==
        ("ok", len(discovered), 0, 0, 0, 0),
        "Incomplete main CLI test accounting",
    )

    passed = re.findall(
        r"(?m)^test (.+?) \.\.\. ok$",
        output,
    )

    require(
        len(passed) == len(discovered)
        and set(passed) == discovered,
        "CLI discovery and execution inventories differ",
    )

    require(
        not marker.exists(),
        "Unexpected privileged command attempt",
    )

    for name in sorted(required):
        log("EXPORTER_SELECTION_TEST=PASS:" + name)

    log("EXPORTER_SELECTION_TESTS_PASSED=5")
    log(f"MAIN_CLI_TESTS_PASSED={len(passed)}")
    log("MAIN_CLI_TESTS_FAILED=0")
    log("MAIN_CLI_TESTS_IGNORED=0")
    log("MAIN_CLI_REGRESSION=PASS")

    return len(passed)


def main(python_only=False, cli_only=False):
    require(
        os.getuid() == os.geteuid() != 0,
        "Run as ordinary development user"
    )

    storage = Path("/var/tmp")

    require(
        storage.resolve() == storage
        and storage.stat().st_uid == 0
        and storage.stat().st_mode & stat.S_ISVTX
        and storage.stat().st_dev != Path("/tmp").stat().st_dev,
        "Unsafe SSD scratch parent"
    )

    require(
        shutil.disk_usage(storage).free >= 20 * GIB,
        "Insufficient SSD scratch space"
    )

    bwrap = "/usr/bin/bwrap"

    require(
        os.access(bwrap, os.X_OK),
        "Bubblewrap unavailable"
    )

    rustc = shutil.which("rustc")
    require(rustc, "Rust compiler unavailable")

    toolchain = Path(
        subprocess.check_output(
            [rustc, "--print", "sysroot"],
            cwd=ROOT / "engine",
            text=True,
            timeout=60
        ).strip()
    ).resolve()

    registry = (
        Path(os.environ.get(
            "CARGO_HOME",
            str(Path.home() / ".cargo")
        )).resolve() / "registry"
    )

    require(
        registry.is_dir()
        and (toolchain / "bin/cargo").is_file(),
        "Offline toolchain incomplete"
    )

    names = sorted({
        os.fsdecode(raw)
        for raw in git(
            "ls-files", "-z",
            "--cached", "--others",
            "--exclude-standard"
        ).split(b"\0")
        if raw
    } - EXCLUDED)

    with tempfile.TemporaryDirectory(
        prefix="loom-isolated-",
        dir=storage
    ) as temporary:

        scratch = Path(temporary)

        for name in (
            "source", "target", "cargo-home",
            "home", "tmp", "bin", "ownership-fixture"
        ):
            (scratch / name).mkdir(mode=0o700)

        source = scratch / "source"

        log("=== MINIMAL SOURCE SNAPSHOT ===")

        for name in names:
            relative = Path(name)
            original = ROOT / relative
            destination = source / relative

            require(
                not relative.is_absolute()
                and ".." not in relative.parts
                and original.resolve() == original
                and original.is_file()
                and not original.is_symlink(),
                f"Unsafe source path: {name}"
            )

            before = fingerprint(original)

            destination.parent.mkdir(
                parents=True, exist_ok=True
            )

            shutil.copy2(original, destination)

            require(
                fingerprint(destination) == before,
                f"Source copy mismatch: {name}"
            )

        require(
            not (source / ".git").exists()
            and not (source / "engine/target").exists(),
            "Unexpected Git metadata or build cache"
        )

        log(f"COPIED_SOURCE_FILES={len(names)}")

        fixture = scratch / "ownership-fixture"
        fixture.chmod(0o755)

        (fixture / "bin").mkdir(mode=0o755)
        (fixture / "bin").chmod(0o755)

        executable = fixture / "bin/env"
        executable.write_bytes(
            b"synthetic executable fixture\n"
        )
        executable.chmod(0o755)

        (fixture / "bin/sh").symlink_to("env")
        (fixture / "linked-bin").symlink_to("bin")

        blocked = (
            "sudo", "pkexec", "doas", "su",
            "mount", "umount", "chroot",
            "mmdebstrap", "debootstrap",
            "apt", "apt-get", "dpkg",
            "systemctl", "service", "docker",
            "podman", "busctl", "modprobe",
            "losetup", "wipefs", "parted",
            "sfdisk", "mkfs", "mkfs.ext4",
            "mkfs.vfat", "grub-install",
            "reboot", "shutdown"
        )

        marker = scratch / "denied.log"

        for name in blocked:
            path = scratch / "bin" / name
            path.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' \"${0##*/}\" "
                ">> /scratch/denied.log\n"
                "exit 126\n"
            )
            path.chmod(0o700)

        for name in ("cc", "gcc", "ld", "as"):
            resolved = (
                Path("/usr/bin") / name
            ).resolve(strict=True)

            info = resolved.stat()

            require(
                resolved.is_relative_to("/usr")
                and info.st_uid == 0
                and not info.st_mode & 0o022
                and stat.S_ISREG(info.st_mode)
                and re.fullmatch(
                    r"/usr/[A-Za-z0-9_./+-]+",
                    str(resolved)
                ),
                f"Unsafe compiler executable: {resolved}"
            )

            path = scratch / "bin" / name
            path.write_text(
                "#!/bin/sh\n"
                f'exec "{resolved}" "$@"\n'
            )
            path.chmod(0o700)

        def sandbox(namespace_root=False):
            command = [
                bwrap,
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--cap-drop", "ALL",
                "--clearenv"
            ]

            if namespace_root:
                command.extend([
                    "--uid", "0",
                    "--gid", "0"
                ])

            environment = {
                "PATH":
                    "/scratch/bin:/toolchain/bin:"
                    "/usr/bin:/bin:/usr/sbin:/sbin",
                "HOME": "/scratch/home",
                "CARGO_HOME": "/scratch/cargo-home",
                "CARGO_TARGET_DIR": "/scratch/target",
                "CARGO_NET_OFFLINE": "true",
                "CARGO_INCREMENTAL": "0",
                "CARGO_BUILD_JOBS": "4",
                "CARGO_TERM_COLOR": "never",
                "RUSTC": "/toolchain/bin/rustc",
                "RUSTDOC": "/toolchain/bin/rustdoc",
                "CC": "/scratch/bin/cc",
                "AR": "/usr/bin/ar",
                "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER":
                    "/scratch/bin/cc",
                "TMPDIR": "/tmp",
                "LC_ALL": "C",
                "PYTHONDONTWRITEBYTECODE": "1",
                "DBUS_SYSTEM_BUS_ADDRESS":
                    "unix:path=/run/absent-system-bus",
                "DBUS_SESSION_BUS_ADDRESS":
                    "unix:path=/run/absent-session-bus",
                "DOCKER_HOST":
                    "unix:///run/absent-docker",
            }

            for name, value in environment.items():
                command.extend([
                    "--setenv", name, value
                ])

            command.extend([
                "--ro-bind", "/usr", "/usr"
            ])

            for name in (
                "/bin", "/sbin", "/lib", "/lib64"
            ):
                path = Path(name)

                if path.is_symlink():
                    command.extend([
                        "--symlink",
                        os.readlink(path), name
                    ])
                elif path.is_dir():
                    command.extend([
                        "--ro-bind", name, name
                    ])

            command.extend([
                "--proc", "/proc",
                "--dev", "/dev",
                "--tmpfs", "/run",
                "--tmpfs", "/home",
                "--tmpfs", "/etc",
                "--tmpfs", "/var",
                "--tmpfs", "/sys",
                "--dir", "/sys/bus",
                "--dir", "/sys/bus/pci",
                "--dir", "/sys/bus/pci/devices",
                "--symlink", "/run", "/var/run",

                "--ro-bind", str(source), "/repository",
                "--ro-bind", str(toolchain), "/toolchain",
                "--bind", str(scratch), "/scratch",
                "--bind", str(scratch / "tmp"), "/tmp",

                "--ro-bind", str(registry),
                "/scratch/cargo-home/registry",

                "--ro-bind", str(fixture),
                "/ownership-fixture",
            ])

            for name in (
                "source", "ownership-fixture", "bin"
            ):
                command.extend([
                    "--ro-bind",
                    str(scratch / name),
                    "/scratch/" + name
                ])

            for name in (
                "passwd", "group", "os-release",
                "nsswitch.conf", "ld.so.cache"
            ):
                path = Path("/etc") / name

                if path.is_file():
                    command.extend([
                        "--ro-bind", str(path),
                        "/etc/" + name
                    ])

            command.extend([
                "--chdir", "/repository/engine"
            ])

            return command

        probe = """
import os
import stat
import socket
from pathlib import Path

assert (os.getuid() == 0) == ROOT_MODE
assert (os.geteuid() == 0) == ROOT_MODE

fields = dict(
    line.split(":", 1)
    for line in Path("/proc/self/status").read_text().splitlines()
    if ":" in line
)

assert fields["NoNewPrivs"].strip() == "1"

for key in ("CapInh", "CapPrm", "CapEff", "CapAmb"):
    assert int(fields[key].strip(), 16) == 0, key

assert {name for _, name in socket.if_nameindex()} == {"lo"}

for path in (
    "/run/docker.sock",
    "/run/dbus/system_bus_socket",
    "/run/containerd/containerd.sock",
    "/run/podman/podman.sock",
    "/var/run/docker.sock",
    "/dev/disk",
    "/sys/class/block",
):
    assert not os.path.lexists(path), path

assert not any(
    stat.S_ISBLK(p.lstat().st_mode)
    for p in Path("/dev").rglob("*")
)

assert list(Path("/sys/bus/pci/devices").iterdir()) == []

for path in (
    "/repository",
    "/scratch/source",
    "/scratch/bin",
    "/scratch/ownership-fixture",
    "/ownership-fixture",
    "/usr",
    "/toolchain",
    "/scratch/cargo-home/registry",
):
    assert os.statvfs(path).f_flag & os.ST_RDONLY, path

if ROOT_MODE:
    uid_map = [
        tuple(map(int, line.split()))
        for line in Path("/proc/self/uid_map").read_text().splitlines()
    ]

    gid_map = [
        tuple(map(int, line.split()))
        for line in Path("/proc/self/gid_map").read_text().splitlines()
    ]

    assert uid_map == [(0, HOST_UID, 1)]
    assert gid_map == [(0, HOST_GID, 1)]

    for path in (
        "/",
        "/ownership-fixture",
        "/ownership-fixture/bin",
        "/ownership-fixture/bin/env",
    ):
        info = Path(path).lstat()
        assert info.st_uid == info.st_gid == 0, path
        assert not info.st_mode & 0o022, path

print("SANDBOX_PREFLIGHT=PASS")
"""

        for root_mode in (False, True):
            output = run(
                sandbox(root_mode) + [
                    "/usr/bin/python3",
                    "-I", "-B", "-c",
                    (
                        f"ROOT_MODE={root_mode!r}\n"
                        f"HOST_UID={os.getuid()}\n"
                        f"HOST_GID={os.getgid()}\n"
                        + probe
                    )
                ],
                f"SANDBOX PREFLIGHT ROOT_MODE={root_mode}",
                timeout=120
            )

            require(
                "SANDBOX_PREFLIGHT=PASS" in output,
                "Sandbox preflight marker missing"
            )

        cargo = "/toolchain/bin/cargo"

        if cli_only:
            cli_regression(sandbox, marker, cargo)
            log("RECORDED_PRIVILEGE_ATTEMPTS=0")
        elif python_only:
            python_regression(source, sandbox, marker, cargo)
        else:

            base = [
                cargo, "test",
                "--locked", "--offline",
                "--jobs", "4",
                "-p", "engine", "--lib"
            ]

            output = run(
                sandbox() + base + ["--", "--list"],
                "COMPILE AND DISCOVER UNIT TESTS"
            )

            discovered = set(re.findall(
                r"(?m)^(.+): test$",
                output
            ))

            require(
                len(discovered) == 898,
                f"Unexpected unit test count: {len(discovered)}"
            )

            required = set(OWNERSHIP) | DEFERRED | {IPC}

            require(
                (
                    required | {
                        "backend::iso::layout::tests::protected_ancestor_permission_matrix",
                        "backend::iso::layout::tests::layout_accepts_group_write_beneath_private_ancestor",
                        "tests::content_import_directory_helper_rejects_world_writable_directory",
                        "tests::content_import_directory_helper_rejects_unsafe_parent_before_creation",
                    }
                ) <= discovered,
                "Required regression tests missing"
            )

            log(f"DISCOVERED_UNIT_TESTS={len(discovered)}")

            output = run(
                sandbox() + base + [
                    "--", "--test-threads=1"
                ],
                "FULL ORDINARY NONROOT REGRESSION"
            )

            require(
                summary(output) ==
                ("ok", 894, 0, 4, 0, 0),
                "Unexpected ordinary regression accounting"
            )

            ignored = set(re.findall(
                r"(?m)^test (.+?) \.\.\. ignored.*$",
                output
            ))

            require(
                ignored == required,
                f"Unexpected ignored tests: {ignored}"
            )

            executables = [
                path
                for path in (
                    scratch / "target/debug/deps"
                ).glob("engine-*")
                if path.is_file()
                and not path.is_symlink()
                and os.access(path, os.X_OK)
                and re.fullmatch(
                    r"engine-[0-9a-f]+", path.name
                )
            ]

            require(
                len(executables) == 1,
                f"Ambiguous test executable: {executables}"
            )

            test_binary = (
                "/scratch/target/debug/deps/"
                + executables[0].name
            )

            for name in OWNERSHIP:
                output = run(
                    sandbox(True) + [
                        test_binary,
                        "--ignored",
                        "--exact", name,
                        "--test-threads=1"
                    ],
                    f"NAMESPACE OWNERSHIP: {name}"
                )

                require(
                    summary(output) ==
                    ("ok", 1, 0, 0, 0, 897),
                    f"Ownership accounting failed: {name}"
                )

            ipc_probe = (
                "import os; "
                "os.mkdir('/run/daia-model-export', 0o700); "
                "os.chmod('/run/daia-model-export', 0o700); "
                f"os.execv({test_binary!r}, "
                f"{[test_binary, '--ignored', '--exact', IPC, '--test-threads=1']!r})"
            )

            output = run(
                sandbox(True) + [
                    "/usr/bin/python3",
                    "-I", "-B", "-c",
                    ipc_probe
                ],
                "TRUSTED IPC NAMESPACE REGRESSION"
            )

            require(
                summary(output) ==
                ("ok", 1, 0, 0, 0, 897),
                "Trusted IPC accounting failed"
            )

            log("ORDINARY_UNIT_TESTS_PASSED=894")
            log("OWNERSHIP_UNIT_TESTS_PASSED=2")
            log("TRUSTED_IPC_TESTS_PASSED=1")
            log("TOTAL_UNIQUE_UNIT_TESTS_PASSED=895")

            integrations = {
                ("engine", "planning_pipeline"):
                    "a6fad1b95616407f80533399b0410c599bd43dfdbee8475ab8b39a8481a62f93",
                ("cli", "model_export_worker_integration"):
                    "70bd05a9de51ccbe6e4ace4f036e0be6f5c345c35e4cdf863dcfe8ccced1184f"
            }

            discovered_integrations = {
                (path.parent.parent.name, path.stem)
                for path in (
                    source / "engine/crates"
                ).glob("*/tests/*.rs")
            }

            require(
                discovered_integrations == set(integrations),
                f"Unexpected integration targets: {discovered_integrations}"
            )

            for (package, name), expected in sorted(
                integrations.items()
            ):
                path = (
                    source / "engine/crates"
                    / package / "tests" / (name + ".rs")
                )

                require(
                    fingerprint(path)[0] == expected,
                    f"Integration source changed: {path}"
                )

                output = run(
                    sandbox() + [
                        cargo, "test",
                        "--locked", "--offline",
                        "--jobs", "4",
                        "-p", package,
                        "--test", name,
                        "--", "--test-threads=1"
                    ],
                    f"INTEGRATION REGRESSION: {package}/{name}"
                )

                require(
                    summary(output) ==
                    ("ok", 1, 0, 0, 0, 0),
                    f"Integration accounting failed: {name}"
                )

            require(
                not marker.exists(),
                "Recorded privileged command attempt"
            )

            for name in sorted(DEFERRED):
                log(f"DEFERRED_TEST={name}")

            log("INTEGRATION_TESTS_PASSED=2")
            worker_output = run(
                sandbox() + [
                    "/toolchain/bin/cargo",
                    "test", "--locked", "--offline",
                    "--jobs", "4",
                    "-p", "cli",
                    "--bin", "daia-model-export-worker",
                    "--",
                    "--exact",
                    "worker_connection_tests::unprivileged_peer_fails_root_identity_check",
                    "--test-threads=1"
                ],
                "EXACT WORKER PEER AUTHENTICATION"
            )

            worker_summary = summary(worker_output)

            require(
                worker_summary[:5] == ("ok", 1, 0, 0, 0),
                "Worker peer authentication accounting failed"
            )

            log("EXACT_WORKER_PEER_AUTHENTICATION=PASS")
            log("WORKER_PEER_TESTS_PASSED=1")

            log("TOTAL_UNIQUE_TESTS_PASSED=900")

            importer_output = run(
                sandbox() + [
                    cargo, "test",
                    "--locked", "--offline",
                    "--jobs", "4",
                    "-p", "cli",
                    "--bin", "daia-model-import",
                    "--", "--test-threads=1"
                ],
                "RESTRICTED MODEL IMPORTER REGRESSION"
            )

            require(
                summary(importer_output) == ("ok", 17, 0, 0, 0, 0),
                "Unexpected importer binary test accounting"
            )

            require(
                "test tests::import_directory_lock_excludes_concurrent_operations ... ok"
                in importer_output,
                "Import lock regression missing"
            )

            require(
                not marker.exists(),
                "Unexpected privileged command attempt"
            )

            log("RESTRICTED_IMPORTER_TESTS_PASSED=17")
            log("EXCLUSIVE_IMPORT_LOCK_REGRESSION=PASS")
            cli_passed = cli_regression(sandbox, marker, cargo)

            log(f"COMBINED_UNIQUE_RUST_TESTS_PASSED={915 + cli_passed}")

            log("TOTAL_TESTS_FAILED=0")
            log("TOTAL_TESTS_DEFERRED=1")
            log("RECORDED_PRIVILEGE_ATTEMPTS=0")


    require(
        not scratch.exists(),
        "Private scratch cleanup failed"
    )

    log("PRIVATE_SCRATCH_CLEANUP=PASS")
    if cli_only:
        log("CLI_ISOLATED_REGRESSION=PASS")
    elif python_only:
        log("PYTHON_ISOLATED_REGRESSION=PASS")
    else:
        log("ISOLATED_REGRESSION=PASS")

if __name__ == "__main__":
    import sys

    arguments = sys.argv[1:]

    require(
        arguments in ([], ["--python-only"], ["--cli-only"]),
        "Usage: python3 engine/test-isolated.py [--python-only | --cli-only]"
    )

    main(
        python_only=arguments == ["--python-only"],
        cli_only=arguments == ["--cli-only"],
    )
