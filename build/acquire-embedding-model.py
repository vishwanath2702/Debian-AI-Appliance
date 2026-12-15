#!/usr/bin/python3
"""Acquire the pinned Pragna embedding model archive."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parent.parent

DESTINATION = (
    ROOT / "payload/images/nomic-embed-text-ollama.tar"
)

ARCHIVE_SHA256 = 'c7c5ab21092400fe75137ed90efa931aaf804000c9fca6e04ac9d809575a3ebd'
MANIFEST_NAME = 'manifests/registry.ollama.ai/library/nomic-embed-text/latest'
MANIFEST = b'{"schemaVersion":2,"mediaType":"application/vnd.docker.distribution.manifest.v2+json","config":{"mediaType":"application/vnd.docker.container.image.v1+json","digest":"sha256:31df23ea7daa448f9ccdbbcecce6c14689c8552222b80defd3830707c0139d4f","size":420},"layers":[{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:970aa74c0a90ef7482477cf803618e776e173c007bf957f635f1015bfcfef0e6","size":274290656},{"mediaType":"application/vnd.ollama.image.license","digest":"sha256:c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4","size":11357},{"mediaType":"application/vnd.ollama.image.params","digest":"sha256:ce4a164fc04605703b485251fe9f1a181688ba0eb6badb80cc6335c0de17ca0d","size":17}]}'
ARCHIVE_SIZE = 274309120

REGISTRY = (
    "https://registry.ollama.ai/v2/"
    "library/nomic-embed-text/blobs/"
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(
            stream, "sha256"
        ).hexdigest()


def descriptors():
    model = json.loads(MANIFEST)
    return [model["config"], *model["layers"]]


def verify_archive(path):
    require(
        path.is_file() and not path.is_symlink(),
        "Missing or unsafe embedding archive",
    )

    require(
        path.stat().st_size == ARCHIVE_SIZE,
        "Embedding archive size mismatch",
    )

    require(
        digest(path) == ARCHIVE_SHA256,
        "Embedding archive checksum mismatch",
    )


def fetch_blob(descriptor, destination):
    reference = descriptor["digest"]
    size = descriptor["size"]

    require(
        re.fullmatch(r"sha256:[0-9a-f]{64}", reference),
        "Invalid blob digest",
    )

    require(
        isinstance(size, int) and 0 < size <= 512 * 1024**2,
        "Invalid blob size",
    )

    print(
        f"Downloading {reference} ({size} bytes)",
        flush=True,
    )

    subprocess.run([
        "/usr/bin/curl",
        "--disable",
        "--fail",
        "--location",
        "--proto", "=https",
        "--proto-redir", "=https",
        "--connect-timeout", "30",
        "--max-time", "1800",
        "--max-filesize", str(size),
        "--retry", "2",
        "--progress-bar",
        "--output", str(destination),
        REGISTRY + reference,
    ], check=True)

    require(
        destination.stat().st_size == size,
        "Downloaded blob size mismatch",
    )

    require(
        digest(destination) == reference.split(":")[1],
        "Downloaded blob checksum mismatch",
    )

    print("BLOB_VERIFIED=" + reference, flush=True)


def add_member(bundle, name, size, stream):
    member = tarfile.TarInfo(name)
    member.size = size
    member.mode = 0o644
    member.uid = member.gid = 0
    member.mtime = 0
    bundle.addfile(member, stream)


def assemble(destination, blobs):
    with destination.open("xb") as output:
        with tarfile.open(
            fileobj=output,
            mode="w",
            format=tarfile.USTAR_FORMAT,
        ) as bundle:

            add_member(
                bundle,
                MANIFEST_NAME,
                len(MANIFEST),
                io.BytesIO(MANIFEST),
            )

            for descriptor, path in zip(
                descriptors(), blobs, strict=True
            ):
                reference = descriptor["digest"]

                require(
                    path.stat().st_size == descriptor["size"],
                    "Blob size mismatch",
                )

                require(
                    digest(path) == reference.split(":")[1],
                    "Blob checksum mismatch",
                )

                name = (
                    "blobs/"
                    + reference.replace(":", "-", 1)
                )

                with path.open("rb") as stream:
                    add_member(
                        bundle,
                        name,
                        descriptor["size"],
                        stream,
                    )

        output.flush()
        os.fsync(output.fileno())

    verify_archive(destination)


def acquire(destination=DESTINATION):
    destination = Path(destination)

    require(
        os.geteuid() != 0,
        "Run without root privileges",
    )

    require(
        destination.parent.is_dir()
        and destination.parent.resolve()
        == destination.parent.absolute(),
        "Unsafe publication directory",
    )

    if destination.exists() or destination.is_symlink():
        verify_archive(destination)
        print("EMBEDDING_ARCHIVE_REUSED=PASS")
        return

    require(
        shutil.disk_usage(destination.parent).free
        >= 1024**3,
        "Insufficient storage",
    )

    with tempfile.TemporaryDirectory(
        prefix=".loom-embedding-",
        dir=destination.parent,
    ) as temporary:

        stage = Path(temporary)
        blobs = []

        for index, descriptor in enumerate(descriptors()):
            path = stage / f"blob-{index}"
            fetch_blob(descriptor, path)
            blobs.append(path)

        candidate = stage / "candidate.tar"

        assemble(candidate, blobs)

        os.link(candidate, destination)

        try:
            verify_archive(destination)

            fd = os.open(
                destination.parent,
                os.O_RDONLY | os.O_DIRECTORY,
            )

            try:
                os.fsync(fd)
            finally:
                os.close(fd)

        except BaseException:
            destination.unlink(missing_ok=True)
            raise

    print("EMBEDDING_ARCHIVE_PUBLISHED=PASS")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--verify-only", action="store_true")
    args = parser.parse_args()

    if args.verify_only:
        verify_archive(DESTINATION)
        print("EMBEDDING_ARCHIVE_VERIFIED=PASS")
    else:
        acquire()


if __name__ == "__main__":
    main()
