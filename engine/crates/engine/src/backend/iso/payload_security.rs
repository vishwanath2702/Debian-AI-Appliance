//! Security policy for the outer appliance payload.
//!
//! This policy does not apply to the Debian SquashFS rootfs.
//! Filename restrictions are defense in depth, not a proof
//! that arbitrary file contents contain no credentials.

#[cfg(not(target_os = "linux"))]
use std::{fs, os::unix::fs::MetadataExt};
use std::{io, path::Path};

fn reject(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unsafe appliance payload entry {:?}: {reason}", path),
    )
}

fn validate_name(path: &Path) -> io::Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| reject(path, "unsupported filename"))?
        .to_ascii_lowercase();

    if name.chars().any(char::is_control) {
        return Err(reject(path, "control character in filename"));
    }

    if name == "__pycache__" || name.ends_with(".pyc") || name.ends_with(".pyo") {
        return Err(reject(path, "Python build cache"));
    }

    let forbidden = [
        ".env",
        ".netrc",
        ".pgpass",
        ".ssh",
        ".gnupg",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "shadow",
        "gshadow",
        "credentials",
        "credentials.json",
        "credentials.yaml",
        "credentials.yml",
        "secrets",
        "secrets.json",
        "secrets.yaml",
        "secrets.yml",
    ];

    let suffixes = [".key", ".p12", ".pfx", ".kdbx", ".sqlite", ".sqlite3"];

    if forbidden.contains(&name.as_str()) || suffixes.iter().any(|suffix| name.ends_with(suffix)) {
        return Err(reject(path, "sensitive filename"));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_payload_path_policy(path: &Path, root: &Path) -> io::Result<()> {
    if path != root {
        validate_name(path)?;
    }

    let relative = path
        .strip_prefix(root)
        .map_err(|_| reject(path, "invalid relative path"))?;

    for prefix in [
        "var/lib",
        "var/log",
        "var/cache",
        "run",
        "root",
        "home",
        "opt/daia/state",
        "opt/daia/credentials",
    ] {
        if relative.starts_with(prefix) {
            return Err(reject(path, "runtime state directory"));
        }
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn descriptor_snapshot(metadata: &rustix::fs::Stat) -> impl PartialEq {
    (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_uid,
        metadata.st_gid,
        metadata.st_nlink,
        metadata.st_size,
        metadata.st_mtime,
        metadata.st_mtime_nsec,
        metadata.st_ctime,
        metadata.st_ctime_nsec,
    )
}

#[cfg(target_os = "linux")]
fn validate_descriptor_metadata(
    path: &Path,
    metadata: &rustix::fs::Stat,
    device: u64,
    uid: u32,
) -> io::Result<()> {
    use rustix::fs::FileType;

    if metadata.st_dev as u64 != device {
        return Err(reject(path, "filesystem boundary"));
    }

    if metadata.st_uid != 0 && metadata.st_uid != uid {
        return Err(reject(path, "unexpected owner"));
    }

    if metadata.st_mode & 0o7000 != 0 {
        return Err(reject(path, "privileged or sticky mode"));
    }

    if metadata.st_mode & 0o022 != 0 {
        return Err(reject(path, "group or other writable"));
    }

    match FileType::from_raw_mode(metadata.st_mode) {
        FileType::Directory => {}
        FileType::RegularFile => {
            if metadata.st_nlink != 1 {
                return Err(reject(path, "unexpected hard link"));
            }
        }
        FileType::Symlink => {
            return Err(reject(path, "symbolic link"));
        }
        _ => {
            return Err(reject(path, "special filesystem entry"));
        }
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_directory_descriptor(
    directory: &std::os::fd::OwnedFd,
    path: &Path,
    root: &Path,
    device: u64,
    uid: u32,
) -> io::Result<()> {
    use rustix::fs::{fstat, openat, statat, AtFlags, FileType, Mode, OFlags, RawDir};
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let before = fstat(directory)?;

    validate_descriptor_metadata(path, &before, device, uid)?;

    if FileType::from_raw_mode(before.st_mode) != FileType::Directory {
        return Err(reject(path, "not a directory"));
    }

    let mut buffer = [MaybeUninit::<u8>::uninit(); 8192];
    let mut entries = RawDir::new(directory, &mut buffer);

    while let Some(result) = entries.next() {
        let entry = result?;
        let name = entry.file_name();

        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }

        let child_path = path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));

        // Both filename and runtime-state policies are mandatory.
        validate_payload_path_policy(&child_path, root)?;

        let observed = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;

        validate_descriptor_metadata(&child_path, &observed, device, uid)?;

        let descriptor = openat(
            directory,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;

        let opened = fstat(&descriptor)?;

        validate_descriptor_metadata(&child_path, &opened, device, uid)?;

        if descriptor_snapshot(&observed) != descriptor_snapshot(&opened) {
            return Err(reject(&child_path, "entry replaced"));
        }

        if FileType::from_raw_mode(opened.st_mode) == FileType::Directory {
            let child_directory = openat(
                &descriptor,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;

            let child_metadata = fstat(&child_directory)?;

            if descriptor_snapshot(&opened) != descriptor_snapshot(&child_metadata) {
                return Err(reject(&child_path, "directory replaced"));
            }

            validate_directory_descriptor(&child_directory, &child_path, root, device, uid)?;
        }

        let after = fstat(&descriptor)?;

        let current = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;

        if descriptor_snapshot(&opened) != descriptor_snapshot(&after)
            || descriptor_snapshot(&opened) != descriptor_snapshot(&current)
        {
            return Err(reject(&child_path, "entry changed during validation"));
        }
    }

    let after = fstat(directory)?;

    if descriptor_snapshot(&before) != descriptor_snapshot(&after) {
        return Err(reject(path, "directory changed during validation"));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn validate(root: &Path) -> io::Result<()> {
    use rustix::fs::fstat;

    if !root.is_absolute() || root.canonicalize()? != root {
        return Err(reject(root, "noncanonical payload root"));
    }

    let directory = crate::secure_copy::open_source_directory_nofollow(root)?;

    let before = fstat(&directory)?;
    let uid = rustix::process::geteuid().as_raw();

    validate_directory_descriptor(&directory, root, root, before.st_dev as u64, uid)?;

    let current = crate::secure_copy::open_source_directory_nofollow(root)?;

    let after = fstat(&current)?;

    if descriptor_snapshot(&before) != descriptor_snapshot(&after) {
        return Err(reject(root, "payload root replaced"));
    }

    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn validate_entry(path: &Path, root: &Path, device: u64, uid: u32) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let mode = metadata.mode() & 0o7777;

    if metadata.file_type().is_symlink() {
        return Err(reject(path, "symbolic link"));
    }

    if metadata.dev() != device {
        return Err(reject(path, "filesystem boundary"));
    }

    if metadata.uid() != 0 && metadata.uid() != uid {
        return Err(reject(path, "unexpected owner"));
    }

    if mode & 0o7000 != 0 {
        return Err(reject(path, "privileged or sticky mode"));
    }

    if mode & 0o022 != 0 {
        return Err(reject(path, "group or other writable"));
    }

    if path != root {
        validate_name(path)?;
    }

    let relative = path
        .strip_prefix(root)
        .map_err(|_| reject(path, "invalid relative path"))?;

    for prefix in [
        "var/lib",
        "var/log",
        "var/cache",
        "run",
        "root",
        "home",
        "opt/daia/state",
        "opt/daia/credentials",
    ] {
        if relative.starts_with(prefix) {
            return Err(reject(path, "runtime state directory"));
        }
    }

    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            validate_entry(&entry?.path(), root, device, uid)?;
        }
    } else if metadata.is_file() {
        if metadata.nlink() != 1 {
            return Err(reject(path, "unexpected hard link"));
        }
    } else {
        return Err(reject(path, "special filesystem entry"));
    }

    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn validate(root: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(root)?;

    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(reject(root, "payload root is not a directory"));
    }

    if !root.is_absolute() || root.canonicalize()? != root {
        return Err(reject(root, "noncanonical payload root"));
    }

    validate_entry(
        root,
        root,
        metadata.dev(),
        rustix::process::geteuid().as_raw(),
    )
}

#[cfg(test)]
mod tests {
    use super::validate;
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
        path::Path,
    };

    fn fixture() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        temp
    }

    fn file(root: &Path, name: &str, mode: u32) {
        let path = root.join(name);
        fs::write(&path, b"synthetic fixture").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn accepts_declared_safe_modes() {
        let temp = fixture();

        for mode in [0o644, 0o755, 0o600, 0o700, 0o444] {
            file(temp.path(), &format!("file-{mode:o}"), mode);
        }

        validate(temp.path()).unwrap();
    }

    #[test]
    fn rejects_group_writable_file() {
        let temp = fixture();
        file(temp.path(), "config", 0o664);
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_world_writable_file() {
        let temp = fixture();
        file(temp.path(), "config", 0o666);
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_writable_directory() {
        let temp = fixture();
        let directory = temp.path().join("directory");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_setuid() {
        let temp = fixture();
        file(temp.path(), "helper", 0o4755);
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_setgid() {
        let temp = fixture();
        file(temp.path(), "helper", 0o2755);
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_sticky_mode() {
        let temp = fixture();
        file(temp.path(), "helper", 0o1755);
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_symbolic_link() {
        let temp = fixture();
        file(temp.path(), "original", 0o644);
        symlink("original", temp.path().join("alias")).unwrap();
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_hard_link() {
        let temp = fixture();
        file(temp.path(), "original", 0o644);
        fs::hard_link(temp.path().join("original"), temp.path().join("alias")).unwrap();
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_special_file() {
        let temp = fixture();
        let socket = temp.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_sensitive_filenames() {
        for name in [
            ".env",
            ".pgpass",
            "id_ed25519",
            "credentials.json",
            "server.key",
            "database.sqlite3",
        ] {
            let temp = fixture();
            file(temp.path(), name, 0o600);
            assert!(validate(temp.path()).is_err(), "{name}");
        }
    }

    #[test]
    fn rejects_python_cache_directory() {
        let temp = fixture();
        fs::create_dir(temp.path().join("__pycache__")).unwrap();
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_python_bytecode() {
        let temp = fixture();
        file(temp.path(), "module.pyc", 0o644);
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_runtime_state() {
        let temp = fixture();
        fs::create_dir_all(temp.path().join("var/lib/daia")).unwrap();
        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_symlinked_root() {
        let temp = fixture();
        let directory = temp.path().join("directory");
        fs::create_dir(&directory).unwrap();
        let alias = temp.path().join("alias");
        symlink(directory, &alias).unwrap();
        assert!(validate(&alias).is_err());
    }

    #[test]
    fn rejects_symlinked_payload_ancestor() {
        let temp = fixture();

        let actual = temp.path().join("actual");
        fs::create_dir(&actual).unwrap();

        let payload = actual.join("payload");
        fs::create_dir(&payload).unwrap();

        let alias = temp.path().join("alias");
        symlink(&actual, &alias).unwrap();

        assert!(validate(&alias.join("payload")).is_err());
    }

    #[test]
    fn rejects_nested_symbolic_link() {
        let temp = fixture();

        let nested = temp.path().join("nested");
        fs::create_dir(&nested).unwrap();

        file(temp.path(), "regular", 0o644);

        symlink(temp.path().join("regular"), nested.join("alias")).unwrap();

        assert!(validate(temp.path()).is_err());
    }

    #[test]
    fn rejects_nested_sensitive_filename() {
        let temp = fixture();

        let nested = temp.path().join("nested");
        fs::create_dir(&nested).unwrap();

        file(&nested, "credentials.json", 0o600);

        let error = validate(temp.path()).unwrap_err();

        assert!(error.to_string().contains("sensitive filename"));
    }

    #[test]
    fn accepts_nested_safe_payload() {
        let temp = fixture();

        let nested = temp.path().join("nested");
        fs::create_dir(&nested).unwrap();

        fs::set_permissions(&nested, fs::Permissions::from_mode(0o755)).unwrap();

        file(&nested, "runtime.sh", 0o755);
        file(&nested, "settings.conf", 0o644);

        assert!(validate(temp.path()).is_ok());
    }

    #[test]
    fn rejects_non_utf8_filename() {
        use std::os::unix::ffi::OsStrExt;

        let temp = fixture();

        let name = std::ffi::OsStr::from_bytes(b"invalid-\xff");
        let path = temp.path().join(name);

        fs::write(&path, b"synthetic fixture").unwrap();

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let error = validate(temp.path()).unwrap_err();

        assert!(error.to_string().contains("unsupported filename"));
    }

    #[test]
    fn rejects_control_character_filename() {
        let temp = fixture();

        file(temp.path(), "invalid\nname", 0o644);

        let error = validate(temp.path()).unwrap_err();

        assert!(error.to_string().contains("control character"));
    }
}
