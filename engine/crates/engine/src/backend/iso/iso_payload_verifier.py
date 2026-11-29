"""Verify staged appliance payload metadata and ISO content."""

import hashlib
import json
import os
import re
import shlex
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


class VerificationError(RuntimeError):
    pass


def require(condition, message):
    if not condition:
        raise VerificationError(message)


def snapshot(metadata):
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_uid,
        metadata.st_gid,
        metadata.st_nlink,
        metadata.st_size,
        metadata.st_mtime_ns,
        metadata.st_ctime_ns,
    )


def digest(path):
    fd = os.open(
        path,
        os.O_RDONLY | os.O_NOFOLLOW
        | os.O_CLOEXEC | os.O_NONBLOCK
    )

    with os.fdopen(fd, "rb") as handle:
        before = os.fstat(handle.fileno())

        require(
            stat.S_ISREG(before.st_mode),
            f"Not a regular file: {path}"
        )
        require(
            before.st_nlink == 1,
            f"Unexpected hard link: {path}"
        )

        h = hashlib.sha256()
        size = 0

        for block in iter(lambda: handle.read(1048576), b""):
            h.update(block)
            size += len(block)

        after = os.fstat(handle.fileno())

        require(
            snapshot(before) == snapshot(after)
            == snapshot(path.lstat()),
            f"File changed during hashing: {path}"
        )
        require(size == before.st_size, "File size changed")

        return size, h.hexdigest()


def validate_path(path):
    require(
        path == "/daia" or path.startswith("/daia/"),
        f"Unexpected ISO path: {path!r}"
    )
    require(
        all(ord(c) >= 32 and ord(c) != 127 for c in path),
        "Control character in ISO path"
    )
    require(
        all(part not in ("", ".", "..")
            for part in path.split("/")[1:]),
        f"Noncanonical ISO path: {path!r}"
    )
    path.encode("utf-8", errors="strict")


def open_directory_path(path):
    path = Path(path)
    require(path.is_absolute() and '..' not in path.parts, 'Invalid directory path')
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    fd = os.open('/', flags)
    try:
        for part in path.parts[1:]:
            child = os.open(part, flags, dir_fd=fd)
            os.close(fd)
            fd = child
        return fd
    except BaseException:
        os.close(fd)
        raise


def capture(root):
    root = Path(root)
    require(root.is_absolute(), 'Payload path must be absolute')
    require(root.resolve(strict=True) == root, 'Noncanonical root')
    fd = open_directory_path(root)
    result = {}
    initial = os.fstat(fd)
    device = initial.st_dev

    def check(m):
        require(m.st_dev == device, 'Filesystem boundary')
        require(m.st_uid in (0, os.geteuid()), 'Unexpected owner')
        require(not stat.S_IMODE(m.st_mode) & 0o7022, 'Unsafe staged permissions')

    def walk(directory, path):
        before = os.fstat(directory)
        check(before)
        validate_path(path)
        result[path] = dict(type='d', mode=stat.S_IMODE(before.st_mode), size=None, sha256=None)
        for name in sorted(os.listdir(directory)):
            child = path + '/' + name
            validate_path(child)
            m = os.stat(name, dir_fd=directory, follow_symlinks=False)
            check(m)
            if stat.S_ISDIR(m.st_mode):
                sub = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=directory)
                try:
                    require(snapshot(m) == snapshot(os.fstat(sub)), 'Directory changed')
                    walk(sub, child)
                    require(snapshot(m) == snapshot(os.fstat(sub)), 'Directory changed')
                finally:
                    os.close(sub)
            elif stat.S_ISREG(m.st_mode):
                require(m.st_nlink == 1, 'Unexpected hard link')
                pin = os.open(name, os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=directory)
                try:
                    require(snapshot(m) == snapshot(os.fstat(pin)), 'File changed')
                    reader = os.open(f'/proc/self/fd/{pin}', os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
                    with os.fdopen(reader, 'rb') as f:
                        require(snapshot(m) == snapshot(os.fstat(f.fileno())), 'File changed')
                        h = hashlib.sha256()
                        size = 0
                        for block in iter(lambda: f.read(1048576), b''):
                            h.update(block)
                            size += len(block)
                        require(snapshot(m) == snapshot(os.fstat(f.fileno())) and size == m.st_size, 'File changed')
                    result[child] = dict(type='-', mode=stat.S_IMODE(m.st_mode), size=size, sha256=h.hexdigest())
                finally:
                    os.close(pin)
            else:
                raise VerificationError(f'Unsupported staged entry: {child}')
            require(snapshot(m) == snapshot(os.stat(name, dir_fd=directory, follow_symlinks=False)), 'Staged entry changed')
        require(snapshot(before) == snapshot(os.fstat(directory)), 'Directory changed')

    try:
        walk(fd, '/daia')
        again = open_directory_path(root)
        try:
            require(snapshot(initial) == snapshot(os.fstat(again)), 'Payload root changed')
        finally:
            os.close(again)
        return result
    finally:
        os.close(fd)


def run_xorriso(tool, image, *arguments, timeout=600):
    environment = os.environ.copy()
    environment["LC_ALL"] = "C.UTF-8"

    p = subprocess.run(
        [
            str(tool),
            "-abort_on", "FAILURE",
            "-indev", str(image),
            *map(str, arguments),
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=environment,
        timeout=timeout,
        encoding="utf-8",
        errors="strict",
    )

    require(
        p.returncode == 0,
        f"xorriso failed: {p.stderr[-4000:]}"
    )

    require(
        not re.search(
            r"xorriso\s*:\s*(WARNING|FAILURE|FATAL|ABORT|SORRY)\s*:",
            p.stderr
        ),
        f"xorriso reported a problem: {p.stderr[-4000:]}"
    )

    return p.stdout


METADATA = re.compile(
    r"^([d-][rwx-]{9})\s+"
    r"(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+"
    r"[A-Za-z]{3}\s+\d{1,2}\s+"
    r"(?:\d{2}:\d{2}|\d{4})\s+(.+)$"
)


def parse_metadata(output):
    entries = {}

    for line in output.split("\n"):
        if not line:
            continue

        match = METADATA.fullmatch(line)
        require(
            match is not None,
            f"Unrecognized ISO metadata: {line!r}"
        )

        permissions, links, uid, gid, size, quoted = match.groups()

        try:
            tokens = shlex.split(quoted, posix=True)
        except ValueError as error:
            raise VerificationError(
                "Invalid ISO filename quoting"
            ) from error

        require(len(tokens) == 1, "Ambiguous ISO filename")

        path = tokens[0]
        validate_path(path)

        canonical_quote = "'" + path.replace("'", "'\"'\"'") + "'"

        require(
            quoted == canonical_quote,
            f"Unexpected filename encoding: {quoted!r}"
        )
        require(path not in entries, f"Duplicate ISO entry: {path}")
        require(uid == "0" and gid == "0", f"Non-root ownership: {path}")
        require(links == "1", f"Unexpected ISO link count: {path}")

        mode = 0

        for index, character in enumerate(permissions[1:]):
            expected = "rwx"[index % 3]

            require(
                character in ("-", expected),
                f"Invalid permission string: {permissions}"
            )

            if character == expected:
                mode |= 1 << (8 - index)

        require(not mode & 0o7022, f"Unsafe ISO permissions: {path}")

        entries[path] = {
            "type": permissions[0],
            "mode": mode,
            "size": int(size) if permissions[0] == "-" else None,
        }

    return entries


def compare_metadata(expected, observed):
    missing = expected.keys() - observed.keys()
    unexpected = observed.keys() - expected.keys()

    require(not missing, f"Missing ISO entries: {sorted(missing)}")
    require(not unexpected, f"Unexpected ISO entries: {sorted(unexpected)}")

    for path, entry in expected.items():
        wanted = {
            key: entry[key]
            for key in ("type", "mode", "size")
        }

        require(
            observed[path] == wanted,
            f"ISO metadata mismatch: {path}: "
            f"expected={wanted}, observed={observed[path]}"
        )


def verify(tool, image, expected, root):
    image = Path(image)
    before = image.lstat()

    require(stat.S_ISREG(before.st_mode), "Invalid ISO output type")
    require(before.st_nlink == 1, "Unexpected ISO hard link")
    require(before.st_size >= 32768, "ISO output is too small")

    output = run_xorriso(
        tool, image,
        "-find", "/daia", "-exec", "lsdl", "--"
    )

    observed = parse_metadata(output)
    compare_metadata(expected, observed)

    print(
        f"ISO_METADATA_VERIFIED={len(observed)}",
        flush=True
    )

    files = [
        (path, entry)
        for path, entry in sorted(expected.items())
        if entry["type"] == "-"
    ]

    with tempfile.TemporaryDirectory(
        prefix=".loom-iso-verify-",
        dir=image.parent
    ) as temporary:

        destination = Path(temporary) / "content"

        for index, (path, entry) in enumerate(files, 1):
            require(
                not os.path.lexists(destination),
                "Unexpected extraction destination"
            )

            print(
                f"ISO_CONTENT_CHECK={index}/{len(files)} "
                f"BYTES={entry['size']} {path!r}",
                flush=True
            )

            run_xorriso(
                tool, image,
                "-osirrox", "on",
                "-extract", path, destination,
                timeout=1800
            )

            metadata = destination.lstat()

            require(
                stat.S_ISREG(metadata.st_mode),
                f"Unexpected extracted type: {path}"
            )
            require(
                stat.S_IMODE(metadata.st_mode) == entry["mode"],
                f"Extracted mode mismatch: {path}"
            )

            size, checksum = digest(destination)

            require(
                size == entry["size"]
                and checksum == entry["sha256"],
                f"ISO content mismatch: {path}"
            )

            destination.unlink()

            print(
                f"ISO_CONTENT_VERIFIED={index}/{len(files)} {path!r}",
                flush=True
            )

    require(
        snapshot(before) == snapshot(image.lstat()),
        "ISO changed during verification"
    )
    require(
        capture(root) == expected,
        "Staged payload changed during packaging"
    )

    print("ISO_PAYLOAD_VERIFICATION=PASS", flush=True)


def main():
    require(len(sys.argv) >= 2, "Missing verifier operation")
    operation = sys.argv[1]

    if operation == "capture":
        require(len(sys.argv) == 4, "Invalid capture arguments")
        root, manifest = map(Path, sys.argv[2:])
        entries = capture(root)

        with manifest.open("x", encoding="utf-8") as handle:
            json.dump(entries, handle, ensure_ascii=False, sort_keys=True)
            handle.flush()
            os.fsync(handle.fileno())

        print(f"ISO_EXPECTED_ENTRIES={len(entries)}", flush=True)

    elif operation == "verify":
        require(len(sys.argv) == 6, "Invalid verification arguments")
        tool, image, root, manifest = sys.argv[2:]

        with open(manifest, encoding="utf-8") as handle:
            expected = json.load(handle)

        require(isinstance(expected, dict), "Invalid manifest")
        require("/daia" in expected, "Missing expected payload root")

        verify(tool, image, expected, Path(root))

    else:
        raise VerificationError("Unsupported verifier operation")


if __name__ == "__main__":
    os.umask(0o077)

    try:
        main()
    except Exception as error:
        print(
            f"ISO_PAYLOAD_VERIFICATION=FAIL: {error}",
            file=sys.stderr,
            flush=True
        )
        sys.exit(1)
