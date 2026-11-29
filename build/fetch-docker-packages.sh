#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

if [[ "$#" -ne 1 ]]; then
    echo "Usage: $0 /absolute/path/to/target-rootfs" >&2
    exit 1
fi

if [[ "$1" != /* || ! -d "$1" || -L "$1" ]]; then
    echo "Target rootfs must be an existing absolute directory" >&2
    exit 1
fi

TARGET_ROOTFS="$(realpath -e -- "$1")"

if [[ "$TARGET_ROOTFS" == "/" ]]; then
    echo "Refusing to use the host root filesystem" >&2
    exit 1
fi

TARGET_STATUS="$TARGET_ROOTFS/var/lib/dpkg/status"
DOCKER_PACKAGE_DIR="$PROJECT_ROOT/payload/packages/docker"

if [[ ! -f "$TARGET_STATUS" ]]; then
    echo "DAIA target package status not found: $TARGET_STATUS" >&2
    exit 1
fi

if ! command -v apt-get >/dev/null 2>&1; then
    echo "Required command is unavailable: apt-get" >&2
    exit 1
fi

if [[ ! -s "$TARGET_STATUS" || -L "$TARGET_STATUS" ]]; then
    echo "Target package status is empty or unsafe" >&2
    exit 1
fi

PACKAGE_PARENT="$(dirname "$DOCKER_PACKAGE_DIR")"
mkdir -p "$PACKAGE_PARENT"

if [[ -L "$DOCKER_PACKAGE_DIR" ]]; then
    echo "Unsafe Docker package directory" >&2
    exit 1
fi

# Acquire into an isolated directory on the same filesystem.
# Never remove the existing package cache before acquisition succeeds.
STAGING="$(mktemp -d "$PACKAGE_PARENT/.docker-fetch.XXXXXXXX")"
BACKUP=""

cleanup() {
    local status=$?
    trap - EXIT

    if [[ -n "$BACKUP" && -d "$BACKUP" &&
          ! -e "$DOCKER_PACKAGE_DIR" ]]; then
        mv -T -- "$BACKUP" "$DOCKER_PACKAGE_DIR" || {
            echo "Previous cache retained at: $BACKUP" >&2
            status=1
        }
    fi

    if [[ -n "$STAGING" && -d "$STAGING" ]]; then
        rm -rf -- "$STAGING"
    fi

    exit "$status"
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

/usr/bin/python3 -I -B \
    "$SCRIPT_DIR/docker-target-acquire.py" \
    "$TARGET_ROOTFS" "$STAGING"

shopt -s nullglob
archives=("$STAGING"/*.deb)

if [[ "${#archives[@]}" -eq 0 ]]; then
    echo "No Docker package archives acquired" >&2
    exit 1
fi

docker_found=false
cli_found=false

for archive in "${archives[@]}"; do
    if [[ ! -f "$archive" || -L "$archive" ]]; then
        echo "Unsafe package archive: $archive" >&2
        exit 1
    fi

    package="$(dpkg-deb -f "$archive" Package)"

    # Verify that the package archive can be read completely.
    dpkg-deb --contents "$archive" >/dev/null

    case "$package" in
        docker.io) docker_found=true ;;
        docker-cli) cli_found=true ;;
    esac
done

if [[ "$docker_found" != true || "$cli_found" != true ]]; then
    echo "Required Docker package archives missing" >&2
    exit 1
fi

rm -f -- "$STAGING/lock"
rm -rf -- "$STAGING/partial"

chmod 0755 "$STAGING"
chmod 0644 "${archives[@]}"

# Verify dependency closure before moving the existing cache.
/usr/bin/python3 -I -B \
    "$PROJECT_ROOT/runtime/lib/docker-offline-verify.py" \
    "$TARGET_ROOTFS" "$STAGING"

if [[ -e "$DOCKER_PACKAGE_DIR" ]]; then
    BACKUP="$(mktemp -d "$PACKAGE_PARENT/.docker-backup.XXXXXXXX")"
    rmdir -- "$BACKUP"
    mv -T -- "$DOCKER_PACKAGE_DIR" "$BACKUP"
fi

mv -T -- "$STAGING" "$DOCKER_PACKAGE_DIR"
STAGING=""

if [[ -n "$BACKUP" ]]; then
    echo "Previous Docker cache retained at: $BACKUP"
fi

echo "Docker package acquisition complete"
