#!/usr/bin/env python3
"""Acquire authenticated evidence for the pinned Debian ISO."""

import argparse
import ast
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parent.parent

KEYRING = Path(
    "/usr/share/keyrings/debian-role-keys.pgp"
)

KEY_NAME = "debian-cd-signing-keyring.gpg"

MAX_BYTES = 4 * 1024 * 1024

SAFE_ENV = {
    "PATH": "/usr/sbin:/usr/bin:/sbin:/bin",
    "LC_ALL": "C",
}


def load_module(name, filename):
    spec = importlib.util.spec_from_file_location(
        name, ROOT / "build" / filename
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


APPROVAL = load_module(
    "loom_evidence_approval",
    "transaction-approval.py",
)

ISO = load_module(
    "loom_evidence_iso",
    "acquire-debian-iso.py",
)

SIGNATURE = load_module(
    "loom_evidence_signature",
    "check-debian-signature.py",
)

REUSE = load_module(
    "loom_evidence_reuse",
    "reuse-local-artifacts.py",
)


def evidence_hashes():
    tree = ast.parse(
        (ROOT / "build/check-debian-signature.py")
        .read_text()
    )

    matches = [
        node.value
        for node in ast.walk(tree)
        if isinstance(node, ast.Assign)
        and any(
            isinstance(target, ast.Name)
            and target.id == "expected_evidence"
            for target in node.targets
        )
    ]

    if len(matches) != 1:
        raise RuntimeError(
            "Cannot establish evidence hash contract"
        )

    result = ast.literal_eval(matches[0])

    if set(result) != {
        "SHA256SUMS", "SHA256SUMS.sign"
    }:
        raise ValueError("Invalid evidence contract")

    for value in result.values():
        REUSE.validate_hash(value)

    return result


def release_contract():
    manifest = json.loads(
        (ROOT / "build/debian-release.json").read_text()
    )

    if (
        manifest.get("release") != ISO.PINNED_RELEASE
        or manifest.get("filename") != ISO.PINNED_FILENAME
        or manifest.get("require_signed_provenance")
            is not True
        or manifest.get("automatic_upgrade") is not False
    ):
        raise ValueError("Unexpected release contract")

    REUSE.validate_hash(manifest["sha256"])

    return manifest


def acquisition_plan(destination):
    manifest = release_contract()

    base = (
        "https://cdimage.debian.org/cdimage/release/"
        + manifest["release"]
        + "/amd64/iso-cd/"
    )

    return {
        "release": manifest["release"],
        "destination": str(destination),
        "signing_fingerprint":
            SIGNATURE.DEBIAN_CD_FINGERPRINT,
        "system_keyring": str(KEYRING),
        "files": [
            {
                "name": name,
                "url": base + name,
                "sha256": digest,
                "maximum_bytes": MAX_BYTES,
            }
            for name, digest in
            sorted(evidence_hashes().items())
        ],
        "overwrite": False,
    }


def validate_system_keyring():
    with REUSE.regular_file(KEYRING) as (stream, info):
        if (
            info.st_uid != 0
            or info.st_mode & 0o022
            or info.st_size <= 0
        ):
            raise RuntimeError(
                "Unsafe Debian role keyring"
            )

    result = subprocess.run(
        [
            "/usr/bin/dpkg-query",
            "-W",
            "-f=${Status}",
            "debian-keyring",
        ],
        capture_output=True,
        text=True,
        check=True,
        env=SAFE_ENV,
        timeout=30,
    )

    if result.stdout != "install ok installed":
        raise RuntimeError(
            "Authenticated Debian keyring package required"
        )


def copy_keyring(destination):
    validate_system_keyring()

    with REUSE.regular_file(KEYRING) as (stream, info):
        if (
            info.st_uid != 0
            or info.st_mode & 0o022
        ):
            raise RuntimeError("Unsafe role keyring")

        data = stream.read(MAX_BYTES + 1)

        if (
            not data
            or len(data) > MAX_BYTES
            or REUSE.fingerprint(info) !=
                REUSE.fingerprint(
                    os.fstat(stream.fileno())
                )
        ):
            raise RuntimeError("Invalid role keyring")

    with destination.open("xb") as output:
        output.write(data)
        output.flush()
        os.fsync(output.fileno())


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise ValueError("Evidence redirect rejected")


def download(entry, destination):
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}),
        NoRedirect(),
    )

    request = urllib.request.Request(
        entry["url"],
        headers={
            "User-Agent": "Loom-Debian-Evidence/1"
        },
    )

    digest = hashlib.sha256()
    total = 0

    with opener.open(request, timeout=30) as response:
        if (
            response.status != 200
            or response.geturl() != entry["url"]
        ):
            raise RuntimeError(
                "Unexpected evidence response"
            )

        with destination.open("xb") as output:
            while chunk := response.read(65536):
                total += len(chunk)

                if total > entry["maximum_bytes"]:
                    raise ValueError(
                        "Evidence exceeds size limit"
                    )

                output.write(chunk)
                digest.update(chunk)

            if (
                total == 0
                or digest.hexdigest() != entry["sha256"]
            ):
                raise ValueError(
                    "Evidence SHA256 mismatch"
                )

            output.flush()
            os.fsync(output.fileno())

    print(
        f"EVIDENCE_DOWNLOAD_VERIFIED="
        f"{entry['name']}:{total}",
        flush=True,
    )


def verify_evidence(directory):
    directory = Path(directory)

    with REUSE.directory(directory):
        for name, expected in evidence_hashes().items():
            REUSE.inspect_file(
                directory / name, expected
            )

        with REUSE.regular_file(
            directory / KEY_NAME
        ) as (stream, info):
            if (
                info.st_size <= 0
                or info.st_size > MAX_BYTES
            ):
                raise ValueError("Invalid keyring size")

        with tempfile.TemporaryDirectory(
            prefix="loom-gpgv-"
        ) as home:
            result = subprocess.run(
                [
                    "/usr/bin/gpgv",
                    "--homedir", home,
                    "--status-fd", "1",
                    "--keyring",
                    str(directory / KEY_NAME),
                    str(directory / "SHA256SUMS.sign"),
                    str(directory / "SHA256SUMS"),
                ],
                capture_output=True,
                text=True,
                env=SAFE_ENV,
                timeout=30,
            )

        fingerprints = [
            line.split()[2].upper()
            for line in result.stdout.splitlines()
            if line.startswith("[GNUPG:] VALIDSIG ")
            and len(line.split()) >= 3
        ]

        if (
            result.returncode != 0
            or fingerprints != [
                SIGNATURE.DEBIAN_CD_FINGERPRINT
            ]
        ):
            raise ValueError(
                "Debian signing authentication failed"
            )

        manifest = release_contract()

        signed = SIGNATURE.checksum_for_image(
            (directory / "SHA256SUMS").read_text(),
            manifest["filename"],
        )

        if signed != manifest["sha256"]:
            raise ValueError(
                "Signed checksum differs from release pin"
            )

    print("DEBIAN_EVIDENCE_AUTHENTICATION=PASS")


def acquire(
    destination,
    request_approval=APPROVAL.request_approval,
    downloader=download,
    key_provider=copy_keyring,
    verifier=verify_evidence,
):
    destination = Path(destination)

    if os.path.lexists(destination):
        verifier(destination)
        return "NOT_REQUIRED"

    plan = acquisition_plan(destination)

    operation = "artifact-download"
    approval = request_approval(operation, plan)

    if approval is None:
        return "DENIED"

    if not APPROVAL.verify_approval(
        approval, operation, plan
    ):
        raise RuntimeError("Invalid evidence approval")

    if acquisition_plan(destination) != plan:
        raise RuntimeError("Evidence plan changed")

    with REUSE.directory(destination.parent) as parent:
        info = os.fstat(parent)

        if (
            info.st_uid != os.geteuid()
            or info.st_mode & 0o022
        ):
            raise RuntimeError(
                "Unsafe evidence parent directory"
            )

        with tempfile.TemporaryDirectory(
            prefix=".loom-evidence-",
            dir=destination.parent,
        ) as temporary:
            stage = Path(temporary)

            key_provider(stage / KEY_NAME)

            for entry in plan["files"]:
                downloader(
                    entry, stage / entry["name"]
                )

            verifier(stage)

            # Reserve the final directory without overwrite.
            os.mkdir(
                destination.name, 0o700, dir_fd=parent
            )

            published = []

            try:
                with REUSE.directory(destination) as final:
                    with REUSE.directory(stage) as staged:
                        for name in (
                            "SHA256SUMS",
                            "SHA256SUMS.sign",
                            KEY_NAME,
                        ):
                            os.link(
                                name, name,
                                src_dir_fd=staged,
                                dst_dir_fd=final,
                                follow_symlinks=False,
                            )

                            published.append(name)

                    os.fsync(final)

                verifier(destination)
                os.fsync(parent)

            except BaseException:
                with REUSE.directory(destination) as final:
                    for name in published:
                        os.unlink(name, dir_fd=final)

                os.rmdir(
                    destination.name, dir_fd=parent
                )
                raise

    return "ACQUIRED"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--execute", action="store_true"
    )

    args = parser.parse_args()

    if os.geteuid() == 0:
        raise RuntimeError("Run as a normal user")

    destination = (
        ROOT / "iso" /
        (f"debian-{ISO.PINNED_RELEASE}-evidence")
    )

    if args.execute:
        result = acquire(destination)
        print(f"DEBIAN_EVIDENCE_RESULT={result}")
        return 2 if result == "DENIED" else 0

    print(json.dumps(
        acquisition_plan(destination),
        indent=2,
    ))

    print(
        "SYSTEM_KEYRING_PRESENT="
        + str(KEYRING.is_file())
    )
    print("MODE=READ_ONLY")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (
        OSError, ValueError, RuntimeError,
        subprocess.SubprocessError,
    ) as error:
        print(
            f"DEBIAN_EVIDENCE_ERROR={error}",
            file=sys.stderr,
        )
        raise SystemExit(1)
