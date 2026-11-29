import hashlib
import importlib.util
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch


FETCHER = Path(__file__).resolve().parents[1] / "fetch-oci-image.py"
SPEC = importlib.util.spec_from_file_location(
    "daia_oci_manifest_resolution", FETCHER
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def encoded(payload):
    return json.dumps(
        payload, sort_keys=True, separators=(",", ":")
    ).encode()


def digest(payload):
    return "sha256:" + hashlib.sha256(payload).hexdigest()


class OCIManifestResolutionTests(unittest.TestCase):
    def test_resolves_pinned_index_to_amd64_manifest(self):
        config = encoded({
            "architecture": "amd64",
            "os": "linux",
            "rootfs": {
                "type": "layers",
                "diff_ids": ["sha256:" + "c" * 64],
            },
        })

        image = encoded({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": digest(config),
                "size": len(config),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": "sha256:" + "d" * 64,
                "size": 128,
            }],
        })

        index = encoded({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.index.v1+json",
            "manifests": [{
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": digest(image),
                "size": len(image),
                "platform": {"os": "linux", "architecture": "amd64"},
            }],
        })

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            digest(index),
        )

        base = (
            "https://registry-1.docker.io/v2/"
            "pgvector/pgvector/manifests/"
        )

        responses = {
            base + digest(index): index,
            base + digest(image): image,
        }
        requests = []

        def fake_fetch(
            url,
            trusted_digest,
            max_bytes,
            connection_factory=None,
            bearer_token=None,
        ):
            requests.append((url, trusted_digest, bearer_token))
            payload = responses[url]
            MODULE.verify_oci_manifest_bytes(
                payload, trusted_digest, len(payload)
            )
            return payload

        with patch.object(
            MODULE,
            "fetch_verified_oci_manifest",
            side_effect=fake_fetch,
        ):
            result = MODULE.resolve_pgvector_oci_manifest(
                plan,
                bearer_token="test-token",
            )

        self.assertEqual(len(requests), 2)
        self.assertEqual(
            [request[1] for request in requests],
            [digest(index), digest(image)],
        )
        self.assertTrue(
            all(request[2] == "test-token" for request in requests)
        )
        self.assertEqual(
            result["config"]["digest"],
            digest(config),
        )


    def resolve_fixture(self, mutation=None, selected_mutation=None):
        config = encoded({"architecture": "amd64", "os": "linux"})
        image = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": digest(config),
                "size": len(config),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
                "digest": "sha256:" + "d" * 64,
                "size": 128,
            }],
        }

        image_bytes = encoded(image)
        index = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.index.v1+json",
            "manifests": [{
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": digest(image_bytes),
                "size": len(image_bytes),
                "platform": {"os": "linux", "architecture": "amd64"},
            }],
        }

        if mutation:
            mutation(index)

        index_bytes = encoded(index)
        trusted_index_digest = digest(index_bytes)

        if selected_mutation:
            image_bytes = selected_mutation(image_bytes)

        responses = [index_bytes, image_bytes]
        calls = []

        def fake_fetch(
            url,
            trusted_digest,
            max_bytes,
            connection_factory=None,
            bearer_token=None,
        ):
            calls.append((url, trusted_digest, max_bytes))
            payload = responses[len(calls) - 1]
            MODULE.verify_oci_manifest_bytes(
                payload, trusted_digest, len(payload)
            )
            return payload

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            trusted_index_digest,
        )

        with patch.object(
            MODULE,
            "fetch_verified_oci_manifest",
            side_effect=fake_fetch,
        ):
            return MODULE.resolve_pgvector_oci_manifest(
                plan, bearer_token="test-token"
            )

    def test_accepts_docker_attestation_for_selected_image(self):
        def mutate(index):
            selected = index["manifests"][0]
            index["manifests"].append({
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": "sha256:" + "a" * 64,
                "size": 564,
                "platform": {
                    "os": "unknown",
                    "architecture": "unknown",
                },
                "annotations": {
                    "vnd.docker.reference.type": "attestation-manifest",
                    "vnd.docker.reference.digest": selected["digest"],
                },
            })

        result = self.resolve_fixture(mutation=mutate)
        self.assertEqual(result["schemaVersion"], 2)

    def test_rejects_unrecognized_unknown_platform(self):
        def mutate(index):
            index["manifests"].append({
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": "sha256:" + "a" * 64,
                "size": 564,
                "platform": {
                    "os": "unknown",
                    "architecture": "unknown",
                },
            })

        with self.assertRaises(MODULE.OCIManifestError):
            self.resolve_fixture(mutation=mutate)

    def test_rejects_attestation_with_unknown_reference(self):
        def mutate(index):
            index["manifests"].append({
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": "sha256:" + "a" * 64,
                "size": 564,
                "platform": {
                    "os": "unknown",
                    "architecture": "unknown",
                },
                "annotations": {
                    "vnd.docker.reference.type": "attestation-manifest",
                    "vnd.docker.reference.digest": "sha256:" + "b" * 64,
                },
            })

        with self.assertRaises(MODULE.OCIManifestError):
            self.resolve_fixture(mutation=mutate)

    def test_rejects_partial_unknown_platform(self):
        def mutate(index):
            index["manifests"].append({
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": "sha256:" + "a" * 64,
                "size": 564,
                "platform": {
                    "os": "linux",
                    "architecture": "unknown",
                },
            })

        with self.assertRaises(MODULE.OCIManifestError):
            self.resolve_fixture(mutation=mutate)

    def test_rejects_missing_amd64_manifest(self):
        def mutate(index):
            index["manifests"][0]["platform"]["architecture"] = "arm64"

        with self.assertRaises(MODULE.OCIManifestError):
            self.resolve_fixture(mutation=mutate)

    def test_rejects_duplicate_amd64_manifests(self):
        def mutate(index):
            index["manifests"].append(
                dict(index["manifests"][0])
            )

        with self.assertRaises(MODULE.OCIManifestError):
            self.resolve_fixture(mutation=mutate)

    def test_rejects_tampered_selected_manifest(self):
        def tamper(payload):
            return payload + b" "

        with self.assertRaises(MODULE.OCIBlobIntegrityError):
            self.resolve_fixture(selected_mutation=tamper)

    def test_rejects_selected_manifest_size_mismatch(self):
        def mutate(index):
            index["manifests"][0]["size"] += 1

        with self.assertRaises(MODULE.OCIManifestError):
            self.resolve_fixture(mutation=mutate)

    def test_rejects_tampered_top_level_index(self):
        original = MODULE.fetch_verified_oci_manifest

        def tampered_fetch(
            url,
            trusted_digest,
            max_bytes,
            connection_factory=None,
            bearer_token=None,
        ):
            payload = b'{"schemaVersion":2,"manifests":[]}'
            MODULE.verify_oci_manifest_bytes(
                payload, trusted_digest, len(payload)
            )
            return payload

        plan = MODULE.plan_pgvector_oci_acquisition(
            "pgvector/pgvector:pg17",
            "sha256:" + "0" * 64,
        )

        with patch.object(
            MODULE,
            "fetch_verified_oci_manifest",
            side_effect=tampered_fetch,
        ):
            with self.assertRaises(MODULE.OCIBlobIntegrityError):
                MODULE.resolve_pgvector_oci_manifest(
                    plan, bearer_token="test-token"
                )



if __name__ == "__main__":
    unittest.main()
