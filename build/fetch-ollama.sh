#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

OLLAMA_VERSION="v0.40.21"
OLLAMA_ARCHITECTURE="amd64"
OLLAMA_ARCHIVE_NAME="ollama-linux-${OLLAMA_ARCHITECTURE}.tar.zst"
OLLAMA_URL_SCHEME="https"
OLLAMA_URL_HOST="github.com"
OLLAMA_DOWNLOAD_URL="${OLLAMA_URL_SCHEME}://${OLLAMA_URL_HOST}/ollama/ollama/releases/download/${OLLAMA_VERSION}/${OLLAMA_ARCHIVE_NAME}"
OLLAMA_SHA256="cd138f8e33433ad7d5c227859e7dc04f6333e69fb1ad1729da5d972602064d7b"

OLLAMA_PAYLOAD_DIR="$PROJECT_ROOT/payload/packages/ollama"
OLLAMA_ARCHIVE_PATH="$OLLAMA_PAYLOAD_DIR/$OLLAMA_ARCHIVE_NAME"

mkdir -p "$OLLAMA_PAYLOAD_DIR"

if [[ -e "$OLLAMA_ARCHIVE_PATH" || -L "$OLLAMA_ARCHIVE_PATH" ]]; then
    if [[ -L "$OLLAMA_ARCHIVE_PATH" || ! -f "$OLLAMA_ARCHIVE_PATH" ]]; then
        echo "Unsafe Ollama archive destination" >&2
        exit 1
    fi
    if printf '%s  %s\n' "$OLLAMA_SHA256" "$OLLAMA_ARCHIVE_PATH" |
        sha256sum --check --status
    then
        echo "Ollama payload already present and verified:"
        echo "  $OLLAMA_ARCHIVE_PATH"
        exit 0
    fi

    echo "Existing Ollama payload has an unexpected checksum:" >&2
    echo "  $OLLAMA_ARCHIVE_PATH" >&2
    exit 1
fi

OLLAMA_VERSIONED_ARCHIVE_PATH="$OLLAMA_PAYLOAD_DIR/ollama-linux-${OLLAMA_ARCHITECTURE}-${OLLAMA_VERSION}.tar.zst"

if [[ -e "$OLLAMA_VERSIONED_ARCHIVE_PATH" || -L "$OLLAMA_VERSIONED_ARCHIVE_PATH" ]]; then
    if [[ -L "$OLLAMA_VERSIONED_ARCHIVE_PATH" || ! -f "$OLLAMA_VERSIONED_ARCHIVE_PATH" ]]; then
        echo "Unsafe versioned Ollama archive" >&2
        exit 1
    fi
    if printf '%s  %s\n' "$OLLAMA_SHA256" "$OLLAMA_VERSIONED_ARCHIVE_PATH" |
        sha256sum --check --status
    then
        if [[ -e "$OLLAMA_ARCHIVE_PATH" ]]; then
            echo "Existing unversioned Ollama archive requires controlled replacement" >&2
            exit 1
        fi

        ln -- "$OLLAMA_VERSIONED_ARCHIVE_PATH" "$OLLAMA_ARCHIVE_PATH"
        echo "Verified Ollama ${OLLAMA_VERSION} archive installed into payload"
        exit 0
    fi

    echo "Versioned Ollama archive checksum mismatch" >&2
    exit 1
fi

OLLAMA_TEMP_PATH="$(mktemp "$OLLAMA_PAYLOAD_DIR/.ollama-download.XXXXXXXX")"
trap 'rm -f -- "$OLLAMA_TEMP_PATH"' EXIT

echo "Downloading Ollama ${OLLAMA_VERSION}:"
echo "  $OLLAMA_DOWNLOAD_URL"

curl --disable \
    --proto '=https' \
    --proto-redir '=https' \
    --connect-timeout 30 \
    --max-time 3600 \
    --retry 2 \
    --progress-bar \
    --fail \
    --location \
    --show-error \
    --output "$OLLAMA_TEMP_PATH" \
    "$OLLAMA_DOWNLOAD_URL"

if ! printf '%s  %s\n' "$OLLAMA_SHA256" "$OLLAMA_TEMP_PATH" |
    sha256sum --check --status
then
    echo "Ollama payload checksum verification failed" >&2
    rm -f "$OLLAMA_TEMP_PATH"
    exit 1
fi

ln -- "$OLLAMA_TEMP_PATH" "$OLLAMA_ARCHIVE_PATH"

echo "Ollama payload downloaded and verified:"
echo "  $OLLAMA_ARCHIVE_PATH"
