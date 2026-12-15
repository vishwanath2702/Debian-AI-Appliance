#!/usr/bin/python3
"""Deterministic acquisition of pinned container images."""

import argparse
from contextlib import ExitStack
import gzip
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
NAMES = ("PGVECTOR", "TIKA", "SEARXNG", "OPEN_WEBUI")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(
            stream, "sha256"
        ).hexdigest()


def settings():
    result = {}

    for line in (
        ROOT / "payload/config/pragna.conf"
    ).read_text().splitlines():
        match = re.fullmatch(
            r'(DAIA_[A-Z0-9_]+)="([^"]*)"',
            line.strip(),
        )

        if match:
            key, value = match.groups()
            require(key not in result, key)
            result[key] = value

    return result


def canonical_reference(reference):
    first = reference.split("/", 1)[0]

    if "." not in first and ":" not in first:
        return "docker.io/" + reference

    return reference


def contract(name):
    values = settings()
    prefix = "DAIA_" + name

    reference = values[prefix + "_IMAGE_REF"]
    repository, tag = reference.rsplit(":", 1)
    remote = canonical_reference(repository)

    trusted = values[prefix + "_IMAGE_DIGEST"]
    image_id = values[prefix + "_DOCKER_IMAGE_ID"]
    checksum = values[prefix + "_ARCHIVE_SHA256"]

    for value in (trusted, image_id):
        require(
            re.fullmatch(r"sha256:[0-9a-f]{64}", value),
            "Invalid image digest",
        )

    require(
        re.fullmatch(r"[0-9a-f]{64}", checksum),
        "Invalid archive checksum",
    )

    require(remote in {
        "docker.io/pgvector/pgvector",
        "docker.io/apache/tika",
        "docker.io/searxng/searxng",
        "ghcr.io/open-webui/open-webui",
    }, "Unsupported repository")

    destination = ROOT / values[prefix + "_IMAGE"]

    require(
        destination.parent == ROOT / "payload/images",
        "Invalid payload destination",
    )

    return {
        "reference": reference,
        "repository": repository,
        "remote": remote,
        "tag": tag,
        "trusted": trusted,
        "image_id": image_id,
        "checksum": checksum,
        "destination": destination,
    }


def encoded(value):
    return json.dumps(
        value, sort_keys=True, separators=(",", ":")
    ).encode("utf-8")


def inspect_config(data, spec):
    require(
        "sha256:" + hashlib.sha256(data).hexdigest()
        == spec["image_id"],
        "Image identity mismatch",
    )

    config = json.loads(data)

    require(
        config["architecture"] == "amd64"
        and config["os"] == "linux",
        "Incorrect image platform",
    )

    ids = config["rootfs"]["diff_ids"]

    require(bool(ids), "Missing image layers")

    for value in ids:
        require(
            re.fullmatch(r"sha256:[0-9a-f]{64}", value),
            "Invalid layer digest",
        )

    return ids


def assemble(spec, config, readers, destination):
    ids = inspect_config(config, spec)

    require(
        len(ids) == len(readers),
        "Layer count mismatch",
    )

    def add(archive, name, stream, size):
        member = tarfile.TarInfo(name)
        member.size = size
        member.mode = 0o644
        member.mtime = 0
        member.uid = 0
        member.gid = 0
        archive.addfile(member, stream)

    def add_bytes(archive, name, data):
        add(archive, name, io.BytesIO(data), len(data))

    with destination.open("xb") as output:
        with tarfile.open(
            fileobj=output, mode="w|"
        ) as archive:

            layers = []
            docker_layers = []
            seen = {}

            for index, (expected, reader) in enumerate(
                zip(ids, readers), 1
            ):
                with tempfile.TemporaryFile(
                    dir=destination.parent
                ) as layer:

                    checksum = hashlib.sha256()
                    size = 0

                    while True:
                        chunk = reader.read(8 * 1024**2)

                        if not chunk:
                            break

                        size += len(chunk)

                        require(
                            size <= 4 * 1024**3,
                            "Layer exceeds size limit",
                        )

                        checksum.update(chunk)
                        layer.write(chunk)

                    require(
                        "sha256:" + checksum.hexdigest()
                        == expected,
                        "Layer content mismatch",
                    )

                    name = "blobs/sha256/" + expected[7:]

                    if expected not in seen:
                        layer.seek(0)
                        add(archive, name, layer, size)
                        seen[expected] = size
                    else:
                        require(
                            seen[expected] == size,
                            "Repeated layer size mismatch",
                        )

                    layers.append({
                        "mediaType":
                            "application/vnd.oci.image.layer.v1.tar",
                        "digest": expected,
                        "size": size,
                    })

                    docker_layers.append(name)

                    print(
                        f"LAYER_{index}=VERIFIED "
                        f"BYTES={size}",
                        flush=True,
                    )

            config_name = (
                "blobs/sha256/" + spec["image_id"][7:]
            )

            add_bytes(archive, config_name, config)

            manifest = encoded({
                "schemaVersion": 2,
                "mediaType":
                    "application/vnd.oci.image.manifest.v1+json",
                "config": {
                    "mediaType":
                        "application/vnd.oci.image.config.v1+json",
                    "digest": spec["image_id"],
                    "size": len(config),
                },
                "layers": layers,
            })

            manifest_digest = hashlib.sha256(
                manifest
            ).hexdigest()

            add_bytes(
                archive,
                "blobs/sha256/" + manifest_digest,
                manifest,
            )

            add_bytes(archive, "oci-layout", encoded({
                "imageLayoutVersion": "1.0.0",
            }))

            add_bytes(archive, "index.json", encoded({
                "schemaVersion": 2,
                "mediaType":
                    "application/vnd.oci.image.index.v1+json",
                "manifests": [{
                    "mediaType":
                        "application/vnd.oci.image.manifest.v1+json",
                    "digest": "sha256:" + manifest_digest,
                    "size": len(manifest),
                    "platform": {
                        "architecture": "amd64",
                        "os": "linux",
                    },
                    "annotations": {
                        "io.containerd.image.name":
                            spec["reference"],
                        "org.opencontainers.image.ref.name":
                            spec["tag"],
                    },
                }],
            }))

            add_bytes(archive, "manifest.json", encoded([{
                "Config": config_name,
                "RepoTags": [spec["reference"]],
                "Layers": docker_layers,
            }]))

            add_bytes(archive, "repositories", encoded({
                spec["repository"]: {
                    spec["tag"]: ids[-1][7:],
                },
            }))

        output.flush()
        os.fsync(output.fileno())


def convert_existing(spec, destination):
    source = spec["destination"]

    require(
        source.is_file() and not source.is_symlink(),
        "Missing or unsafe existing archive",
    )

    require(
        digest(source) == spec["checksum"],
        "Existing archive checksum mismatch",
    )

    with tarfile.open(source, "r:") as archive:
        names = archive.getnames()

        require(
            len(names) == len(set(names)),
            "Duplicate archive member",
        )

        def member(name, limit=None):
            item = archive.getmember(name)

            require(item.isfile(), "Invalid archive member")

            if limit is not None:
                require(
                    item.size <= limit,
                    "Oversized member",
                )

            return archive.extractfile(item)

        with member("manifest.json", 4 * 1024**2) as stream:
            manifest = json.load(stream)

        require(len(manifest) == 1, "Invalid manifest")

        entry = manifest[0]
        tags = entry["RepoTags"]

        require(
            isinstance(tags, list)
            and len(tags) == 1
            and canonical_reference(tags[0])
                == canonical_reference(spec["reference"]),
            "Unexpected runtime tag: " + repr(tags),
        )

        print("RUNTIME_REFERENCE=VERIFIED", flush=True)

        with member(entry["Config"], 16 * 1024**2) as stream:
            config = stream.read()

        with ExitStack() as stack:
            readers = [
                stack.enter_context(member(name))
                for name in entry["Layers"]
            ]

            assemble(spec, config, readers, destination)


def acquire(spec, stage, destination):
    remote = "docker://" + spec["remote"]
    pinned = remote + "@" + spec["trusted"]

    raw = subprocess.check_output([
        "/usr/bin/skopeo",
        "inspect", "--raw", pinned,
    ], timeout=180)

    require(
        "sha256:" + hashlib.sha256(raw).hexdigest()
        == spec["trusted"],
        "Registry manifest digest mismatch",
    )

    top = json.loads(raw)

    if "manifests" in top:
        candidates = [
            item for item in top["manifests"]
            if item.get("platform", {}).get("os")
                == "linux"
            and item.get("platform", {}).get(
                "architecture"
            ) == "amd64"
        ]

        require(
            len(candidates) == 1,
            "Ambiguous amd64 manifest",
        )

        selected = candidates[0]["digest"]
        size = candidates[0]["size"]

    else:
        selected = spec["trusted"]
        size = len(raw)

    require(
        re.fullmatch(r"sha256:[0-9a-f]{64}", selected),
        "Invalid selected manifest digest",
    )

    directory = stage / "blobs"
    directory.mkdir(mode=0o700)

    subprocess.run([
        "/usr/bin/skopeo",
        "--override-os", "linux",
        "--override-arch", "amd64",
        "copy", "--preserve-digests",
        remote + "@" + selected,
        "dir:" + str(directory),
    ], check=True, timeout=3600)

    data = (directory / "manifest.json").read_bytes()

    require(
        len(data) == size
        and "sha256:" + hashlib.sha256(data).hexdigest()
        == selected,
        "Selected manifest mismatch",
    )

    manifest = json.loads(data)

    def blob(descriptor):
        expected = descriptor["digest"]

        require(
            re.fullmatch(r"sha256:[0-9a-f]{64}", expected),
            "Invalid blob digest",
        )

        path = directory / expected[7:]

        require(
            path.is_file() and not path.is_symlink(),
            "Invalid blob file",
        )

        require(
            path.stat().st_size == descriptor["size"]
            and digest(path) == expected[7:],
            "Blob integrity mismatch",
        )

        return path

    require(
        manifest["config"]["digest"] == spec["image_id"],
        "Manifest image identity mismatch",
    )

    config_path = blob(manifest["config"])

    require(
        config_path.stat().st_size <= 16 * 1024**2,
        "Oversized configuration",
    )

    config = config_path.read_bytes()
    inspect_config(config, spec)

    with ExitStack() as stack:
        readers = []

        for descriptor in manifest["layers"]:
            path = blob(descriptor)
            media = descriptor["mediaType"]

            if media in (
                "application/vnd.oci.image.layer.v1.tar+gzip",
                "application/vnd.docker.image.rootfs.diff.tar.gzip",
            ):
                reader = gzip.open(path, "rb")

            elif media == "application/vnd.oci.image.layer.v1.tar":
                reader = path.open("rb")

            else:
                raise ValueError(
                    "Unsupported layer type: " + media
                )

            readers.append(stack.enter_context(reader))

        assemble(spec, config, readers, destination)



def publish_verified(name, destination, expected_checksum):
    require(
        re.fullmatch(r"[0-9a-f]{64}", expected_checksum),
        "Invalid expected archive checksum",
    )

    destination = Path(destination)

    require(
        destination.parent.is_dir()
        and not destination.parent.is_symlink(),
        "Invalid publication directory",
    )

    if destination.exists() or destination.is_symlink():
        require(
            destination.is_file()
            and not destination.is_symlink(),
            "Unsafe existing archive",
        )

        require(
            digest(destination) == expected_checksum,
            "Existing archive checksum mismatch",
        )

        print("VERIFIED_ARCHIVE_REUSED=PASS", flush=True)
        return destination

    spec = contract(name)

    with tempfile.TemporaryDirectory(
        prefix=".loom-publish-",
        dir=destination.parent,
    ) as temporary:

        stage = Path(temporary)
        candidate = stage / "candidate.tar"

        acquire(spec, stage, candidate)

        require(
            digest(candidate) == expected_checksum,
            "Acquired archive checksum mismatch",
        )

        os.link(candidate, destination)

        try:
            require(
                digest(destination) == expected_checksum,
                "Published archive checksum mismatch",
            )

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

    print("VERIFIED_ARCHIVE_PUBLISHED=PASS", flush=True)
    return destination




def acquire_production():
    require(
        os.getuid() != 0,
        "Run without root privileges",
    )

    for name in NAMES:
        spec = contract(name)

        print(
            f"\n=== PRODUCTION PAYLOAD {name} ===",
            flush=True,
        )

        publish_verified(
            name,
            spec["destination"],
            spec["checksum"],
        )

    print("PRODUCTION_CONTAINER_PAYLOADS=PASS")



def main():
    parser = argparse.ArgumentParser()

    parser.add_argument(
        "--image", choices=NAMES, required=True,
    )

    parser.add_argument(
        "--candidate", type=Path, required=True,
    )

    parser.add_argument(
        "--from-existing", action="store_true",
    )

    args = parser.parse_args()

    require(
        os.getuid() != 0,
        "Run without root privileges",
    )

    spec = contract(args.image)

    require(
        not args.candidate.exists()
        and not args.candidate.is_symlink(),
        "Candidate already exists",
    )

    require(
        shutil.disk_usage(Path.home()).free >= 5 * 1024**3,
        "Insufficient staging space",
    )

    with tempfile.TemporaryDirectory(
        prefix=".loom-container-", dir=Path.home(),
    ) as temporary:

        stage = Path(temporary)
        archive = stage / "candidate.tar"

        if args.from_existing:
            convert_existing(spec, archive)
        else:
            acquire(spec, stage, archive)

        checksum = digest(archive)
        created = False

        try:
            with args.candidate.open("xb") as output:
                created = True

                with archive.open("rb") as source:
                    shutil.copyfileobj(
                        source, output, 8 * 1024**2
                    )

                output.flush()
                os.fsync(output.fileno())

            require(
                digest(args.candidate) == checksum,
                "Candidate copy mismatch",
            )

        except BaseException:
            if created:
                args.candidate.unlink(missing_ok=True)
            raise

        print("CANDIDATE_SHA256=" + checksum)
        print("CANDIDATE_BYTES=" + str(
            args.candidate.stat().st_size
        ))
        print("CONTAINER_CANDIDATE=PASS")


if __name__ == "__main__":
    import sys
    if sys.argv[1:] == ["--production"]:
        acquire_production()
    else:
        main()
