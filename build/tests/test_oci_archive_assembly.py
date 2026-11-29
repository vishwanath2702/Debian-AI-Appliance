import importlib.util
import io
import json
import sys
import tarfile
import tempfile
import os
import unittest
from pathlib import Path
import gzip
import hashlib


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location("daia_oci_archive", FETCHER)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class OCIArchiveAssemblyTests(unittest.TestCase):
    def fixture(self):
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:") as archive:
            payload = b"synthetic OCI layer\\n"
            member = tarfile.TarInfo("hello.txt")
            member.size = len(payload)
            member.mtime = 0
            member.uid = 0
            member.gid = 0
            member.mode = 0o644
            archive.addfile(member, io.BytesIO(payload))

        raw_layer = buffer.getvalue()
        compressed = gzip.compress(raw_layer, mtime=0)
        blob_digest = "sha256:" + hashlib.sha256(compressed).hexdigest()
        diff_id = "sha256:" + hashlib.sha256(raw_layer).hexdigest()

        config = {
            "architecture": "amd64",
            "os": "linux",
            "rootfs": {"type": "layers", "diff_ids": [diff_id]},
        }
        config_bytes = json.dumps(config, sort_keys=True).encode()
        config_digest = "sha256:" + hashlib.sha256(config_bytes).hexdigest()

        manifest = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": config_digest,
                "size": len(config_bytes),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": blob_digest,
                "size": len(compressed),
            }],
        }

        return manifest, config_bytes, compressed

    def assemble(self, directory, manifest, config, layer):
        return MODULE.assemble_verified_oci_archive(
            manifest=manifest,
            config_bytes=config,
            compressed_layers=(io.BytesIO(layer),),
            runtime_reference="pgvector/pgvector:pg17",
            destination=directory / "pgvector.tar",
        )

    def test_produces_deterministic_hybrid_archive(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            result = self.assemble(directory, manifest, config, layer)

            self.assertEqual(result, directory / "pgvector.tar")

            with tarfile.open(result, "r:") as archive:
                names = set(archive.getnames())
                self.assertIn("manifest.json", names)
                self.assertIn("index.json", names)
                self.assertIn("oci-layout", names)
                self.assertIn("repositories", names)

                docker_manifest = json.load(
                    archive.extractfile("manifest.json")
                )
                self.assertEqual(
                    docker_manifest[0]["RepoTags"],
                    ["pgvector/pgvector:pg17"],
                )
                self.assertEqual(len(docker_manifest[0]["Layers"]), 1)

                layer_path = docker_manifest[0]["Layers"][0]
                layer_bytes = archive.extractfile(layer_path).read()

                self.assertEqual(
                    hashlib.sha256(layer_bytes).hexdigest(),
                    json.loads(config)["rootfs"]["diff_ids"][0][7:],
                )

                with tarfile.open(
                    fileobj=io.BytesIO(layer_bytes), mode="r:"
                ) as layer_archive:
                    self.assertEqual(
                        layer_archive.extractfile("hello.txt").read(),
                        b"synthetic OCI layer\\n",
                    )

    def test_rejects_mismatched_uncompressed_diff_id(self):
        manifest, config, layer = self.fixture()
        modified = json.loads(config)
        modified["rootfs"]["diff_ids"][0] = "sha256:" + "0" * 64
        modified_bytes = json.dumps(modified, sort_keys=True).encode()
        manifest["config"]["digest"] = (
            "sha256:" + hashlib.sha256(modified_bytes).hexdigest()
        )
        manifest["config"]["size"] = len(modified_bytes)

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            with self.assertRaises(ValueError):
                self.assemble(directory, manifest, modified_bytes, layer)
            self.assertFalse((directory / "pgvector.tar").exists())

    def test_does_not_overwrite_existing_archive(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = directory / "pgvector.tar"
            destination.write_bytes(b"existing archive")

            with self.assertRaises((FileExistsError, ValueError, OSError)):
                self.assemble(directory, manifest, config, layer)

            self.assertEqual(destination.read_bytes(), b"existing archive")


    def test_rejects_corrupted_gzip_layer(self):
        manifest, config, layer = self.fixture()
        corrupted = bytearray(layer)
        corrupted[-8] ^= 0x01

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)

            with self.assertRaises((ValueError, OSError)):
                self.assemble(
                    directory, manifest, config, bytes(corrupted)
                )

            self.assertFalse((directory / "pgvector.tar").exists())

    def test_rejects_truncated_gzip_layer(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)

            with self.assertRaises((ValueError, OSError)):
                self.assemble(
                    directory, manifest, config, layer[:-8]
                )

            self.assertFalse((directory / "pgvector.tar").exists())

    def test_rejects_symlink_archive_destination(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            protected = directory / "protected.txt"
            protected.write_bytes(b"do not modify")

            destination = directory / "pgvector.tar"
            destination.symlink_to(protected)

            with self.assertRaises((ValueError, OSError)):
                self.assemble(directory, manifest, config, layer)

            self.assertTrue(destination.is_symlink())
            self.assertEqual(protected.read_bytes(), b"do not modify")


    def test_rejects_symlinked_parent_directory(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            root = Path(temporary)
            real_parent = root / "real"
            real_parent.mkdir(mode=0o700)
            linked_parent = root / "linked"
            linked_parent.symlink_to(real_parent, target_is_directory=True)

            with self.assertRaises((ValueError, OSError)):
                MODULE.assemble_verified_oci_archive(
                    manifest=manifest,
                    config_bytes=config,
                    compressed_layers=(io.BytesIO(layer),),
                    runtime_reference="pgvector/pgvector:pg17",
                    destination=linked_parent / "pgvector.tar",
                )

            self.assertFalse((real_parent / "pgvector.tar").exists())




    def test_deduplicates_identical_layers(self):
        manifest, config, layer = self.fixture()
        descriptor = dict(manifest["layers"][0])
        manifest["layers"].append(descriptor)

        config_payload = json.loads(config)
        config_payload["rootfs"]["diff_ids"].append(
            config_payload["rootfs"]["diff_ids"][0]
        )
        config = json.dumps(config_payload, sort_keys=True).encode()
        manifest["config"]["digest"] = (
            "sha256:" + hashlib.sha256(config).hexdigest()
        )
        manifest["config"]["size"] = len(config)

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            destination = MODULE.assemble_verified_oci_archive(
                manifest=manifest,
                config_bytes=config,
                compressed_layers=(io.BytesIO(layer), io.BytesIO(layer)),
                runtime_reference="pgvector/pgvector:pg17",
                destination=Path(temporary) / "pgvector.tar",
            )

            with tarfile.open(destination, "r:") as archive:
                names = archive.getnames()
                docker = json.load(archive.extractfile("manifest.json"))
                layer_names = docker[0]["Layers"]

                self.assertEqual(len(layer_names), 2)
                self.assertEqual(layer_names[0], layer_names[1])
                self.assertEqual(names.count(layer_names[0]), 1)
                self.assertEqual(len(names), len(set(names)))

    def test_deduplicates_different_gzip_encodings(self):
        manifest, config, layer = self.fixture()
        raw = gzip.decompress(layer)
        alternate = gzip.compress(raw, compresslevel=1, mtime=0)

        self.assertNotEqual(layer, alternate)

        descriptor = dict(manifest["layers"][0])
        descriptor["digest"] = (
            "sha256:" + hashlib.sha256(alternate).hexdigest()
        )
        descriptor["size"] = len(alternate)
        manifest["layers"].append(descriptor)

        config_payload = json.loads(config)
        config_payload["rootfs"]["diff_ids"].append(
            config_payload["rootfs"]["diff_ids"][0]
        )
        config = json.dumps(config_payload, sort_keys=True).encode()
        manifest["config"]["digest"] = (
            "sha256:" + hashlib.sha256(config).hexdigest()
        )
        manifest["config"]["size"] = len(config)

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            destination = MODULE.assemble_verified_oci_archive(
                manifest=manifest,
                config_bytes=config,
                compressed_layers=(
                    io.BytesIO(layer),
                    io.BytesIO(alternate),
                ),
                runtime_reference="pgvector/pgvector:pg17",
                destination=Path(temporary) / "pgvector.tar",
            )

            with tarfile.open(destination, "r:") as archive:
                names = archive.getnames()
                docker = json.load(archive.extractfile("manifest.json"))
                layer_names = docker[0]["Layers"]

                self.assertEqual(len(layer_names), 2)
                self.assertEqual(layer_names[0], layer_names[1])
                self.assertEqual(names.count(layer_names[0]), 1)
                self.assertEqual(len(names), len(set(names)))




    def test_cleans_archive_after_file_fsync_failure(self):
        from unittest.mock import patch

        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = directory / "pgvector.tar"

            with patch.object(
                MODULE.os, "fsync",
                side_effect=OSError("injected file fsync failure"),
            ):
                with self.assertRaises(OSError):
                    self.assemble(directory, manifest, config, layer)

            self.assertFalse(destination.exists())
            self.assertEqual(list(directory.iterdir()), [])

    def test_reports_archive_directory_durability_failure(self):
        from unittest.mock import patch

        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = directory / "pgvector.tar"
            original_fsync = MODULE.os.fsync

            def fail_directory_fsync(fd):
                import stat

                if stat.S_ISDIR(MODULE.os.fstat(fd).st_mode):
                    raise OSError("injected directory fsync failure")

                return original_fsync(fd)

            with patch.object(
                MODULE.os, "fsync",
                side_effect=fail_directory_fsync,
            ):
                with self.assertRaises(
                    MODULE.OCIPublicationDurabilityError
                ):
                    self.assemble(directory, manifest, config, layer)

            self.assertTrue(destination.is_file())
            self.assertEqual(list(directory.iterdir()), [destination])

    def test_cleans_archive_after_publication_link_failure(self):
        from unittest.mock import patch

        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = directory / "pgvector.tar"

            with patch.object(
                MODULE.os, "link",
                side_effect=OSError("injected publication link failure"),
            ):
                with self.assertRaises(OSError):
                    self.assemble(directory, manifest, config, layer)

            self.assertFalse(destination.exists())
            self.assertEqual(list(directory.iterdir()), [])




    def test_retries_temporary_cleanup_after_publication(self):
        from unittest.mock import patch

        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = directory / "pgvector.tar"
            original_unlink = MODULE.os.unlink
            failures = [0]

            def fail_once(path, *args, **kwargs):
                if (
                    isinstance(path, str)
                    and path.startswith(".oci-archive-")
                    and failures[0] == 0
                ):
                    failures[0] += 1
                    raise OSError("injected temporary unlink failure")

                return original_unlink(path, *args, **kwargs)

            with patch.object(
                MODULE.os, "unlink", side_effect=fail_once
            ):
                with self.assertRaises(
                    MODULE.OCIPublicationDurabilityError
                ):
                    self.assemble(directory, manifest, config, layer)

            self.assertEqual(failures[0], 1)
            self.assertTrue(destination.is_file())
            self.assertEqual(list(directory.iterdir()), [destination])




    def test_published_oci_metadata_integrity(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = self.assemble(
                directory, manifest, config, layer
            )

            with tarfile.open(destination, "r:") as archive:
                names = archive.getnames()
                self.assertEqual(len(names), len(set(names)))

                def read_json(name):
                    return json.loads(archive.extractfile(name).read())

                def verify_blob(descriptor):
                    digest = descriptor["digest"]
                    name = "blobs/sha256/" + digest[7:]
                    content = archive.extractfile(name).read()

                    self.assertEqual(
                        hashlib.sha256(content).hexdigest(),
                        digest[7:],
                    )
                    self.assertEqual(len(content), descriptor["size"])
                    return content

                layout = read_json("oci-layout")
                self.assertEqual(
                    layout["imageLayoutVersion"], "1.0.0"
                )

                index = read_json("index.json")
                self.assertEqual(index["schemaVersion"], 2)
                self.assertEqual(len(index["manifests"]), 1)

                descriptor = index["manifests"][0]
                self.assertEqual(
                    descriptor["platform"],
                    {"architecture": "amd64", "os": "linux"},
                )

                converted = json.loads(verify_blob(descriptor))
                self.assertEqual(converted["schemaVersion"], 2)

                archived_config = verify_blob(converted["config"])
                self.assertEqual(archived_config, config)

                config_payload = json.loads(archived_config)
                diff_ids = config_payload["rootfs"]["diff_ids"]
                layers = converted["layers"]

                self.assertEqual(len(layers), len(diff_ids))

                docker = read_json("manifest.json")
                self.assertEqual(len(docker), 1)
                self.assertEqual(
                    docker[0]["RepoTags"],
                    ["pgvector/pgvector:pg17"],
                )

                self.assertEqual(
                    docker[0]["Config"],
                    "blobs/sha256/" + converted["config"]["digest"][7:],
                )

                self.assertEqual(
                    len(docker[0]["Layers"]), len(layers)
                )

                for position, layer_descriptor in enumerate(layers):
                    self.assertEqual(
                        layer_descriptor["mediaType"],
                        "application/vnd.oci.image.layer.v1.tar",
                    )

                    self.assertEqual(
                        layer_descriptor["digest"],
                        diff_ids[position],
                    )

                    expected_name = (
                        "blobs/sha256/" + diff_ids[position][7:]
                    )

                    self.assertEqual(
                        docker[0]["Layers"][position],
                        expected_name,
                    )

                    verify_blob(layer_descriptor)




    def test_docker_repositories_matches_final_layer(self):
        manifest, config, layer = self.fixture()

        with tempfile.TemporaryDirectory(dir=Path.home()) as temporary:
            directory = Path(temporary)
            destination = self.assemble(
                directory, manifest, config, layer
            )

            with tarfile.open(destination, "r:") as archive:
                docker = json.load(
                    archive.extractfile("manifest.json")
                )
                repositories = json.load(
                    archive.extractfile("repositories")
                )

                self.assertEqual(len(docker), 1)
                self.assertEqual(
                    docker[0]["RepoTags"],
                    ["pgvector/pgvector:pg17"],
                )

                final_layer = docker[0]["Layers"][-1]
                self.assertTrue(
                    final_layer.startswith("blobs/sha256/")
                )

                final_digest = final_layer.split("/")[-1]

                self.assertEqual(
                    repositories,
                    {
                        "pgvector/pgvector": {
                            "pg17": final_digest
                        }
                    },
                )

                config_payload = json.loads(config)
                self.assertEqual(
                    final_digest,
                    config_payload["rootfs"]["diff_ids"][-1][7:],
                )




if __name__ == "__main__":
    unittest.main()
