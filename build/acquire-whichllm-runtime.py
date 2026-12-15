#!/usr/bin/env python3
"""Acquire and prepare the pinned WhichLLM runtime."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parent.parent

MANIFEST = (
    ROOT / "payload/config/whichllm-runtime-provenance.json"
)

DESTINATION = ROOT / "build/assets/whichllm-runtime"

MANIFEST_SHA256 = (
    "dde4ca311577a47be403931cddc534918d32de69a8960e2a65856e1527c0198a"
)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(
            stream, "sha256"
        ).hexdigest()


def report(message):
    print(message, flush=True)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise ValueError("Unexpected HTTP redirect")


def fetch(url, maximum):
    parsed = urllib.parse.urlsplit(url)

    if (
        parsed.scheme != "https"
        or parsed.netloc not in {
            "pypi.org",
            "files.pythonhosted.org",
        }
    ):
        raise ValueError("Unexpected acquisition URL")

    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}),
        NoRedirect(),
    )

    request = urllib.request.Request(
        url,
        headers={"User-Agent": "Loom-WhichLLM/1"},
    )

    with opener.open(request, timeout=60) as response:
        if response.status != 200:
            raise ValueError("Unexpected HTTP status")

        data = response.read(maximum + 1)

    if not data or len(data) > maximum:
        raise ValueError("Invalid download size")

    return data


def artifact_identity(name):
    if not re.fullmatch(r"[A-Za-z0-9_.+-]+", name):
        raise ValueError("Invalid artifact filename")

    if name.endswith(".whl"):
        package, version = name.split("-")[:2]
    elif name.endswith(".tar.gz"):
        package, version = name[:-7].rsplit("-", 1)
    else:
        raise ValueError("Unsupported source artifact")

    return package.replace("_", "-"), version


def acquire_artifact(name, checksum, directory):
    if not re.fullmatch(r"[0-9a-f]{64}", checksum):
        raise ValueError("Invalid artifact checksum")

    package, version = artifact_identity(name)

    report(f"ACQUIRING={name}")

    release = json.loads(fetch(
        f"https://pypi.org/pypi/{package}/{version}/json",
        8 * 1024**2,
    ))

    matches = [
        entry for entry in release["urls"]
        if entry["filename"] == name
        and entry["digests"]["sha256"] == checksum
    ]

    if len(matches) != 1:
        raise ValueError(
            f"Pinned artifact unavailable: {name}"
        )

    data = fetch(
        matches[0]["url"],
        128 * 1024**2,
    )

    if hashlib.sha256(data).hexdigest() != checksum:
        raise ValueError(
            f"Artifact checksum mismatch: {name}"
        )

    path = directory / name

    with path.open("xb") as stream:
        stream.write(data)

    report(
        f"ARTIFACT_VERIFIED={name} BYTES={len(data)}"
    )

    return path


def run(*args, **kwargs):
    subprocess.run(
        [str(arg) for arg in args],
        check=True,
        **kwargs,
    )


def verify_runtime(path):
    run(
        "/usr/bin/python3", "-I", "-B",
        ROOT / "build/verify-whichllm-runtime.py",
        path,
        MANIFEST,
    )


def compare_inventory(path, expected):
    actual = {
        entry.relative_to(path).as_posix(): digest(entry)
        for entry in path.rglob("*")
        if entry.is_file()
    }

    missing = sorted(expected.keys() - actual.keys())
    extra = sorted(actual.keys() - expected.keys())

    changed = sorted(
        name for name in actual.keys() & expected.keys()
        if actual[name] != expected[name]
    )

    report(f"EXPECTED_FILES={len(expected)}")
    report(f"ACTUAL_FILES={len(actual)}")
    report(f"MISSING_FILES={len(missing)}")
    report(f"EXTRA_FILES={len(extra)}")
    report(f"CHANGED_FILES={len(changed)}")

    for name in missing:
        report(f"MISSING={name}")

    for name in extra:
        report(f"EXTRA={name}")

    for name in changed:
        report(f"CHANGED={name}")
        report(f"  EXPECTED={expected[name]}")
        report(f"  ACTUAL={actual[name]}")

    if missing or extra or changed:
        report("RUNTIME_PUBLICATION=BLOCKED")
        raise ValueError(
            "Original runtime inventory not reproduced"
        )



def packaging_file(name):
    path = Path(name)

    if len(path.parts) == 2:
        if path.parts[0] == "bin":
            return path.name in {
                "httpx", "idna", "markdown-it",
                "pygmentize", "typer", "whichllm",
                "dbgpu",
            }

        if path.parts[0].endswith(".dist-info"):
            if path.name in {
                "INSTALLER", "RECORD",
                "REQUESTED", "direct_url.json",
            }:
                return True

            if path.parts[0] == "dbgpu-2025.12.dist-info":
                return path.name in {
                    "METADATA", "WHEEL", "top_level.txt",
                }

    return False


def normalize_runtime(directory, temporary, expected):
    import csv
    import base64

    for path in sorted(directory.rglob("*")):
        if path.is_symlink():
            raise ValueError("Unexpected runtime symlink")

        if path.is_dir():
            continue

        if not path.is_file():
            raise ValueError("Unexpected runtime entry")

        name = path.relative_to(directory).as_posix()

        if name not in expected:
            if not packaging_file(name):
                raise ValueError(
                    "Unexpected runtime file: " + name
                )
            path.unlink()

    for path in sorted((directory / "bin").iterdir()):
        if not path.is_file() or path.is_symlink():
            raise ValueError("Unsafe launcher")

        lines = path.read_bytes().splitlines(keepends=True)

        if not lines:
            raise ValueError("Empty launcher")

        if lines[0].startswith(b"#!/bin/sh"):
            if not (
                len(lines) >= 3
                and lines[1].startswith(b"'''exec' ")
                and os.fsencode(temporary) in lines[1]
                and lines[2].strip() == b"' '''"
            ):
                raise ValueError("Unexpected shell launcher")

            body = lines[3:]

        else:
            if not (
                lines[0].startswith(b"#!")
                and os.fsencode(temporary) in lines[0]
            ):
                raise ValueError("Unexpected Python launcher")

            body = lines[1:]

        path.write_bytes(
            b"#!/usr/bin/python3\n" + b"".join(body)
        )

    for record in sorted(directory.glob("*.dist-info/RECORD")):
        with record.open(newline="") as stream:
            rows = list(csv.reader(stream))

        output = {}

        for row in rows:
            if len(row) != 3:
                raise ValueError("Invalid RECORD entry")

            relative = row[0]
            candidate = directory / relative

            if relative.startswith("../../bin/"):
                candidate = directory / "bin" / Path(relative).name

            resolved = candidate.resolve()

            if not resolved.is_relative_to(directory.resolve()):
                raise ValueError("RECORD path escapes runtime")

            if not candidate.exists():
                continue

            if not candidate.is_file() or candidate.is_symlink():
                raise ValueError("Unsafe RECORD entry")

            name = resolved.relative_to(
                directory.resolve()
            ).as_posix()

            if candidate == record:
                output[name] = (name, "", "")
            else:
                data = candidate.read_bytes()

                checksum = base64.urlsafe_b64encode(
                    hashlib.sha256(data).digest()
                ).decode().rstrip("=")

                output[name] = (
                    name,
                    "sha256=" + checksum,
                    str(len(data)),
                )

        record_name = record.relative_to(directory).as_posix()
        output[record_name] = (record_name, "", "")

        with record.open("w", newline="") as stream:
            writer = csv.writer(
                stream,
                lineterminator="\n",
            )
            writer.writerows(
                output[name] for name in sorted(output)
            )

    report("PACKAGING_NORMALIZATION=PASS")


def acquire():
    if os.geteuid() == 0:
        raise ValueError("Run as an ordinary user")

    raw = MANIFEST.read_bytes()

    if hashlib.sha256(raw).hexdigest() != MANIFEST_SHA256:
        raise ValueError("Provenance manifest mismatch")

    metadata = json.loads(raw)

    if metadata["schema_version"] != 1:
        raise ValueError("Unsupported provenance schema")

    artifacts = metadata["source_artifacts"]
    expected = metadata["files"]

    if len(artifacts) != 25 or len(expected) != 1172:
        raise ValueError("Unexpected provenance inventory")

    if os.path.lexists(DESTINATION):
        verify_runtime(DESTINATION)
        report("WHICHLLM_ACQUISITION=NOT_REQUIRED")
        return

    parent = DESTINATION.parent

    if not parent.is_dir() or parent.resolve() != parent:
        raise ValueError("Unsafe runtime workspace")

    if shutil.disk_usage(parent).free < 2 * 1024**3:
        raise ValueError("Insufficient workspace storage")

    with tempfile.TemporaryDirectory(
        prefix=".whichllm-acquire-",
        dir=parent,
    ) as temporary:

        stage = Path(temporary)
        downloads = stage / "downloads"
        downloads.mkdir()

        acquired = []

        for relative, checksum in sorted(artifacts.items()):
            acquired.append(acquire_artifact(
                Path(relative).name,
                checksum,
                downloads,
            ))

        report("PINNED_SOURCE_ARTIFACTS=25/25")

        env = os.environ.copy()

        for key in list(env):
            if key.startswith(("PIP_", "PYTHON")):
                env.pop(key)

        env.update({
            "PIP_CONFIG_FILE": "/dev/null",
            "PIP_DISABLE_PIP_VERSION_CHECK": "1",
            "PIP_NO_INDEX": "1",
            "PYTHONDONTWRITEBYTECODE": "1",
        })

        venv = stage / "venv"

        run(
            "/usr/bin/python3", "-I", "-B",
            "-m", "venv",
            "--system-site-packages",
            "--without-pip",
            venv,
            env=env,
            timeout=120,
        )

        python = venv / "bin/python"

        run(
            python, "-I", "-B", "-m", "pip",
            "--version",
            env=env,
        )

        source = stage / "source"

        run(
            python, "-I", "-B", "-m", "pip",
            "install",
            "--no-index",
            "--no-deps",
            "--no-build-isolation",
            "--no-compile",
            "--no-cache-dir",
            "--target", source,
            *acquired,
            env=env,
            timeout=600,
        )

        report("PRIVATE_RUNTIME_INSTALLATION=PASS")

        prepared = stage / "prepared"

        run(
            "/usr/bin/python3", "-I", "-B",
            ROOT / "build/prepare-whichllm-runtime.py",
            source,
            prepared,
        )

        report("COMPATIBILITY_PREPARATION=PASS")

        normalize_runtime(prepared, stage, expected)
        compare_inventory(prepared, expected)
        verify_runtime(prepared)

        if os.path.lexists(DESTINATION):
            raise ValueError(
                "Runtime destination already exists"
            )

        prepared.rename(DESTINATION)

        verify_runtime(DESTINATION)

        report("WHICHLLM_RUNTIME_PUBLICATION=PASS")

    report("WHICHLLM_ACQUISITION=PASS")


if __name__ == "__main__":
    try:
        acquire()
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        subprocess.SubprocessError,
    ) as error:
        print(
            f"WHICHLLM_ACQUISITION=FAIL: {error}",
            file=sys.stderr,
        )
        sys.exit(1)
