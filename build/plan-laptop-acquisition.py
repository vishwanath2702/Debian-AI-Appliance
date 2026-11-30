#!/usr/bin/env python3
"""Read-only, fail-closed laptop acquisition inventory."""

import argparse
import json
from pathlib import Path
import re
import sys

METHODS = {
    "debian": "official_signed_release",
    "ollama": "pinned_release",
    "open-webui": "pinned_oci",
    "pgvector": "pinned_oci",
    "tika": "pinned_oci",
    "whichllm": "pinned_local_runtime",
    "searxng": "pinned_oci",
    "docker": "target_apt",
    "embedding-model": "pinned_local_archive",
}

BLOCKED = set()

ASSET_CONTRACTS = {'debian': {'kind': 'signed_iso', 'policy': 'build/debian-release.json', 'destination': 'iso/debian-13.8.0-amd64-netinst.iso'}, 'ollama': {'kind': 'release_archive', 'policy': 'build/ollama-release.json', 'destination': 'payload/packages/ollama/ollama-linux-amd64.tar.zst'}, 'open-webui': {'kind': 'oci_archive', 'policy': 'payload/config/pragna.conf', 'destination_key': 'DAIA_OPEN_WEBUI_IMAGE', 'reference_key': 'DAIA_OPEN_WEBUI_IMAGE_REF', 'archive_hash_key': 'DAIA_OPEN_WEBUI_ARCHIVE_SHA256', 'digest_key': 'DAIA_OPEN_WEBUI_IMAGE_DIGEST'}, 'pgvector': {'kind': 'oci_archive', 'policy': 'payload/config/pragna.conf', 'destination_key': 'DAIA_PGVECTOR_IMAGE', 'reference_key': 'DAIA_PGVECTOR_IMAGE_REF', 'digest_key': 'DAIA_PGVECTOR_IMAGE_DIGEST', 'archive_hash_key': 'DAIA_PGVECTOR_ARCHIVE_SHA256'}, 'tika': {'kind': 'oci_archive', 'policy': 'payload/config/pragna.conf', 'destination_key': 'DAIA_TIKA_IMAGE', 'reference_key': 'DAIA_TIKA_IMAGE_REF', 'digest_key': 'DAIA_TIKA_IMAGE_DIGEST', 'archive_hash_key': 'DAIA_TIKA_ARCHIVE_SHA256'}, 'whichllm': {'kind': 'prepared_runtime', 'policy': 'payload/config/whichllm-runtime-provenance.json', 'destination': 'build/assets/whichllm-runtime'}, 'searxng': {'kind': 'oci_archive', 'policy': 'payload/config/pragna.conf', 'destination_key': 'DAIA_SEARXNG_IMAGE', 'reference_key': 'DAIA_SEARXNG_IMAGE_REF', 'digest_key': 'DAIA_SEARXNG_IMAGE_DIGEST', 'archive_hash_key': 'DAIA_SEARXNG_ARCHIVE_SHA256'}, 'docker': {'kind': 'package_cache', 'policy': 'build/docker-target-acquire.py', 'destination_key': 'DAIA_DOCKER_SOURCE'}, 'embedding-model': {'kind': 'model_archive', 'policy': 'payload/config/pragna.conf', 'destination_key': 'DAIA_EMBEDDING_MODEL_ARCHIVE', 'archive_hash_key': 'DAIA_EMBEDDING_MODEL_ARCHIVE_SHA256'}}


POLICY = {
    "schema_version": 1,
    "profile": "laptop",
    "architecture": "amd64",
    "automatic_upgrade": False,
    "network_default": "deny",
    "download_consent": "explicit_per_invocation",
    "installation_consent": "explicit_per_invocation",
    "acquisition_execution": "not_implemented",
}


def load_manifest(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError("Missing or unsafe acquisition manifest")

    data = json.loads(path.read_text(encoding="utf-8"))

    if not isinstance(data, dict):
        raise ValueError("Invalid acquisition manifest")

    for key, expected in POLICY.items():
        actual = data.get(key)
        if type(actual) is not type(expected) or actual != expected:
            raise ValueError("Unsafe policy: " + key)

    assets = data.get("assets")
    if not isinstance(assets, list) or len(assets) != len(METHODS):
        raise ValueError("Unexpected asset inventory")

    seen = set()

    for asset in assets:
        if not isinstance(asset, dict):
            raise ValueError("Invalid asset")

        name = asset.get("id")
        if name not in METHODS or name in seen:
            raise ValueError("Unknown or duplicate asset")

        seen.add(name)

        contract = {
            key: value
            for key, value in asset.items()
            if key not in ("id", "method", "status")
        }
        if contract != ASSET_CONTRACTS[name]:
            raise ValueError(
                "Unexpected asset contract: " + name
            )

        if asset.get("method") != METHODS[name]:
            raise ValueError("Unsafe acquisition method: " + name)

        expected_status = (
            "blocked_unresolved_provenance"
            if name in BLOCKED
            else "verification_defined"
        )
        if asset.get("status") != expected_status:
            raise ValueError("Unsafe asset status: " + name)

        policy = asset.get("policy")
        if not isinstance(policy, str) or not re.fullmatch(
            r"(build|payload/config)/[A-Za-z0-9._/-]+", policy
        ):
            raise ValueError("Unsafe policy path")

    if seen != set(METHODS):
        raise ValueError("Incomplete inventory")

    return data


def config_values(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError("Missing or unsafe Pragna configuration")

    values = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(
            r'([A-Z][A-Z0-9_]*)="([^"]*)"', line
        )
        if match:
            key, value = match.groups()
            if key in values:
                raise ValueError("Duplicate configuration key: " + key)
            values[key] = value

    return values


def safe_path(root, relative):
    if not isinstance(relative, str) or not relative:
        raise ValueError("Invalid asset destination")

    path = Path(relative)
    if path.is_absolute() or ".." in path.parts:
        raise ValueError("Unsafe asset destination")

    current = root
    for part in path.parts:
        current = current / part
        if current.is_symlink():
            raise ValueError("Symlink in asset destination")

    return current


def plan(root, manifest):
    config = config_values(root / "payload/config/pragna.conf")
    results = []

    for asset in manifest["assets"]:
        name = asset["id"]

        if "destination" in asset:
            relative = asset["destination"]
        else:
            key = asset.get("destination_key")
            if not isinstance(key, str) or key not in config:
                raise ValueError("Missing destination: " + name)
            relative = config[key]

        path = safe_path(root, relative)

        policy_path = safe_path(root, asset["policy"])
        if not policy_path.is_file():
            raise ValueError("Missing asset policy: " + name)

        for field in ("digest_key", "archive_hash_key"):
            key = asset.get(field)
            if key is None:
                continue

            value = config.get(key, "")
            pattern = (
                r"sha256:[0-9a-f]{64}"
                if field == "digest_key"
                else r"[0-9a-f]{64}"
            )

            if not re.fullmatch(pattern, value):
                raise ValueError("Invalid asset pin: " + name)

        reference_key = asset.get("reference_key")
        if reference_key and not config.get(reference_key):
            raise ValueError("Missing image reference: " + name)

        directory_asset = name in ("whichllm", "docker")

        if directory_asset and path.is_dir():
            presence = "directory_present_unverified"
            action = (
                "VERIFY_TARGET_PACKAGE_CACHE"
                if name == "docker"
                else "VERIFY_EXISTING_DIRECTORY"
            )
        elif not directory_asset and path.is_file():
            presence = "present_unverified"
            action = "VERIFY_EXISTING_ASSET"
        elif path.exists():
            presence = "unexpected_path_type"
            action = "STOP_UNSAFE_ASSET_PATH"
        else:
            presence = "missing"
            if name in BLOCKED:
                action = "BLOCKED_UNRESOLVED_PROVENANCE"
            elif name in ("embedding-model", "whichllm"):
                action = "BLOCKED_NO_ACQUISITION_METHOD"
            else:
                action = "APPROVAL_REQUIRED_BEFORE_ACQUISITION"

        results.append({
            "id": name,
            "presence": presence,
            "method": asset["method"],
            "action": action,
            "acquisition_allowed_now": False,
        })

    return results


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
    )
    parser.add_argument("--manifest", type=Path)
    args = parser.parse_args()

    root = args.root.resolve()
    manifest_path = (
        args.manifest
        if args.manifest is not None
        else root / "build/laptop-acquisition.json"
    )

    manifest = load_manifest(manifest_path)
    entries = plan(root, manifest)

    print("ACQUISITION_PLANNER=READ_ONLY")
    print("ACQUISITION_EXECUTION=NONE")
    print("NETWORK_ACCESS=NONE")

    for entry in entries:
        print(
            "ACQUISITION_ASSET={id} PRESENCE={presence} "
            "METHOD={method} ACTION={action}".format(**entry),
            flush=True,
        )

    print("ACQUISITION_PLAN_STATUS=PASS")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        raise SystemExit(
            "ACQUISITION_PLAN_STATUS=FAIL: " + str(error)
        )
