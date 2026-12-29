"""Fail-closed, read-only SearXNG feature configuration.

This module never executes the configuration as shell code.
The production entry point uses a fixed absolute path.
"""

import os
import re
import stat

CONFIG_PATH = "/opt/daia/config/pragna.conf"
MAX_BYTES = 1024 * 1024

_ASSIGNMENT = re.compile(
    r"""^[ \t]*DAIA_ENABLE_SEARXNG[ \t]*=[ \t]*
    (?:"(true|false)"|'(true|false)'|(true|false))[ \t]*$""",
    re.VERBOSE,
)


class ConfigError(RuntimeError):
    pass


def _check_directory(fd):
    info = os.fstat(fd)
    if (
        not stat.S_ISDIR(info.st_mode)
        or info.st_uid != 0
        or info.st_mode & 0o022
    ):
        raise ConfigError("Untrusted configuration directory")


def _read_config(path):
    """Internal descriptor-based reader; not a production path override."""
    if not os.path.isabs(path):
        raise ConfigError("Configuration path must be absolute")

    components = path.split("/")[1:]
    if not components or any(
        not part or part in (".", "..") for part in components
    ):
        raise ConfigError("Invalid configuration path")

    directory_flags = (
        os.O_RDONLY
        | os.O_DIRECTORY
        | os.O_NOFOLLOW
        | getattr(os, "O_CLOEXEC", 0)
    )

    fd = None

    try:
        fd = os.open("/", directory_flags)
        _check_directory(fd)

        for component in components[:-1]:
            child = os.open(component, directory_flags, dir_fd=fd)
            os.close(fd)
            fd = child
            _check_directory(fd)

        file_flags = (
            os.O_RDONLY
            | os.O_NOFOLLOW
            | os.O_NONBLOCK
            | getattr(os, "O_CLOEXEC", 0)
        )

        config_fd = os.open(
            components[-1],
            file_flags,
            dir_fd=fd,
        )

        try:
            info = os.fstat(config_fd)

            if (
                not stat.S_ISREG(info.st_mode)
                or info.st_uid != 0
                or info.st_gid != 0
                or stat.S_IMODE(info.st_mode) != 0o644
                or info.st_size > MAX_BYTES
            ):
                raise ConfigError("Untrusted configuration file")

            with os.fdopen(
                os.dup(config_fd),
                "rb",
            ) as stream:
                data = stream.read(MAX_BYTES + 1)

            if len(data) > MAX_BYTES:
                raise ConfigError("Configuration too large")

        finally:
            os.close(config_fd)

    except OSError as exc:
        raise ConfigError("Configuration access failed") from exc

    finally:
        if fd is not None:
            os.close(fd)

    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ConfigError("Configuration is not UTF-8") from exc


def _parse(contents):
    values = []

    for line in contents.splitlines():
        stripped = line.strip()

        if not stripped or stripped.startswith("#"):
            continue

        if not stripped.startswith("DAIA_ENABLE_SEARXNG"):
            continue

        match = _ASSIGNMENT.fullmatch(line)

        if match is None:
            raise ConfigError("Malformed SearXNG flag")

        values.append(
            next(value for value in match.groups() if value is not None)
        )

    if len(values) != 1:
        raise ConfigError("SearXNG flag must appear exactly once")

    return values[0] == "true"


def enabled():
    """Production entry point: root-only and fixed configuration path."""
    if os.geteuid() != 0:
        raise ConfigError("Root required")

    return _parse(_read_config(CONFIG_PATH))


# Persistent appliance-local SearXNG settings.
# Separate from the registration directory: the latter has
# its own strict create-only identity contract.

SETTINGS_DIRECTORY = "/var/lib/daia/searxng-settings"
SETTINGS_NAME = "settings.yml"
SETTINGS_LIMIT = 65536


def default_settings(secret=None):
    """JSON is valid YAML and avoids unsafe YAML interpolation."""
    import json
    import secrets

    if secret is None:
        secret = secrets.token_urlsafe(48)

    if not isinstance(secret, str) or len(secret) < 32:
        raise ConfigError("Invalid settings secret")

    return (
        json.dumps(
            {
                "use_default_settings": True,
                "server": {
                    "secret_key": secret,
                    "bind_address": "0.0.0.0",
                    "port": 8080,
                },
                "search": {
                    "formats": ["html", "json"],
                },
                "engines": [
                    {
                        "name": "yahoo",
                        "disabled": False,
                        "weight": 2,
                    },
                    {
                        "name": "mwmbl",
                        "disabled": False,
                        "weight": 1,
                    },
                    {
                        "name": "duckduckgo",
                        "disabled": True,
                    },
                    {
                        "name": "google cse",
                        "disabled": True,
                    },
                ],
            },
            indent=2,
        ) + "\n"
    ).encode("utf-8")


def _read_settings_at(fd, owner=(0, 0)):
    flags = (
        os.O_RDONLY
        | os.O_NOFOLLOW
        | os.O_NONBLOCK
        | os.O_CLOEXEC
    )

    child = os.open(
        SETTINGS_NAME, flags, dir_fd=fd
    )

    try:
        before = os.fstat(child)

        if (
            not stat.S_ISREG(before.st_mode)
            or (before.st_uid, before.st_gid) != owner
            or stat.S_IMODE(before.st_mode) != 0o644
            or before.st_nlink != 1
            or not 0 < before.st_size <= SETTINGS_LIMIT
        ):
            raise ConfigError("Untrusted SearXNG settings file")

        with os.fdopen(os.dup(child), "rb") as stream:
            raw = stream.read(SETTINGS_LIMIT + 1)

        after = os.fstat(child)

        if (
            len(raw) != before.st_size
            or (
                before.st_dev,
                before.st_ino,
                before.st_size,
                before.st_mtime_ns,
                before.st_ctime_ns,
            ) != (
                after.st_dev,
                after.st_ino,
                after.st_size,
                after.st_mtime_ns,
                after.st_ctime_ns,
            )
        ):
            raise ConfigError("Settings changed during read")

        raw.decode("utf-8")

        return raw

    finally:
        os.close(child)


def _ensure_settings_at(fd, owner=(0, 0)):
    """Publish complete defaults only when settings are absent."""
    import secrets

    try:
        _read_settings_at(fd, owner)
        return False
    except FileNotFoundError:
        pass

    temporary = ".settings-" + secrets.token_hex(16)

    flags = (
        os.O_WRONLY
        | os.O_CREAT
        | os.O_EXCL
        | os.O_NOFOLLOW
        | os.O_CLOEXEC
    )

    output = os.open(
        temporary, flags, 0o600, dir_fd=fd
    )

    try:
        with os.fdopen(output, "wb") as stream:
            stream.write(default_settings())
            stream.flush()
            os.fchmod(stream.fileno(), 0o644)
            os.fsync(stream.fileno())

        try:
            os.link(
                temporary,
                SETTINGS_NAME,
                src_dir_fd=fd,
                dst_dir_fd=fd,
                follow_symlinks=False,
            )
            created = True
        except FileExistsError:
            created = False

    finally:
        os.unlink(temporary, dir_fd=fd)

    os.fsync(fd)
    _read_settings_at(fd, owner)

    return created


def settings(create=False):
    """Fixed root-only production path, with trusted ancestors."""
    if os.geteuid() != 0:
        raise ConfigError("Root required")

    flags = (
        os.O_RDONLY
        | os.O_DIRECTORY
        | os.O_NOFOLLOW
        | os.O_CLOEXEC
    )

    fd = os.open("/", flags)

    try:
        _check_directory(fd)

        parts = SETTINGS_DIRECTORY.split("/")[1:]

        for component in parts[:-1]:
            child = os.open(
                component, flags, dir_fd=fd
            )

            os.close(fd)
            fd = child
            _check_directory(fd)

        if create:
            try:
                os.mkdir(
                    parts[-1], mode=0o700, dir_fd=fd
                )
                os.fsync(fd)
            except FileExistsError:
                pass

        child = os.open(
            parts[-1], flags, dir_fd=fd
        )

        os.close(fd)
        fd = child

        info = os.fstat(fd)

        if (
            info.st_uid != 0
            or info.st_gid != 0
            or stat.S_IMODE(info.st_mode) != 0o700
        ):
            raise ConfigError("Untrusted settings directory")

        if create:
            _ensure_settings_at(fd)

        _read_settings_at(fd)

        return True

    finally:
        os.close(fd)


if __name__ == "__main__":
    import sys

    try:
        if sys.argv[1:] == ["--ensure-settings"]:
            settings(create=True)
        elif sys.argv[1:] == ["--verify-settings"]:
            settings(create=False)
        else:
            raise ConfigError("Unexpected settings operation")

        print("SEARXNG_SETTINGS=PASS")

    except (OSError, ValueError, ConfigError) as error:
        print(
            "SearXNG settings refused: " + str(error),
            file=sys.stderr,
        )
        raise SystemExit(1)
