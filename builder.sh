#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIRECTORY="$(
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
    pwd
)"
readonly SCRIPT_DIRECTORY

ENGINE_DIRECTORY="${SCRIPT_DIRECTORY}/engine"
readonly ENGINE_DIRECTORY
readonly ISO_DIRECTORY="${SCRIPT_DIRECTORY}/iso"
readonly WORK_DIRECTORY="${SCRIPT_DIRECTORY}/work"
readonly OUTPUT_DIRECTORY="${SCRIPT_DIRECTORY}/output"
readonly VERSION_FILE="${SCRIPT_DIRECTORY}/VERSION"
# LOOM_AUTOMATIC_DEBIAN_ACQUISITION_V2
prepare_pinned_debian_acquisition() {
    local filename="debian-13.8.0-amd64-netinst.iso"
    local destination="${SCRIPT_DIRECTORY}/iso/${filename}"
    local selected="${DAIA_SOURCE_ISO:-${destination}}"
    local default_evidence="${SCRIPT_DIRECTORY}/iso/debian-13.8.0-evidence"
    local evidence="${DAIA_DEBIAN_EVIDENCE_DIR:-${default_evidence}}"
    local url="https://cdimage.debian.org/cdimage/release/13.8.0/amd64/iso-cd/${filename}"

    printf '\n[builder] Preparing signed Debian source...\n'

    if [[ -L "${selected}" ]]; then
        printf 'Unsafe Debian ISO destination\n' >&2
        return 1
    fi

    if [[ "${evidence}" == "${default_evidence}" ]]; then
        /usr/bin/python3 -I -B -u \
            "${SCRIPT_DIRECTORY}/build/acquire-debian-evidence.py" \
            --execute || return $?
    fi

    local item

    for item in SHA256SUMS SHA256SUMS.sign debian-cd-signing-keyring.gpg; do
        if [[ ! -f "${evidence}/${item}" ||
              -L "${evidence}/${item}" ||
              -L "${evidence}" ]]; then
            printf 'Invalid Debian evidence: %s\n' "${item}" >&2
            return 1
        fi
    done

    if [[ -f "${selected}" ]]; then

        printf '[builder] Verifying existing Debian ISO...\n'

        /usr/bin/python3 -I -B -u \
            "${SCRIPT_DIRECTORY}/build/check-debian-release.py" \
            "${selected}" || return $?

        /usr/bin/python3 -I -B -u \
            "${SCRIPT_DIRECTORY}/build/check-debian-signature.py" \
            "${evidence}" "${selected}" || return $?

        printf 'DEBIAN_ISO_REUSED=PASS\n'

    elif [[ -e "${selected}" ||
            "${selected}" != "${destination}" ]]; then

        printf 'Invalid or missing explicitly selected ISO\n' >&2
        return 1

    else

        printf '[builder] Acquiring pinned Debian ISO...\n'

        /usr/bin/python3 -I -B -u \
            "${SCRIPT_DIRECTORY}/build/acquire-debian-iso.py" \
            --url "${url}" \
            --evidence-dir "${evidence}" \
            --approve || return $?

        printf 'DEBIAN_ISO_ACQUIRED=PASS\n'

    fi

    printf 'DEBIAN_SOURCE_PREPARATION=PASS\n'
}

prepare_locked_rust_dependencies() {
    printf '\n[builder] Checking locked Rust dependencies...\n'

    if cargo metadata \
        --manifest-path "${ENGINE_DIRECTORY}/Cargo.toml" \
        --locked --offline \
        --filter-platform x86_64-unknown-linux-gnu \
        --format-version 1 >/dev/null
    then
        printf 'RUST_DEPENDENCIES=VERIFIED_REUSE\n'
        return 0
    fi

    printf '[builder] Fetching locked Rust dependencies...\n'

    cargo fetch \
        --manifest-path "${ENGINE_DIRECTORY}/Cargo.toml" \
        --locked \
        --target x86_64-unknown-linux-gnu || return $?

    cargo metadata \
        --manifest-path "${ENGINE_DIRECTORY}/Cargo.toml" \
        --locked --offline \
        --filter-platform x86_64-unknown-linux-gnu \
        --format-version 1 >/dev/null || return $?

    printf 'RUST_DEPENDENCIES=READY\n'
}


# LOOM_BOOTSTRAP_SOURCE_GUARD_V1
bootstrap_validate_sources() {
    local directory="${1:-/etc/apt}"
    local path=""
    local owner=""
    local mode=""
    local metadata=""

    for path in "$directory" "$directory/sources.list.d"; do
        if [[ -L "$path" || ! -d "$path" ]]; then
            printf 'Unsafe APT directory: %s\n' "$path" >&2
            return 1
        fi

        metadata="$(/usr/bin/stat -c '%u %a' -- "$path")" ||
            return 1

        read -r owner mode <<< "$metadata"

        if [[ "$owner" != 0 ]] ||
           (( (8#$mode & 0022) != 0 )); then
            printf 'Unsafe APT directory permissions: %s\n' \
                "$path" >&2
            return 1
        fi
    done

    for path in \
        "$directory/sources.list" \
        "$directory"/sources.list.d/*.list \
        "$directory"/sources.list.d/*.sources
    do
        if [[ -L "$path" ]]; then
            printf 'APT source symlink rejected: %s\n' \
                "$path" >&2
            return 1
        fi

        [[ -e "$path" ]] || continue

        if [[ ! -f "$path" || ! -r "$path" ]]; then
            return 1
        fi

        metadata="$(/usr/bin/stat -c '%u %a' -- "$path")" ||
            return 1

        read -r owner mode <<< "$metadata"

        if [[ "$owner" != 0 ]] ||
           (( (8#$mode & 0022) != 0 )); then
            printf 'Unsafe APT source permissions: %s\n' \
                "$path" >&2
            return 1
        fi

        if /usr/bin/awk '
            /^[[:space:]]*#/ { next }
            {
                line = tolower($0)

                if (line ~ /^[[:space:]]*(trusted|allow-insecure|allow-weak|allow-downgrade-to-insecure|check-valid-until|check-date)[[:space:]]*:/)
                    bad = 1

                if (line ~ /^[[:space:]]*deb(-src)?[[:space:]]+\[/ &&
                    line ~ /(trusted|allow-insecure|allow-weak|allow-downgrade-to-insecure|check-valid-until|check-date)[[:space:]]*=/)
                    bad = 1
            }
            END { exit bad ? 42 : 0 }
        ' "$path"; then
            :
        else
            printf 'APT source override requires review: %s\n' \
                "$path" >&2
            return 1
        fi
    done

    printf 'BOOTSTRAP_SOURCE_GUARD=PASS\n'
}


# LOOM_BOOTSTRAP_V1
bootstrap_system_python() {
    local answer=""
    local audit=""

    if [[ -x /usr/bin/python3 ]] &&
       /usr/bin/python3 -I -B -c 'import apt, apt_pkg'            >/dev/null 2>&1; then
        printf '[bootstrap] Python and native APT available.\n'
        return 0
    fi

    if [[ "$EUID" -eq 0 ]]; then
        printf 'Run Loom as a normal user.\n' >&2
        return 1
    fi

    if ! grep -qx 'ID=debian' /etc/os-release ||
       ! grep -qx 'VERSION_CODENAME=trixie' /etc/os-release ||
       [[ "$(/usr/bin/dpkg --print-architecture)" != amd64 ]]; then
        printf 'Unsupported bootstrap host.\n' >&2
        return 1
    fi

    if [[ ! -x /usr/bin/sudo || ! -x /usr/bin/apt-get ]]; then
        printf 'Administrative APT access is required.\n' >&2
        return 1
    fi

    bootstrap_validate_sources || return 1

    audit="$(/usr/bin/dpkg --audit)" || return 1

    if [[ -n "$audit" ]]; then
        printf 'Package database requires repair.\n' >&2
        return 1
    fi

    if [[ ! -t 0 ]]; then
        printf 'Interactive bootstrap consent required.\n' >&2
        return 1
    fi

    printf 'Python and native APT bindings are required by Loom.\n'
    printf 'Refresh package indexes and install required bindings? [y/N] '
    IFS= read -r answer || return 1

    case "$answer" in
        y|Y|yes|YES) ;;
        *) return 1 ;;
    esac

    local -a security_options=(
        -o APT::Get::AllowUnauthenticated=false
        -o Acquire::AllowInsecureRepositories=false
        -o Acquire::AllowDowngradeToInsecureRepositories=false
        -o Acquire::Check-Valid-Until=true
        -o Acquire::Check-Date=true
        -o Acquire::https::Verify-Peer=true
        -o Acquire::https::Verify-Host=true
    )

    /usr/bin/sudo -- /usr/bin/apt-get \
        "${security_options[@]}" \
        -o APT::Update::Error-Mode=any \
        update || return 1

    /usr/bin/sudo -- /usr/bin/apt-get \
        "${security_options[@]}" \
        --no-remove \
        --no-install-recommends \
        -o APT::Get::AllowDowngrades=false \
        -o APT::Get::AllowChangeHeldPackages=false \
        -o APT::Get::Assume-Yes=false \
        install python3 python3-apt || return 1

    [[ -x /usr/bin/python3 ]] || return 1
    /usr/bin/python3 -I -B -c 'import apt, apt_pkg' || return 1

    printf '[bootstrap] System Python ready.\n'
}



# LOOM_AUTOMATIC_PAYLOAD_ACQUISITION_V1
acquire_laptop_payloads() {
    (
        cd -- "${SCRIPT_DIRECTORY}" || exit 1

        printf '\n[builder] Reusing verified local artifacts...\n'
        /usr/bin/python3 -I -B -u \
            build/reuse-local-artifacts.py --execute || exit $?

        printf '\n[builder] Acquiring Ollama...\n'
        bash build/fetch-ollama.sh || exit $?

        printf '\n[builder] Acquiring WhichLLM...\n'
        /usr/bin/python3 -I -B -u \
            build/acquire-whichllm-runtime.py || exit $?

        printf '\n[builder] Acquiring container images...\n'
        /usr/bin/python3 -I -B -u \
            build/acquire-container-images.py \
            --production || exit $?

        printf '\n[builder] Acquiring embedding model...\n'
        /usr/bin/python3 -I -B -u \
            build/acquire-embedding-model.py || exit $?

        printf '\nLAPTOP_PAYLOAD_ACQUISITION=PASS\n'
    )
}

main() {
    if [[ ! -f "${ENGINE_DIRECTORY}/Cargo.toml" ]]; then
        printf 'Error: Rust workspace not found: %s\n' "${ENGINE_DIRECTORY}" >&2
        return 1
    fi

    case "${1:-}" in
        build)
            shift
            if [[ "$#" -eq 1 && "$1" == "laptop" ]]; then
                # LOOM_HOST_PROVISIONING_V1
                if [[ "${EUID}" -eq 0 ]]; then
                    printf "Run Loom as a normal user.\n" >&2
                    return 1
                fi
                export PATH="/usr/sbin:/usr/bin:/sbin:/bin"
                unset APT_CONFIG
                bootstrap_system_python || return $?
                printf "[builder] Resolving host dependencies...\n"
                /usr/bin/python3 -I -B -u "${SCRIPT_DIRECTORY}/build/host-provisioning.py" --execute || return $?
                # Resolve the pinned source once, before preparation.
                # Preserve explicit overrides for integrity validation.
                if [[ -z "${DAIA_SOURCE_ISO:-}" ]]; then
                    DAIA_SOURCE_ISO="$(python3 - "${SCRIPT_DIRECTORY}" <<'PINNED_ISO'
import json
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
manifest = json.loads(
    (root / "build/debian-release.json").read_text(
        encoding="utf-8"
    )
)
name = manifest["filename"]
if (
    manifest.get("release_policy") != "pinned"
    or manifest.get("require_signed_provenance") is not True
    or not isinstance(name, str)
    or pathlib.Path(name).name != name
    or not name.startswith("debian-13.")
    or not name.endswith("-amd64-netinst.iso")
):
    raise SystemExit("Invalid pinned Debian release manifest")
print(root / "iso" / name)
PINNED_ISO
                    )" || return 1
                fi
                export DAIA_SOURCE_ISO
                printf '[builder] Pinned laptop source ISO: %s\\n' "${DAIA_SOURCE_ISO}"
                printf '[builder] Checking laptop build prerequisites...\\n'
                # LOOM_WORKSPACE_INITIALIZATION_V1
                python3 "${SCRIPT_DIRECTORY}/build/initialize-workspace.py" || return $?
                prepare_pinned_debian_acquisition || return $?
                acquire_laptop_payloads || return $?
                prepare_locked_rust_dependencies || return $?
                DAIA_PREPARE_NONINTERACTIVE=1 bash "${SCRIPT_DIRECTORY}/build/prepare-laptop.sh" || return $?
                printf '[builder] Checking strict laptop build permissions...\n'
                python3 "${SCRIPT_DIRECTORY}/build/check-laptop-permissions.py" --mode build || return $?
            fi
            build_iso "$@"
            ;;
        prepare)
            shift
            if [[ "$#" -ne 1 || "$1" != "laptop" ]]; then
                printf 'Usage: %s prepare laptop\n' "${0##*/}" >&2
                return 2
            fi
            bash "${SCRIPT_DIRECTORY}/build/prepare-laptop.sh"
            ;;
        clean)
            shift
            bash "${SCRIPT_DIRECTORY}/build/clean.sh" "$@"
            ;;
        *)
            require_command cargo
            run_cli "$@"
            ;;
    esac
}

build_iso() {
    require_command cargo
    if [[ "$#" -ne 1 ]]; then
        printf 'Usage: %s build <capability>\n' "${0##*/}" >&2
        return 1
    fi

    local capability="$1"

    # Public laptop profile: use the existing guarded fresh-build pipeline.
    # The Rust capability remains "desktop" until declarative profiles
    # are integrated into the engine.
    if [[ "$capability" == "laptop" ]]; then
        if [[ -n "${DAIA_WORK_DIR:-}" || -n "${DAIA_OUTPUT_ISO:-}" ]]; then
            printf 'Error: laptop build selects its own workspace and output.\n' >&2
            return 1
        fi

        local stamp
        local workspace
        local output_iso

        stamp="$(date -u +%Y%m%d-%H%M%S)"
        workspace="${WORK_DIRECTORY}/daia-fresh-laptop-${stamp}"
        output_iso="${OUTPUT_DIRECTORY}/daia-laptop-${stamp}.iso"

        if [[ -e "$workspace" || -L "$workspace" ||
              -e "$output_iso" || -L "$output_iso" ]]; then
            printf 'Error: laptop build destination already exists.\n' >&2
            return 1
        fi

        umask 077

        local lock_file="${WORK_DIRECTORY}/.daia-build-cleanup.lock"
        mkdir -p -- "${WORK_DIRECTORY}"

        if [[ -L "$lock_file" ]]; then
            printf 'Error: unsafe build lock symlink.\n' >&2
            return 1
        fi

        # Cleanup acquires its own exclusive workspace lock.
        # Initialize the lock as the invoking user before sudo.
        (
            exec 9>>"$lock_file"
            flock -n -x 9
        ) || return 1

        case "${DAIA_SKIP_AUTO_CLEANUP:-0}" in
            0)
                /usr/bin/sudo -- /usr/bin/bash "${SCRIPT_DIRECTORY}/build/clean.sh" --auto-clean --privileged --execute --confirm DELETE || return $?
                ;;
            1)
                printf 'DAIA_AUTO_CLEANUP=SKIPPED\\n'
                ;;
            *)
                printf 'Invalid DAIA_SKIP_AUTO_CLEANUP value\\n' >&2
                return 1
                ;;
        esac

        local build_result=0

        (
            exec 9>>"$lock_file"
            flock -n -x 9 || {
                printf 'Error: another build or cleanup is active.\n' >&2
                exit 1
            }

            mkdir -m 700 -- "$workspace" || exit 1
            printf 'running\n' > "$workspace/.daia-build-status"

            if env DAIA_WORK_DIR="$workspace" DAIA_OUTPUT_ISO="$output_iso" DAIA_BUILD_HANDOFF=1 DAIA_OLLAMA_OFFLINE_APPROVED=true bash "${SCRIPT_DIRECTORY}/build/build.sh"; then
                if ! python3 - "$output_iso" <<'ISO_VERIFY_PY'
import hashlib
import os
import stat
import sys

path = sys.argv[1]
fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
try:
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode):
        raise RuntimeError("ISO output is not a regular file")
    if info.st_size < 32768:
        raise RuntimeError("ISO output is too small")
    os.lseek(fd, 16 * 2048, os.SEEK_SET)
    descriptor = os.read(fd, 2048)
    if len(descriptor) != 2048 or descriptor[:7] != bytes((1,)) + b"CD001" + bytes((1,)):
        raise RuntimeError("ISO9660 primary volume descriptor missing")
    os.lseek(fd, 0, os.SEEK_SET)
    digest = hashlib.sha256()
    while True:
        chunk = os.read(fd, 1024 * 1024)
        if not chunk:
            break
        digest.update(chunk)
    if os.fstat(fd).st_size != info.st_size:
        raise RuntimeError("ISO size changed during verification")
    print("ISO_VERIFIED_SHA256=" + digest.hexdigest())
    print("ISO_VERIFIED_BYTES=" + str(info.st_size))
finally:
    os.close(fd)
ISO_VERIFY_PY
                then
                    printf 'failed\n' > "$workspace/.daia-build-status"
                    printf 'Error: ISO verification failed; workspace preserved.\n' >&2
                    exit 1
                fi
                printf 'succeeded\n' > "$workspace/.daia-build-status"

            else
                result=$?
                printf 'failed\n' > "$workspace/.daia-build-status"
                exit "$result"
            fi
        ) || build_result=$?

        if [[ "$build_result" -ne 0 ]]; then
            return "$build_result"
        fi

        # The build lock has been released. Cleanup obtains it
        # independently and revalidates all candidates.
        if ! /usr/bin/sudo -- /usr/bin/bash "${SCRIPT_DIRECTORY}/build/clean.sh" --auto-clean --privileged --execute --confirm DELETE; then
            printf 'Warning: post-build cleanup failed; verified ISO remains available.\\n' >&2
        fi

        return 0
    fi

    local rootfs
    local source_iso
    local iso_work_directory
    local output_iso
    local version

    rootfs="${DAIA_ROOTFS:-${WORK_DIRECTORY}/rootfs}"
    source_iso="${DAIA_SOURCE_ISO:-}"
    iso_work_directory="${DAIA_ISO_WORK_DIRECTORY:-${WORK_DIRECTORY}/iso/${capability}}"

    if [[ -z "${source_iso}" ]]; then
        source_iso="$(find_source_iso)" || return
    fi

    if [[ -f "${VERSION_FILE}" ]]; then
        version="$(<"${VERSION_FILE}")"
    else
        version="dev"
    fi

    output_iso="${DAIA_OUTPUT_ISO:-${OUTPUT_DIRECTORY}/daia-${version}.iso}"


    mkdir -p "${iso_work_directory}" "${OUTPUT_DIRECTORY}"

    printf 'Capability : %s\n' "${capability}"
    printf 'Rootfs     : %s\n' "${rootfs}"
    printf 'Source ISO : %s\n' "${source_iso}"
    printf 'Work area  : %s\n' "${iso_work_directory}"
    printf 'Output ISO : %s\n\n' "${output_iso}"

    run_cli \
        build-iso \
        "${capability}" \
        "${rootfs}" \
        "${source_iso}" \
        "${iso_work_directory}" \
        "${output_iso}" \
        "${WORK_DIRECTORY}/payload/daia"
}

find_source_iso() {
    local -a source_isos=()

    mapfile -t source_isos < <(
        find "${ISO_DIRECTORY}" \
            -maxdepth 1 \
            -type f \
            -name 'debian-*-amd64-netinst.iso' \
            -print \
            | sort
    )

    if [[ "${#source_isos[@]}" -eq 0 ]]; then
        printf 'Error: no Debian amd64 netinst ISO found in: %s\n' \
            "${ISO_DIRECTORY}" >&2
        return 1
    fi

    if [[ "${#source_isos[@]}" -ne 1 ]]; then
        printf 'Error: multiple Debian amd64 netinst ISOs found in: %s\n' \
            "${ISO_DIRECTORY}" >&2
        printf 'Set DAIA_SOURCE_ISO explicitly to select one.\n' >&2
        printf '  %s\n' "${source_isos[@]}" >&2
        return 1
    fi

    printf '%s\n' "${source_isos[0]}"
}

run_cli() {
    cargo run \
        --quiet \
        --manifest-path "${ENGINE_DIRECTORY}/Cargo.toml" \
        --package cli \
        --bin daia \
        -- "$@"
}
require_command() {
    local command_name="$1"

    if ! command -v "${command_name}" >/dev/null 2>&1; then
        printf 'Error: required command not found: %s\n' "${command_name}" >&2
        return 1
    fi
}

main "$@"
