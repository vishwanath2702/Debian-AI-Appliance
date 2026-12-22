use inspector::{LinuxStorageInspector, StorageInspector};
use model::{DiscoveredStorage, DiscoveredStorageId, InstallationIntent, Plan, UserConfiguration};

use std::{
    io::{self, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

use crate::{SystemContentImportFileSystem, SystemContentImportOperationExecutor};

const RUNTIME_PAYLOAD_DIRECTORY: &str = "/run/live/medium/daia";

/// Firmware boot mode used for an installed DAIA system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallationFirmwareMode {
    /// UEFI firmware boot.
    Uefi,
    /// Legacy BIOS firmware boot.
    Bios,
}

/// Detects the firmware mode from the running Linux environment.
#[must_use]
pub fn detect_installation_firmware_mode() -> InstallationFirmwareMode {
    installation_firmware_mode_from_efi_directory(std::path::Path::new("/sys/firmware/efi"))
}

fn installation_firmware_mode_from_efi_directory(
    efi_directory: &std::path::Path,
) -> InstallationFirmwareMode {
    if efi_directory.is_dir() {
        InstallationFirmwareMode::Uefi
    } else {
        InstallationFirmwareMode::Bios
    }
}

#[cfg(test)]
mod firmware_detection_tests {
    use super::{InstallationFirmwareMode, installation_firmware_mode_from_efi_directory};

    #[test]
    fn detects_uefi_from_existing_efi_directory() {
        let directory = tempfile::tempdir().expect("temporary directory");

        assert_eq!(
            installation_firmware_mode_from_efi_directory(directory.path()),
            InstallationFirmwareMode::Uefi
        );
    }

    #[test]
    fn detects_bios_when_efi_directory_is_absent() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let missing = directory.path().join("efi");

        assert_eq!(
            installation_firmware_mode_from_efi_directory(&missing),
            InstallationFirmwareMode::Bios
        );
    }

    #[test]
    fn detects_bios_when_efi_path_is_not_a_directory() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let file = directory.path().join("efi");
        std::fs::write(&file, b"not a directory").expect("create test file");

        assert_eq!(
            installation_firmware_mode_from_efi_directory(&file),
            InstallationFirmwareMode::Bios
        );
    }
}

/// Role of a partition in an installed DAIA system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallationPartitionRole {
    /// EFI System Partition used for UEFI boot.
    EfiSystem,

    /// BIOS Boot Partition used for GRUB embedding on GPT disks.
    BiosBoot,

    /// Root filesystem containing the installed appliance.
    Root,
}
/// Describes one partition required by an installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationPartition {
    role: InstallationPartitionRole,
    filesystem: String,
    size_mib: Option<u64>,
}
impl InstallationPartition {
    /// Creates an installation partition description.
    #[must_use]
    pub fn new(
        role: InstallationPartitionRole,
        filesystem: impl Into<String>,
        size_mib: Option<u64>,
    ) -> Self {
        Self {
            role,
            filesystem: filesystem.into(),
            size_mib,
        }
    }

    /// Returns the partition role.
    #[must_use]
    pub const fn role(&self) -> InstallationPartitionRole {
        self.role
    }

    /// Returns the filesystem type.
    #[must_use]
    pub fn filesystem(&self) -> &str {
        &self.filesystem
    }
    /// Returns the requested partition size in MiB.
    ///
    /// `None` means the partition should consume the remaining space.
    #[must_use]
    pub const fn size_mib(&self) -> Option<u64> {
        self.size_mib
    }
}

/// Returns the default DAIA installation partition layout.
#[must_use]
pub fn default_installation_partitions() -> Vec<InstallationPartition> {
    installation_partitions_for_firmware(InstallationFirmwareMode::Uefi)
}

/// Returns the partition layout appropriate for the selected firmware mode.
#[must_use]
pub fn installation_partitions_for_firmware(
    firmware: InstallationFirmwareMode,
) -> Vec<InstallationPartition> {
    match firmware {
        InstallationFirmwareMode::Uefi => vec![
            InstallationPartition::new(InstallationPartitionRole::EfiSystem, "fat32", Some(512)),
            InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
        ],
        InstallationFirmwareMode::Bios => vec![
            InstallationPartition::new(InstallationPartitionRole::BiosBoot, "none", Some(2)),
            InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
        ],
    }
}

fn partition_device_path(device_path: &std::path::Path, partition_number: usize) -> PathBuf {
    let device = device_path.to_string_lossy();

    if device
        .chars()
        .last()
        .is_some_and(|character| character.is_ascii_digit())
    {
        PathBuf::from(format!("{device}p{partition_number}"))
    } else {
        PathBuf::from(format!("{device}{partition_number}"))
    }
}
fn filesystem_uuid<R>(runner: &mut R, partition_path: &std::path::Path) -> io::Result<String>
where
    R: InstallationCommandRunner,
{
    let mut command = Command::new("blkid");

    command
        .arg("-s")
        .arg("UUID")
        .arg("-o")
        .arg("value")
        .arg(partition_path);

    let output = runner.output(&mut command)?;

    let uuid = std::str::from_utf8(&output)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
        .trim();

    if uuid.is_empty() {
        return Err(io::Error::other(format!(
            "filesystem UUID is missing for {}",
            partition_path.display()
        )));
    }

    Ok(uuid.to_owned())
}
const REQUIRED_INSTALLATION_COMMANDS: &[&str] = &[
    "wipefs",
    "parted",
    "mkfs.fat",
    "mkfs.ext4",
    "mkdir",
    "mount",
    "umount",
    "blkid",
    "sudo",
    "unsquashfs",
    "systemctl",
];

fn installation_command_path_is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn installation_command_exists_in_path(command: &str, path: &std::ffi::OsStr) -> bool {
    std::env::split_paths(path)
        .any(|directory| installation_command_path_is_executable(&directory.join(command)))
}

fn installation_command_exists(command: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| installation_command_exists_in_path(command, &path))
}

/// Validates that the commands required for system installation are available.
///
/// # Errors
///
/// Returns an error when a required installation command is unavailable.
pub fn validate_installation_commands() -> io::Result<()> {
    for command in REQUIRED_INSTALLATION_COMMANDS {
        if !installation_command_exists(command) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("required installation command not found: {command}"),
            ));
        }
    }

    let chroot = std::path::Path::new("/usr/sbin/chroot");

    if !installation_command_path_is_executable(chroot) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "required installation command not found: {}",
                chroot.display()
            ),
        ));
    }

    Ok(())
}

fn command_in_root(root: &std::path::Path, program: &str, args: &[&str]) -> Command {
    let mut command = Command::new("sudo");

    command
        .arg("/usr/sbin/chroot")
        .arg(root)
        .arg(program)
        .args(args);

    command
}

fn installed_mount_point(mount: &InstallationMount) -> io::Result<PathBuf> {
    let relative = mount.mount_point().strip_prefix("/target").map_err(|_| {
        io::Error::other(format!(
            "installation mount is outside target root: {}",
            mount.mount_point().display()
        ))
    })?;

    if relative.as_os_str().is_empty() {
        Ok(PathBuf::from("/"))
    } else {
        Ok(PathBuf::from("/").join(relative))
    }
}

fn installation_fstab(
    root_uuid: &str,
    efi_uuid: Option<&str>,
    mounts: &[InstallationMount],
) -> io::Result<String> {
    let root_mount = mounts
        .iter()
        .find(|mount| mount.role() == InstallationPartitionRole::Root)
        .ok_or_else(|| io::Error::other("root mount is missing"))?;

    let root_mount_point = installed_mount_point(root_mount)?;

    let mut fstab = format!(
        "UUID={root_uuid}\t{}\text4\tdefaults\t0\t1\n",
        root_mount_point.display(),
    );

    let efi_mount = mounts
        .iter()
        .find(|mount| mount.role() == InstallationPartitionRole::EfiSystem);

    match (efi_uuid, efi_mount) {
        (Some(efi_uuid), Some(efi_mount)) => {
            let efi_mount_point = installed_mount_point(efi_mount)?;

            fstab.push_str(&format!(
                "UUID={efi_uuid}\t{}\tvfat\tumask=0077\t0\t2\n",
                efi_mount_point.display(),
            ));
        }
        (None, None) => {}
        (Some(_), None) => {
            return Err(io::Error::other("EFI mount is missing"));
        }
        (None, Some(_)) => {
            return Err(io::Error::other("EFI UUID is missing"));
        }
    }

    Ok(fstab)
}

/// Describes one filesystem mount required by an installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationMount {
    role: InstallationPartitionRole,
    mount_point: PathBuf,
}
impl InstallationMount {
    /// Creates an installation mount description.
    #[must_use]
    pub fn new(role: InstallationPartitionRole, mount_point: impl Into<PathBuf>) -> Self {
        Self {
            role,
            mount_point: mount_point.into(),
        }
    }

    /// Returns the partition role mounted at this location.
    #[must_use]
    pub const fn role(&self) -> InstallationPartitionRole {
        self.role
    }

    /// Returns the mount point.
    #[must_use]
    pub fn mount_point(&self) -> &std::path::Path {
        &self.mount_point
    }
}
/// Returns the default DAIA installation mount layout.
#[must_use]
pub fn default_installation_mounts() -> Vec<InstallationMount> {
    installation_mounts_for_firmware(InstallationFirmwareMode::Uefi)
}

pub fn installation_mounts_for_firmware(
    firmware: InstallationFirmwareMode,
) -> Vec<InstallationMount> {
    match firmware {
        InstallationFirmwareMode::Uefi => vec![
            InstallationMount::new(InstallationPartitionRole::Root, "/target"),
            InstallationMount::new(InstallationPartitionRole::EfiSystem, "/target/boot/efi"),
        ],
        InstallationFirmwareMode::Bios => vec![InstallationMount::new(
            InstallationPartitionRole::Root,
            "/target",
        )],
    }
}

/// A non-executed operation required to prepare an installation target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallationOperation {
    /// Prepare the selected physical disk for installation.
    PrepareDisk {
        /// Stable identifier of the selected physical storage.
        storage_id: DiscoveredStorageId,

        /// Validated Linux device path for the selected storage.
        device_path: PathBuf,
    },
    /// Create the partition layout on the selected disk.
    PartitionDisk {
        /// Stable identifier of the selected physical storage.
        storage_id: DiscoveredStorageId,

        /// Validated Linux device path for the selected storage.
        device_path: PathBuf,

        /// Partition layout to create on the selected disk.
        partitions: Vec<InstallationPartition>,
    },

    /// Create the filesystems required by the installed system.
    CreateFilesystems {
        /// Validated Linux device path for the selected storage.
        device_path: PathBuf,

        /// Partitions whose filesystems should be created.
        partitions: Vec<InstallationPartition>,
    },
    /// Mount the prepared target filesystems.
    MountFilesystems {
        device_path: PathBuf,
        partitions: Vec<InstallationPartition>,
        mounts: Vec<InstallationMount>,
    },
    /// Install the prepared DAIA system image into the target filesystem.
    InstallSystemImage {
        /// Target root filesystem receiving the installed system.
        root: PathBuf,

        /// SquashFS image containing the prepared DAIA system.
        image: PathBuf,
    },

    /// Remove live-environment configuration from the installed system.
    NormalizeInstalledSystem {
        /// Target root filesystem containing the installed system.
        root: PathBuf,
    },

    /// Create the configured human administrator in the installed system.
    CreateAdministrator {
        /// Target root filesystem containing the installed system.
        root: PathBuf,

        /// Non-secret identity of the human administrator.
        user: UserConfiguration,
    },

    ConfigureFstab {
        device_path: PathBuf,
        partitions: Vec<InstallationPartition>,
        mounts: Vec<InstallationMount>,
    },

    /// Configure localization in the installed target filesystem.
    ConfigureLocalization {
        root: PathBuf,
        localization: model::LocalizationConfiguration,
    },
    /// Configure the installed appliance hostname and local host resolution.
    ConfigureApplianceIdentity {
        root: PathBuf,
        identity: model::ApplianceIdentity,
    },

    /// Import selected external content into the installed appliance.
    ImportContent {
        content: crate::PreparedContentImport,
    },

    /// Persists appliance state while the installed target is still mounted.
    PersistApplianceState {
        root: PathBuf,
        profile_name: String,
        model_realization_intents: Vec<model::ModelRealizationIntent>,
    },

    /// Deploys the DAIA runtime into the installed system.
    DeployRuntime { root: PathBuf },

    /// Enables DAIA first-boot initialization in the installed system.
    EnableFirstBoot { root: PathBuf },

    /// Prepares runtime filesystems required by commands executed inside the target root.
    PrepareTargetRuntime {
        root: PathBuf,
        firmware: InstallationFirmwareMode,
    },
    /// Install the bootloader into the installed system.
    InstallBootloader {
        root: PathBuf,
        device_path: PathBuf,
        firmware: InstallationFirmwareMode,
    },
    /// Cleans up temporary runtime filesystems mounted inside the target root.
    CleanupTargetRuntime { root: PathBuf },
    /// Unmounts the installed filesystems after installation is complete.
    UnmountFilesystems { mounts: Vec<InstallationMount> },
}
impl InstallationOperation {
    /// Returns whether this operation cleans up installation resources.
    #[must_use]
    pub const fn is_cleanup(&self) -> bool {
        matches!(
            self,
            Self::CleanupTargetRuntime { .. } | Self::UnmountFilesystems { .. }
        )
    }
}

/// Executes one planned installation operation.
pub trait InstallationOperationExecutor {
    /// Error produced while executing an operation.
    type Error;

    /// Executes one installation operation.
    ///
    /// # Errors
    ///
    /// Returns an executor-specific error if the operation fails.
    fn execute_operation(&mut self, operation: &InstallationOperation) -> Result<(), Self::Error>;
}
#[cfg(target_os = "linux")]
fn open_runtime_source_directory(source: &std::path::Path) -> io::Result<std::os::fd::OwnedFd> {
    crate::secure_copy::open_source_directory_nofollow(source)
}

#[cfg(target_os = "linux")]
fn inspect_runtime_source_entries(source: &std::os::fd::OwnedFd) -> io::Result<()> {
    use rustix::fs::{FileType, Mode, OFlags, RawDir};
    use std::mem::MaybeUninit;

    let mut buffer = [MaybeUninit::<u8>::uninit(); 8192];
    let mut entries = RawDir::new(source, &mut buffer);

    while let Some(result) = entries.next() {
        let entry = result?;
        let name = entry.file_name();

        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }

        let descriptor = rustix::fs::openat(
            source,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;

        let metadata = rustix::fs::fstat(&descriptor)?;

        match FileType::from_raw_mode(metadata.st_mode) {
            FileType::RegularFile | FileType::Directory => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "runtime payload contains an unsupported file type",
                ));
            }
        }
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_runtime_destination_ancestor(directory: &std::os::fd::OwnedFd) -> io::Result<()> {
    use rustix::fs::FileType;

    let metadata = rustix::fs::fstat(directory)?;
    let effective_uid = rustix::process::geteuid().as_raw();
    let mode = metadata.st_mode;

    let trusted_owner = metadata.st_uid == 0 || metadata.st_uid == effective_uid;
    let protected_directory = mode & 0o022 == 0;
    let protected_sticky_directory = metadata.st_uid == 0 && mode & 0o7777 == 0o1777;

    if FileType::from_raw_mode(mode) != FileType::Directory
        || !trusted_owner
        || !(protected_directory || protected_sticky_directory)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime destination ancestor has unsafe ownership or permissions",
        ));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_runtime_destination_directory(directory: &std::os::fd::OwnedFd) -> io::Result<()> {
    use rustix::fs::FileType;

    let metadata = rustix::fs::fstat(directory)?;
    let effective_uid = rustix::process::geteuid().as_raw();

    if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory
        || metadata.st_uid != effective_uid
        || metadata.st_mode & 0o022 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime destination directory has unsafe ownership or permissions",
        ));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn open_or_create_runtime_destination_directory(
    parent: &std::os::fd::OwnedFd,
    name: &std::ffi::CStr,
) -> io::Result<std::os::fd::OwnedFd> {
    let directory = crate::secure_copy::open_or_create_directory_nofollow(parent, name)?;
    validate_runtime_destination_directory(&directory)?;
    Ok(directory)
}

#[cfg(all(test, target_os = "linux"))]
mod runtime_destination_directory_helper_tests {
    use super::open_or_create_runtime_destination_directory;
    use rustix::fs::{Mode, OFlags};

    #[test]
    fn runtime_destination_directory_helper_creates_and_reopens_directory() {
        let temporary = tempfile::tempdir().unwrap();

        let parent = rustix::fs::open(
            temporary.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        let name = c"runtime";

        let first = open_or_create_runtime_destination_directory(&parent, name).unwrap();
        assert!(temporary.path().join("runtime").is_dir());

        let second = open_or_create_runtime_destination_directory(&parent, name).unwrap();

        let first_metadata = rustix::fs::fstat(&first).unwrap();
        let second_metadata = rustix::fs::fstat(&second).unwrap();

        assert_eq!(first_metadata.st_ino, second_metadata.st_ino);
        assert_eq!(first_metadata.st_dev, second_metadata.st_dev);
    }

    #[test]
    fn runtime_destination_directory_helper_rejects_regular_file() {
        let temporary = tempfile::tempdir().unwrap();

        let parent = rustix::fs::open(
            temporary.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        std::fs::write(temporary.path().join("occupied"), b"keep me").unwrap();

        let result = open_or_create_runtime_destination_directory(&parent, c"occupied");

        assert!(
            result.is_err(),
            "existing regular file must not be treated as a directory"
        );

        assert_eq!(
            std::fs::read(temporary.path().join("occupied")).unwrap(),
            b"keep me"
        );
    }

    #[test]
    fn runtime_destination_directory_helper_rejects_symlink() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();

        let parent = rustix::fs::open(
            temporary.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        symlink(outside.path(), temporary.path().join("linked")).unwrap();

        let result = open_or_create_runtime_destination_directory(&parent, c"linked");

        assert!(result.is_err(), "destination symlink must be rejected");
    }
    #[test]
    fn runtime_destination_directory_helper_rejects_group_writable_directory() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path().join("unsafe");
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o775)).unwrap();

        let parent = rustix::fs::open(
            temporary.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        let result = super::open_or_create_runtime_destination_directory(&parent, c"unsafe");

        assert!(
            result.is_err(),
            "group-writable destination must be rejected"
        );
    }

    #[test]
    fn runtime_destination_directory_helper_rejects_world_writable_directory() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path().join("unsafe");
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o777)).unwrap();

        let parent = rustix::fs::open(
            temporary.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        let result = super::open_or_create_runtime_destination_directory(&parent, c"unsafe");

        assert!(
            result.is_err(),
            "world-writable destination must be rejected"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod runtime_destination_ancestor_tests {
    use super::validate_runtime_destination_ancestor;
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn open_directory(path: &std::path::Path) -> std::os::fd::OwnedFd {
        rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap()
    }

    #[test]
    fn ancestor_accepts_secure_owned_directory() {
        let temporary = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o700)).unwrap();

        let directory = open_directory(temporary.path());
        assert!(validate_runtime_destination_ancestor(&directory).is_ok());
    }

    #[test]
    fn ancestor_rejects_group_writable_directory() {
        let temporary = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o770)).unwrap();

        let directory = open_directory(temporary.path());
        assert!(validate_runtime_destination_ancestor(&directory).is_err());
    }

    #[test]
    fn ancestor_rejects_world_writable_directory() {
        let temporary = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o777)).unwrap();

        let directory = open_directory(temporary.path());
        assert!(validate_runtime_destination_ancestor(&directory).is_err());
    }

    #[test]
    fn ancestor_rejects_user_owned_world_writable_sticky_directory() {
        if rustix::process::geteuid().as_raw() == 0 {
            return;
        }

        let temporary = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o1777))
            .unwrap();

        let metadata = std::fs::metadata(temporary.path()).unwrap();
        assert_ne!(
            metadata.uid(),
            0,
            "this regression requires an unprivileged test user"
        );

        let directory = open_directory(temporary.path());
        assert!(
            validate_runtime_destination_ancestor(&directory).is_err(),
            "user-owned sticky directory must not bypass ancestor protection"
        );
    }

    #[test]
    fn ancestor_accepts_root_owned_sticky_tmp() {
        let metadata = std::fs::metadata("/tmp").unwrap();

        if metadata.uid() != 0 || metadata.permissions().mode() & 0o1777 != 0o1777 {
            return;
        }

        let directory = open_directory(std::path::Path::new("/tmp"));
        assert!(validate_runtime_destination_ancestor(&directory).is_ok());
    }
}

#[cfg(all(test, target_os = "linux"))]
fn copy_runtime_regular_file_at(
    source_fd: std::os::fd::OwnedFd,
    destination_directory: &std::os::fd::OwnedFd,
    name: &std::ffi::CStr,
) -> io::Result<()> {
    crate::secure_copy::copy_regular_file_at(source_fd, destination_directory, name)
}

#[cfg(all(test, target_os = "linux"))]
mod runtime_file_copy_helper_tests {
    use super::copy_runtime_regular_file_at;
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::PermissionsExt;

    fn open_directory(path: &std::path::Path) -> std::os::fd::OwnedFd {
        rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap()
    }

    #[test]
    fn runtime_file_copy_preserves_executable_mode() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        let source_path = source.path().join("tool");
        std::fs::write(&source_path, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&source_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        let file_fd = rustix::fs::openat(
            &source_fd,
            c"tool",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        copy_runtime_regular_file_at(file_fd, &destination_fd, c"tool").unwrap();

        let destination_path = destination.path().join("tool");

        assert_eq!(
            std::fs::read(&destination_path).unwrap(),
            std::fs::read(&source_path).unwrap()
        );

        assert_eq!(
            std::fs::metadata(&destination_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }

    #[test]
    fn runtime_file_copy_replaces_existing_regular_file() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        let source_path = source.path().join("config");
        let destination_path = destination.path().join("config");

        std::fs::write(&source_path, b"new configuration").unwrap();
        std::fs::write(&destination_path, b"old configuration").unwrap();

        std::fs::set_permissions(&source_path, std::fs::Permissions::from_mode(0o640)).unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        let file_fd = rustix::fs::openat(
            &source_fd,
            c"config",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        copy_runtime_regular_file_at(file_fd, &destination_fd, c"config").unwrap();

        assert_eq!(
            std::fs::read(&destination_path).unwrap(),
            b"new configuration"
        );

        assert_eq!(
            std::fs::metadata(&destination_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );

        let entries: Vec<_> = std::fs::read_dir(destination.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();

        assert_eq!(entries.len(), 1, "temporary files must not remain");
    }
}

#[cfg(target_os = "linux")]
fn copy_runtime_directory_contents_at(
    source_directory: &std::os::fd::OwnedFd,
    destination_directory: &std::os::fd::OwnedFd,
) -> io::Result<()> {
    crate::secure_copy::copy_directory_contents_at(
        source_directory,
        destination_directory,
        &open_or_create_runtime_destination_directory,
    )
}

#[cfg(all(test, target_os = "linux"))]
mod runtime_recursive_copy_tests {
    use super::{copy_runtime_directory_contents_at, inspect_runtime_source_entries};
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::PermissionsExt;

    fn open_directory(path: &std::path::Path) -> std::os::fd::OwnedFd {
        rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap()
    }

    #[test]
    fn runtime_recursive_copy_preserves_nested_files() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        let nested = source.path().join("usr/local/bin");
        std::fs::create_dir_all(&nested).unwrap();

        let script = nested.join("daia-tool");
        std::fs::write(&script, b"#!/bin/sh\\nexit 0\\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        std::fs::create_dir_all(source.path().join("etc/daia")).unwrap();
        std::fs::write(source.path().join("etc/daia/runtime.conf"), b"enabled=true").unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        copy_runtime_directory_contents_at(&source_fd, &destination_fd).unwrap();

        let copied_script = destination.path().join("usr/local/bin/daia-tool");

        assert_eq!(
            std::fs::read(&copied_script).unwrap(),
            std::fs::read(&script).unwrap()
        );

        assert_eq!(
            std::fs::metadata(&copied_script)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );

        assert_eq!(
            std::fs::read(destination.path().join("etc/daia/runtime.conf")).unwrap(),
            b"enabled=true"
        );
    }

    #[test]
    fn runtime_recursive_copy_preserves_pgvector_archive_metadata() {
        use std::os::unix::fs::MetadataExt;

        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        let image_directory = source.path().join("opt/daia/payload/images");
        std::fs::create_dir_all(&image_directory).unwrap();

        let archive = image_directory.join("pgvector.tar");
        std::fs::write(&archive, b"pgvector-fixture").unwrap();
        std::fs::set_permissions(&archive, std::fs::Permissions::from_mode(0o644)).unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        copy_runtime_directory_contents_at(&source_fd, &destination_fd).unwrap();

        let installed = destination
            .path()
            .join("opt/daia/payload/images/pgvector.tar");

        let metadata = std::fs::symlink_metadata(&installed).unwrap();

        assert!(metadata.file_type().is_file());
        assert_eq!(metadata.nlink(), 1);
        assert_eq!(metadata.mode() & 0o777, 0o644);
        assert_eq!(metadata.uid(), rustix::process::geteuid().as_raw());
        assert_eq!(std::fs::read(&installed).unwrap(), b"pgvector-fixture");
    }

    #[test]
    fn runtime_recursive_copy_pgvector_directories_are_trusted() {
        use std::os::unix::fs::MetadataExt;

        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        std::fs::create_dir_all(source.path().join("opt/daia/payload/images")).unwrap();

        std::fs::write(
            source.path().join("opt/daia/payload/images/pgvector.tar"),
            b"fixture",
        )
        .unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        copy_runtime_directory_contents_at(&source_fd, &destination_fd).unwrap();

        for relative in [
            "opt",
            "opt/daia",
            "opt/daia/payload",
            "opt/daia/payload/images",
        ] {
            let metadata = std::fs::symlink_metadata(destination.path().join(relative)).unwrap();

            assert!(metadata.file_type().is_dir());
            assert_eq!(metadata.uid(), rustix::process::geteuid().as_raw());
            assert_eq!(metadata.mode() & 0o022, 0);
        }
    }

    #[test]
    fn runtime_recursive_copy_rejects_unsafe_pgvector_directory() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        let relative = "opt/daia/payload/images";

        std::fs::create_dir_all(source.path().join(relative)).unwrap();
        std::fs::write(
            source.path().join(relative).join("pgvector.tar"),
            b"fixture",
        )
        .unwrap();

        let unsafe_directory = destination.path().join(relative);
        std::fs::create_dir_all(&unsafe_directory).unwrap();
        std::fs::set_permissions(&unsafe_directory, std::fs::Permissions::from_mode(0o777))
            .unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        let result = copy_runtime_directory_contents_at(&source_fd, &destination_fd);

        assert!(
            result.is_err(),
            "unsafe existing pgvector directory must be rejected",
        );

        assert!(
            !unsafe_directory.join("pgvector.tar").exists(),
            "archive must not be deployed into an unsafe directory",
        );
    }

    #[test]
    fn runtime_recursive_copy_rejects_nested_symlink() {
        use std::os::unix::fs::symlink;

        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();

        std::fs::create_dir_all(source.path().join("nested")).unwrap();

        let secret = outside.path().join("secret");
        std::fs::write(&secret, b"outside-data").unwrap();

        symlink(&secret, source.path().join("nested/linked")).unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        let result = copy_runtime_directory_contents_at(&source_fd, &destination_fd);

        assert!(result.is_err(), "nested source symlink must be rejected");

        assert!(
            !destination.path().join("nested/linked").exists(),
            "symlink target must not be copied"
        );

        assert_eq!(std::fs::read(&secret).unwrap(), b"outside-data");
    }

    #[test]
    fn runtime_recursive_copy_after_independent_inspection_preserves_files() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();

        std::fs::write(source.path().join("runtime.txt"), b"runtime-data").unwrap();

        let source_fd = open_directory(source.path());
        let destination_fd = open_directory(destination.path());

        let inspection_fd = rustix::fs::openat(
            &source_fd,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        inspect_runtime_source_entries(&inspection_fd).unwrap();

        copy_runtime_directory_contents_at(&source_fd, &destination_fd).unwrap();

        assert_eq!(
            std::fs::read(destination.path().join("runtime.txt")).unwrap(),
            b"runtime-data"
        );
    }
}

#[cfg(target_os = "linux")]
fn validate_production_runtime_source_mount_flags(
    flags: rustix::fs::StatVfsMountFlags,
) -> io::Result<()> {
    if !flags.contains(rustix::fs::StatVfsMountFlags::RDONLY) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "production runtime payload filesystem must be mounted read-only",
        ));
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod runtime_source_mount_tests {
    use super::validate_production_runtime_source_mount_flags;
    use rustix::fs::StatVfsMountFlags;

    #[test]
    fn production_runtime_source_requires_read_only_mount() {
        let writable = validate_production_runtime_source_mount_flags(StatVfsMountFlags::empty());
        assert_eq!(
            writable.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );

        validate_production_runtime_source_mount_flags(StatVfsMountFlags::RDONLY)
            .expect("read-only mount must be accepted");
    }
}

fn copy_directory_contents(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags};
        use std::path::Component;

        let source_directory = open_runtime_source_directory(source)?;

        if source == std::path::Path::new(RUNTIME_PAYLOAD_DIRECTORY) {
            let filesystem_status = rustix::fs::fstatvfs(&source_directory)?;
            validate_production_runtime_source_mount_flags(filesystem_status.f_flag)?;
        }

        let inspection_directory = rustix::fs::openat(
            &source_directory,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        inspect_runtime_source_entries(&inspection_directory)?;

        if !destination.is_absolute() || destination == std::path::Path::new("/") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime deployment root must be an absolute non-root path",
            ));
        }

        let mut directory = rustix::fs::open(
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;

        validate_runtime_destination_ancestor(&directory)?;

        for component in destination.components() {
            let Component::Normal(name) = component else {
                if component == Component::RootDir {
                    continue;
                }

                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid runtime deployment root component",
                ));
            };

            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

            directory = match rustix::fs::openat(&directory, name, flags, Mode::empty()) {
                Ok(next) => next,
                Err(rustix::io::Errno::NOENT) => {
                    match rustix::fs::mkdirat(&directory, name, Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                        Err(error) => return Err(error.into()),
                    }

                    rustix::fs::openat(&directory, name, flags, Mode::empty())?
                }
                Err(error) => return Err(error.into()),
            };

            validate_runtime_destination_ancestor(&directory)?;
        }

        validate_runtime_destination_directory(&directory)?;
        return copy_runtime_directory_contents_at(&source_directory, &directory);
    }

    #[cfg(not(target_os = "linux"))]
    {
        match std::fs::symlink_metadata(destination) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "runtime deployment root is a symbolic link",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        std::fs::create_dir_all(destination)?;

        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            let source_path = entry.path();
            let destination_path = destination.join(entry.file_name());

            let metadata = std::fs::symlink_metadata(&source_path)?;

            match std::fs::symlink_metadata(&destination_path) {
                Ok(destination_metadata) if destination_metadata.file_type().is_symlink() => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "runtime destination contains a symbolic link: {}",
                            destination_path.display()
                        ),
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }

            if metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "runtime payload contains a symbolic link: {}",
                        source_path.display()
                    ),
                ));
            }

            if metadata.is_dir() {
                copy_directory_contents(&source_path, &destination_path)?;
            } else if metadata.is_file() {
                std::fs::copy(&source_path, &destination_path)?;
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "runtime payload contains an unsupported file type: {}",
                        source_path.display()
                    ),
                ));
            }
        }

        Ok(())
    }
}

/// Executes installation operations against the host system.
pub trait InstallationCommandRunner {
    fn status(&mut self, command: &mut Command) -> io::Result<()>;

    fn status_with_input(&mut self, command: &mut Command, input: &[u8]) -> io::Result<()>;

    fn output(&mut self, command: &mut Command) -> io::Result<Vec<u8>>;
}
/// Writes files into the installed system.
pub trait InstallationFileWriter {
    fn write_timezone(&mut self, _root: &std::path::Path, _zone: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "timezone writer unavailable"))
    }

    fn write(&mut self, path: &std::path::Path, contents: &[u8]) -> io::Result<()>;

    /// Reads the installed system's hosts file without following symlinks.
    fn read_hosts(&mut self, _root: &std::path::Path) -> io::Result<Option<String>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "secure hosts reading is not implemented",
        ))
    }

    fn write_localization(
        &mut self,
        _root: &std::path::Path,
        _relative_path: &std::path::Path,
        _contents: &[u8],
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "secure localization writes are not implemented",
        ))
    }
}

/// Writes installed-system files through the host filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemInstallationFileWriter;

impl InstallationFileWriter for SystemInstallationFileWriter {
    fn write_timezone(&mut self, root: &std::path::Path, zone: &str) -> io::Result<()> {
        use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, ResolveFlags};
        use std::io::Read;
        use std::path::{Component, Path};

        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid timezone target");
        if !root.is_absolute() || root == Path::new("/")
            || root.components().any(|c| matches!(c, Component::ParentDir))
            || zone.is_empty() || zone.len() > 255
            || zone.split('/').any(|p| p.is_empty() || p.starts_with('-')
                || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+-".contains(&b)))
        {
            return Err(invalid());
        }

        let dir = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
        let strict = ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH;
        let base = fs::openat2(fs::CWD, root, dir, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
        let etc = fs::openat2(&base, "etc", dir, Mode::empty(), strict)?;
        let db = fs::openat2(&base, "usr/share/zoneinfo", dir, Mode::empty(), strict)?;
        let fd = fs::openat2(
            &db, zone, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
        )?;
        let mut file = std::fs::File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut magic = [0; 4];
        file.read_exact(&mut magic)?;
        if &magic != b"TZif" {
            return Err(invalid());
        }
        match fs::statat(&etc, "localtime", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => {
                let kind = FileType::from_raw_mode(st.st_mode);
                if !kind.is_symlink() && !kind.is_file() {
                    return Err(invalid());
                }
            }
            Err(rustix::io::Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
        }
        let tmp = format!(".daia-zone-{}", std::process::id());
        let dest = format!("../usr/share/zoneinfo/{zone}");
        fs::symlinkat(dest.as_str(), &etc, tmp.as_str())?;
        if let Err(e) = fs::renameat(&etc, tmp.as_str(), &etc, "localtime") {
            let _ = fs::unlinkat(&etc, tmp.as_str(), AtFlags::empty());
            return Err(e.into());
        }
        Ok(())
    }

    fn write(&mut self, path: &std::path::Path, contents: &[u8]) -> io::Result<()> {
        std::fs::write(path, contents)
    }

    fn read_hosts(&mut self, root: &std::path::Path) -> io::Result<Option<String>> {
        use rustix::fs::{Mode, OFlags, ResolveFlags};
        use std::io::Read;

        if !root.is_absolute()
            || root == std::path::Path::new("/")
            || root
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid hosts target root",
            ));
        }

        let root_fd = rustix::fs::open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;

        let hosts_fd = match rustix::fs::openat2(
            &root_fd,
            "etc/hosts",
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        let metadata = rustix::fs::fstat(&hosts_fd)?;
        if !rustix::fs::FileType::from_raw_mode(metadata.st_mode).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "hosts destination is not a regular file",
            ));
        }

        let mut contents = String::new();
        std::fs::File::from(hosts_fd)
            .take(1024 * 1024 + 1)
            .read_to_string(&mut contents)?;

        if contents.len() > 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "hosts file exceeds the supported size",
            ));
        }

        Ok(Some(contents))
    }

    fn write_localization(
        &mut self,
        root: &std::path::Path,
        relative_path: &std::path::Path,
        contents: &[u8],
    ) -> io::Result<()> {
        use rustix::fs::{AtFlags, FileType, Mode, OFlags, ResolveFlags};
        use std::io::Write;

        if !root.is_absolute()
            || root == std::path::Path::new("/")
            || root
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            || !matches!(
                relative_path.to_str(),
                Some("etc/locale.conf" | "etc/default/keyboard" | "etc/hostname" | "etc/hosts")
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid secure localization destination",
            ));
        }

        let root_fd = rustix::fs::open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;

        let parent_directory = match relative_path.to_str() {
            Some("etc/hostname" | "etc/hosts" | "etc/locale.conf") => "etc",
            _ => "etc/default",
        };

        let parent_fd = rustix::fs::openat2(
            &root_fd,
            parent_directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        )?;

        let filename = relative_path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "missing localization filename")
        })?;

        let check_existing = || -> io::Result<()> {
            match rustix::fs::statat(&parent_fd, filename, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata) => {
                    if !FileType::from_raw_mode(metadata.st_mode).is_file() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "localization destination is not a regular file",
                        ));
                    }
                }
                Err(rustix::io::Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
            Ok(())
        };

        check_existing()?;

        let (temporary_name, temporary_fd) = {
            let mut created = None;

            for _ in 0..16 {
                let mut random = [0_u8; 16];
                let filled = rustix::rand::getrandom(
                    &mut random[..],
                    rustix::rand::GetRandomFlags::empty(),
                )?;

                if filled != random.len() {
                    return Err(io::Error::other("incomplete temporary-name randomness"));
                }

                let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();

                let name = format!(".daia-localization-{suffix}");

                match rustix::fs::openat(
                    &parent_fd,
                    name.as_str(),
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o644),
                ) {
                    Ok(fd) => {
                        created = Some((name, fd));
                        break;
                    }
                    Err(rustix::io::Errno::EXIST) => continue,
                    Err(error) => return Err(error.into()),
                }
            }

            created.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "unable to allocate unique localization temporary file",
                )
            })?
        };

        let result = (|| -> io::Result<()> {
            let mut file = std::fs::File::from(temporary_fd);
            file.write_all(contents)?;
            file.sync_all()?;

            // The installer must exclusively control the target directory.
            // The final type check rejects existing symlinks and special files,
            // but a concurrent privileged writer could replace the destination
            // between this check and renameat. renameat does not follow a
            // destination symlink; it replaces the directory entry instead.
            check_existing()?;

            rustix::fs::renameat(&parent_fd, temporary_name.as_str(), &parent_fd, filename)?;

            Ok(())
        })();

        if result.is_err() {
            let _ = rustix::fs::unlinkat(&parent_fd, temporary_name.as_str(), AtFlags::empty());
        }

        result
    }
}
/// Runs installation commands as operating-system processes.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessInstallationCommandRunner;

impl InstallationCommandRunner for ProcessInstallationCommandRunner {
    fn status(&mut self, command: &mut Command) -> io::Result<()> {
        command.stdin(Stdio::null());
        let status = command.status()?;

        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "installation command exited unsuccessfully: {status}"
            )))
        }
    }

    fn status_with_input(&mut self, command: &mut Command, input: &[u8]) -> io::Result<()> {
        command.stdin(Stdio::piped());

        let mut child = command.spawn()?;

        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("installation command stdin is unavailable"))?
            .write_all(input)?;

        let status = child.wait()?;

        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "installation command exited unsuccessfully: {status}"
            )))
        }
    }

    fn output(&mut self, command: &mut Command) -> io::Result<Vec<u8>> {
        let output = command.output()?;

        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(io::Error::other(format!(
                "installation command exited unsuccessfully: {}",
                output.status
            )))
        }
    }
}

/// Confirms that a destructive operation still targets the selected disk.
///
/// This validation must be repeated immediately before each destructive
/// operation. It does not eliminate device changes between inspection and
/// command execution.
fn validate_destructive_storage(
    storage_id: &DiscoveredStorageId,
    device_path: &std::path::Path,
    discovered: &[model::DiscoveredStorage],
) -> io::Result<()> {
    let identity = storage_id.as_str();

    // WWN and serial identities are persistent when supplied by hardware.
    // Path identities are session-local fallbacks for disks without either.
    // Every destructive operation must rediscover and revalidate its target.
    let recognized_identity = ["wwn:", "serial:", "path:"].iter().any(|prefix| {
        identity
            .strip_prefix(prefix)
            .is_some_and(|value| !value.trim().is_empty())
    });

    if !recognized_identity {
        return Err(io::Error::other(
            "destructive installation requires a recognized disk identity",
        ));
    }

    if let Some(identity_path) = identity.strip_prefix("path:") {
        if std::path::Path::new(identity_path) != device_path {
            return Err(io::Error::other(
                "selected disk identity does not match its device path",
            ));
        }
    }

    let mut matching = discovered
        .iter()
        .filter(|storage| storage.id() == storage_id);

    let selected = matching
        .next()
        .ok_or_else(|| io::Error::other("selected disk is no longer discoverable"))?;

    if matching.next().is_some() {
        return Err(io::Error::other(
            "selected disk identity matches multiple devices",
        ));
    }

    if selected.device_path() != device_path {
        return Err(io::Error::other("selected disk device path changed"));
    }

    if selected.kind() == model::StorageKind::System {
        return Err(io::Error::other(
            "refusing destructive installation on the system disk",
        ));
    }

    Ok(())
}

#[cfg(test)]
struct TestInstallationStorageInspector;

#[cfg(test)]
impl StorageInspector for TestInstallationStorageInspector {
    fn inspect(&self) -> Result<Vec<DiscoveredStorage>, inspector::StorageInspectError> {
        Ok(vec![
            DiscoveredStorage::new("serial:usb-disk", model::StorageKind::Removable, "/dev/sdb"),
            DiscoveredStorage::new(
                "serial:test-disk",
                model::StorageKind::Secondary,
                "/dev/sdb",
            ),
        ])
    }
}

#[cfg(test)]
#[test]
fn destructive_storage_validation_rejects_unsafe_targets() {
    use model::StorageKind;

    let id = DiscoveredStorageId::new("serial:test-disk");
    let path = std::path::Path::new("/dev/sdb");

    let safe = DiscoveredStorage::new("serial:test-disk", StorageKind::Secondary, "/dev/sdb");

    assert!(validate_destructive_storage(&id, path, &[safe.clone()]).is_ok());

    // Virtual disks may not expose WWN or serial numbers.
    let virtual_disk = DiscoveredStorage::new("path:/dev/vda", StorageKind::Secondary, "/dev/vda");
    assert!(
        validate_destructive_storage(
            virtual_disk.id(),
            std::path::Path::new("/dev/vda"),
            &[virtual_disk.clone()],
        )
        .is_ok()
    );

    // A session-local identity must still reject a protected system disk.
    let protected_virtual_disk =
        DiscoveredStorage::new("path:/dev/vda", StorageKind::System, "/dev/vda");
    assert!(
        validate_destructive_storage(
            protected_virtual_disk.id(),
            std::path::Path::new("/dev/vda"),
            &[protected_virtual_disk.clone()],
        )
        .is_err()
    );

    let cases = [
        (
            "missing disk",
            id.clone(),
            Vec::new(),
            "no longer discoverable",
        ),
        (
            "duplicate identity",
            id.clone(),
            vec![safe.clone(), safe.clone()],
            "multiple devices",
        ),
        (
            "changed path",
            id.clone(),
            vec![DiscoveredStorage::new(
                "serial:test-disk",
                StorageKind::Secondary,
                "/dev/sdc",
            )],
            "device path changed",
        ),
        (
            "system disk",
            id.clone(),
            vec![DiscoveredStorage::new(
                "serial:test-disk",
                StorageKind::System,
                "/dev/sdb",
            )],
            "system disk",
        ),
        (
            "unrecognized identity",
            DiscoveredStorageId::new("unknown:disk"),
            vec![DiscoveredStorage::new(
                "unknown:disk",
                StorageKind::Secondary,
                "/dev/sdb",
            )],
            "recognized disk identity",
        ),
        (
            "empty identity",
            DiscoveredStorageId::new("serial:"),
            vec![DiscoveredStorage::new(
                "serial:",
                StorageKind::Secondary,
                "/dev/sdb",
            )],
            "recognized disk identity",
        ),
        (
            "path identity mismatch",
            DiscoveredStorageId::new("path:/dev/sdc"),
            vec![DiscoveredStorage::new(
                "path:/dev/sdc",
                StorageKind::Secondary,
                "/dev/sdb",
            )],
            "identity does not match",
        ),
    ];

    for (name, selected_id, discovered, expected_message) in cases {
        let error = validate_destructive_storage(&selected_id, path, &discovered).expect_err(name);

        assert!(
            error.to_string().contains(expected_message),
            "{name}: unexpected error: {error}"
        );
    }
}

/// Render the appliance firewall without changing the running host.
fn prepare_host_firewall(root: &std::path::Path, ssh: bool) -> io::Result<()> {
    use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};
    use std::io::{Read, Write};
    use std::path::{Component, Path};

    if !root.is_absolute()
        || root == Path::new("/")
        || root.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(io::Error::other("invalid firewall target root"));
    }

    let template = include_str!("daia-host.nft");
    let marker = "# DAIA_SSH_POLICY";

    if template.matches(marker).count() != 1
        || template.contains("tcp dport 22 ")
        || template.contains("flush ruleset")
        || !template.contains("policy drop;")
    {
        return Err(io::Error::other("invalid host firewall template"));
    }

    let policy = template.replace(
        marker,
        if ssh {
            "add rule inet daia_host input tcp dport 22 accept"
        } else {
            "# SSH disabled"
        },
    );

    let root_fd = rustix::fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;

    let etc_fd = rustix::fs::openat2(
        &root_fd,
        "etc",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
    )?;

    let name = "daia-host.nft";

    match rustix::fs::openat(
        &etc_fd,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL
            | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    ) {
        Ok(fd) => {
            let mut file = std::fs::File::from(fd);
            file.write_all(policy.as_bytes())?;
            file.sync_all()?;
        }
        Err(rustix::io::Errno::EXIST) => {
            let fd = rustix::fs::openat(
                &etc_fd,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?;

            let metadata = rustix::fs::fstat(&fd)?;

            if !FileType::from_raw_mode(metadata.st_mode).is_file()
                || metadata.st_nlink != 1
            {
                return Err(io::Error::other("unsafe firewall destination"));
            }

            let mut existing = Vec::new();
            std::fs::File::from(fd)
                .take(policy.len() as u64 + 1)
                .read_to_end(&mut existing)?;

            if existing != policy.as_bytes() {
                return Err(io::Error::other("unexpected existing firewall policy"));
            }
        }
        Err(error) => return Err(error.into()),
    }

    Ok(())
}

/// Mask both activation paths and remove image-time host identities.
pub(crate) fn prepare_ssh_defaults(root: &std::path::Path, image: bool) -> io::Result<()> {
    prepare_ssh_defaults_with(
        root,
        image,
        |target, link| std::os::unix::fs::symlink(target, link),
        |path| std::fs::remove_file(path),
    )
}

pub(crate) fn prepare_ssh_defaults_with(
    root: &std::path::Path,
    image: bool,
    create_mask: impl Fn(&std::path::Path, &std::path::Path) -> io::Result<()>,
    remove_identity: impl Fn(&std::path::Path) -> io::Result<()>,
) -> io::Result<()> {
    use std::fs;
    use std::path::{Component, Path};
    if !root.is_absolute() || root == Path::new("/")
        || root.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(io::Error::other("invalid SSH image root"));
    }
    for name in ["", "etc", "etc/systemd", "etc/systemd/system", "etc/ssh"] {
        match fs::symlink_metadata(if name.is_empty() { root.to_owned() } else { root.join(name) }) {
            Ok(m) if m.is_dir() => {}
            Err(e) if name == "etc/ssh" && e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(io::Error::other("unsafe SSH image directory")),
        }
    }
    for unit in ["ssh.socket", "ssh.service"] {
        let dest = root.join("etc/systemd/system").join(unit);
        match create_mask(Path::new("/dev/null"), &dest) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read_link(&dest)? != Path::new("/dev/null") {
                    return Err(io::Error::other("unexpected SSH unit override"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    let ssh = root.join("etc/ssh");
    if ssh.try_exists()? {
        for entry in fs::read_dir(ssh)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("ssh_host_") &&
                (name.ends_with("_key") || name.ends_with("_key.pub")) {
                if !image {
                    return Err(io::Error::other("unexpected preinstalled SSH identity"));
                }
                remove_identity(&entry.path())?;
            }
        }
    }
    Ok(())
}

pub struct SystemInstallationOperationExecutor<
    R,
    W = SystemInstallationFileWriter,
    S = LinuxStorageInspector,
> {
    storage_inspector: S,
    runner: R,
    file_writer: W,
    target_root: PathBuf,
    runtime_payload_directory: PathBuf,
    imported_content: Vec<model::ImportedContentItem>,
    root_password: String,
    ssh_enabled: bool,
    administrator_password: String,
}

#[cfg(test)]
impl<R>
    SystemInstallationOperationExecutor<
        R,
        SystemInstallationFileWriter,
        TestInstallationStorageInspector,
    >
where
    R: InstallationCommandRunner,
{
    fn with_dependencies(runner: R) -> Self {
        Self {
            runner,
            storage_inspector: TestInstallationStorageInspector,
            file_writer: SystemInstallationFileWriter,
            target_root: PathBuf::from("/target"),
            runtime_payload_directory: PathBuf::from(RUNTIME_PAYLOAD_DIRECTORY),
            imported_content: Vec::new(),
            root_password: String::new(),
            ssh_enabled: false,
            administrator_password: String::new(),
        }
    }
    fn with_target_root(mut self, target_root: PathBuf) -> Self {
        self.target_root = target_root;
        self
    }

    fn with_runtime_payload_directory(mut self, runtime_payload_directory: PathBuf) -> Self {
        self.runtime_payload_directory = runtime_payload_directory;
        self
    }

    fn with_root_password(mut self, root_password: impl Into<String>) -> Self {
        self.root_password = root_password.into();
        self
    }

    fn with_administrator_password(mut self, administrator_password: impl Into<String>) -> Self {
        self.administrator_password = administrator_password.into();
        self
    }
}

impl<R, W, S> SystemInstallationOperationExecutor<R, W, S> {
    pub fn set_ssh_enabled(&mut self, enabled: bool) {
        self.ssh_enabled = enabled;
    }

    /// Returns content realized during successful installation operations.
    #[must_use]
    pub fn imported_content(&self) -> &[model::ImportedContentItem] {
        &self.imported_content
    }
}

#[cfg(test)]
impl<R, W> SystemInstallationOperationExecutor<R, W, TestInstallationStorageInspector>
where
    R: InstallationCommandRunner,
    W: InstallationFileWriter,
{
    fn with_all_dependencies(runner: R, file_writer: W) -> Self {
        Self {
            runner,
            storage_inspector: TestInstallationStorageInspector,
            file_writer,
            target_root: PathBuf::from("/target"),
            runtime_payload_directory: PathBuf::from(RUNTIME_PAYLOAD_DIRECTORY),
            imported_content: Vec::new(),
            root_password: String::new(),
            ssh_enabled: false,
            administrator_password: String::new(),
        }
    }
}

impl
    SystemInstallationOperationExecutor<
        ProcessInstallationCommandRunner,
        SystemInstallationFileWriter,
    >
{
    /// Creates a production installation executor.
    #[must_use]
    pub fn new(root_password: String, administrator_password: String) -> Self {
        Self {
            runner: ProcessInstallationCommandRunner,
            storage_inspector: LinuxStorageInspector::new(),
            file_writer: SystemInstallationFileWriter,
            target_root: PathBuf::from("/target"),
            runtime_payload_directory: PathBuf::from(RUNTIME_PAYLOAD_DIRECTORY),
            imported_content: Vec::new(),
            root_password,
            ssh_enabled: false,
            administrator_password,
        }
    }
}

impl<R, W, S> SystemInstallationOperationExecutor<R, W, S>
where
    S: StorageInspector,
{
    fn validate_disk(
        &self,
        storage_id: &DiscoveredStorageId,
        device_path: &std::path::Path,
    ) -> io::Result<()> {
        let discovered = self
            .storage_inspector
            .inspect()
            .map_err(|error| io::Error::other(error.to_string()))?;

        validate_destructive_storage(storage_id, device_path, &discovered)
    }
}

impl<R, W, S> InstallationOperationExecutor for SystemInstallationOperationExecutor<R, W, S>
where
    R: InstallationCommandRunner,
    W: InstallationFileWriter,
    S: StorageInspector,
{
    type Error = io::Error;

    fn execute_operation(&mut self, operation: &InstallationOperation) -> Result<(), Self::Error> {
        match operation {
            InstallationOperation::PrepareDisk {
                storage_id,
                device_path,
            } => {
                self.validate_disk(storage_id, device_path)?;
                let mut command = Command::new("wipefs");

                command.arg("--all").arg(device_path);

                self.runner.status(&mut command)
            }
            InstallationOperation::PartitionDisk {
                storage_id,
                device_path,
                partitions,
            } => {
                self.validate_disk(storage_id, device_path)?;

                let root_partition = partitions
                    .iter()
                    .find(|partition| partition.role() == InstallationPartitionRole::Root)
                    .ok_or_else(|| io::Error::other("root partition is missing"))?;

                let efi_partition = partitions
                    .iter()
                    .find(|partition| partition.role() == InstallationPartitionRole::EfiSystem);

                let bios_partition = partitions
                    .iter()
                    .find(|partition| partition.role() == InstallationPartitionRole::BiosBoot);

                if efi_partition.is_some() == bios_partition.is_some() {
                    return Err(io::Error::other(
                        "installation requires exactly one firmware boot partition",
                    ));
                }

                if partitions.len() != 2
                    || partitions[1].role() != InstallationPartitionRole::Root
                    || root_partition.filesystem() != "ext4"
                    || root_partition.size_mib().is_some()
                {
                    return Err(io::Error::other(
                        "unsupported installation partition layout",
                    ));
                }

                let mut command = Command::new("parted");

                command
                    .arg("--script")
                    .arg(device_path)
                    .arg("mklabel")
                    .arg("gpt");

                match (efi_partition, bios_partition) {
                    (Some(efi), None) => {
                        if partitions[0].role() != InstallationPartitionRole::EfiSystem {
                            return Err(io::Error::other(
                                "EFI partition must precede root partition",
                            ));
                        }

                        let size = efi
                            .size_mib()
                            .ok_or_else(|| io::Error::other("EFI partition size is missing"))?;

                        if size == 0 {
                            return Err(io::Error::other(
                                "EFI partition size must be greater than zero",
                            ));
                        }

                        command
                            .arg("mkpart")
                            .arg("ESP")
                            .arg(efi.filesystem())
                            .arg("1MiB")
                            .arg(format!("{}MiB", size + 1))
                            .arg("mkpart")
                            .arg("primary")
                            .arg(root_partition.filesystem())
                            .arg(format!("{}MiB", size + 1))
                            .arg("100%")
                            .arg("set")
                            .arg("1")
                            .arg("esp")
                            .arg("on");
                    }
                    (None, Some(bios)) => {
                        if partitions[0].role() != InstallationPartitionRole::BiosBoot
                            || bios.filesystem() != "none"
                            || bios.size_mib() != Some(2)
                        {
                            return Err(io::Error::other("unsupported BIOS boot partition layout"));
                        }

                        command
                            .arg("mkpart")
                            .arg("primary")
                            .arg("1MiB")
                            .arg("3MiB")
                            .arg("set")
                            .arg("1")
                            .arg("bios_grub")
                            .arg("on")
                            .arg("mkpart")
                            .arg("primary")
                            .arg(root_partition.filesystem())
                            .arg("3MiB")
                            .arg("100%");
                    }
                    _ => unreachable!("firmware partition exclusivity validated"),
                }

                self.runner.status(&mut command)
            }

            InstallationOperation::CreateFilesystems {
                device_path,
                partitions,
            } => {
                let efi_partition = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::EfiSystem);

                let bios_partition = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::BiosBoot);

                if efi_partition.is_some() == bios_partition.is_some() {
                    return Err(io::Error::other(
                        "installation requires exactly one firmware boot partition",
                    ));
                }

                let root_partition = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::Root)
                    .ok_or_else(|| io::Error::other("root partition is missing"))?;

                let root_filesystem = partitions[root_partition].filesystem();

                if root_filesystem != "ext4" {
                    return Err(io::Error::other(format!(
                        "unsupported root filesystem: {root_filesystem}"
                    )));
                }

                if let Some(efi_partition) = efi_partition {
                    let partition = &partitions[efi_partition];

                    if partition.filesystem() != "fat32" {
                        return Err(io::Error::other(format!(
                            "unsupported EFI filesystem: {}",
                            partition.filesystem()
                        )));
                    }

                    let partition_path = partition_device_path(device_path, efi_partition + 1);

                    let mut command = Command::new("mkfs.fat");

                    command.arg("-F").arg("32").arg(partition_path);

                    self.runner.status(&mut command)?;
                }

                let root_partition_path = partition_device_path(device_path, root_partition + 1);

                let mut command = Command::new("mkfs.ext4");

                command.arg("-F").arg(root_partition_path);

                self.runner.status(&mut command)?;

                Ok(())
            }
            InstallationOperation::MountFilesystems {
                device_path,
                partitions,
                mounts,
            } => {
                let root_mount = mounts
                    .iter()
                    .find(|mount| mount.role() == InstallationPartitionRole::Root)
                    .ok_or_else(|| io::Error::other("root mount is missing"))?;

                let root_partition_number = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::Root)
                    .map(|index| index + 1)
                    .ok_or_else(|| io::Error::other("root partition is missing"))?;

                let efi_partition_number = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::EfiSystem)
                    .map(|index| index + 1);

                let bios_partition_number = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::BiosBoot)
                    .map(|index| index + 1);

                if efi_partition_number.is_some() == bios_partition_number.is_some() {
                    return Err(io::Error::other(
                        "installation requires exactly one firmware boot partition",
                    ));
                }

                let efi_mount = mounts
                    .iter()
                    .find(|mount| mount.role() == InstallationPartitionRole::EfiSystem);

                if efi_partition_number.is_some() && efi_mount.is_none() {
                    return Err(io::Error::other("EFI mount is missing"));
                }

                if bios_partition_number.is_some() && efi_mount.is_some() {
                    return Err(io::Error::other(
                        "BIOS installation must not include an EFI mount",
                    ));
                }

                let root_partition_path = partition_device_path(device_path, root_partition_number);

                let mut command = Command::new("mkdir");

                command.arg("-p").arg(root_mount.mount_point());

                self.runner.status(&mut command)?;

                let mut command = Command::new("mount");

                command
                    .arg(root_partition_path)
                    .arg(root_mount.mount_point());

                self.runner.status(&mut command)?;

                if let (Some(efi_partition_number), Some(efi_mount)) =
                    (efi_partition_number, efi_mount)
                {
                    let efi_partition_path =
                        partition_device_path(device_path, efi_partition_number);

                    let mut command = Command::new("mkdir");

                    command.arg("-p").arg(efi_mount.mount_point());

                    self.runner.status(&mut command)?;

                    let mut command = Command::new("mount");

                    command.arg(efi_partition_path).arg(efi_mount.mount_point());

                    self.runner.status(&mut command)?;
                }

                Ok(())
            }
            InstallationOperation::InstallSystemImage { root, image } => {
                let mut command = Command::new("unsquashfs");

                command.arg("-f").arg("-d").arg(root).arg(image);

                self.runner.status(&mut command)
            }
            InstallationOperation::NormalizeInstalledSystem { root } => {
                let root_argument = format!("--root={}", root.display());

                let mut command = Command::new("systemctl");
                command
                    .arg(&root_argument)
                    .arg("disable")
                    .arg("daia-installer.service");
                self.runner.status(&mut command)?;

                let installer_service = root.join("etc/systemd/system/daia-installer.service");

                match std::fs::symlink_metadata(&installer_service) {
                    Ok(_) => std::fs::remove_file(&installer_service)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }

                // The Live USB permits automatic login for its temporary
                // account. Never carry that configuration into an installation.
                let live_autologin = root.join("etc/sddm.conf.d/90-daia-live-autologin.conf");

                match std::fs::symlink_metadata(&live_autologin) {
                    Ok(metadata)
                        if metadata.file_type().is_file() || metadata.file_type().is_symlink() =>
                    {
                        std::fs::remove_file(&live_autologin)?;
                    }
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Live SDDM autologin path is not a regular file or symlink",
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }

                // Recovery provides a privileged console only on the Live USB.
                // Neither recovery unit may survive into the installed system.
                for unit in ["daia-recovery.target", "daia-recovery.service"] {
                    let path = root.join("etc/systemd/system").join(unit);

                    match std::fs::symlink_metadata(&path) {
                        Ok(metadata)
                            if metadata.file_type().is_file()
                                || metadata.file_type().is_symlink() =>
                        {
                            std::fs::remove_file(&path)?;
                        }
                        Ok(_) => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "Live recovery unit path is not a regular file or symlink",
                            ));
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }

                let mut command = Command::new("systemctl");
                command
                    .arg(&root_argument)
                    .arg("set-default")
                    .arg("graphical.target");
                self.runner.status(&mut command)?;

                let mut command = Command::new("systemctl");
                command
                    .arg(&root_argument)
                    .arg("enable")
                    .arg("getty@tty1.service");
                self.runner.status(&mut command)
            }
            InstallationOperation::CreateAdministrator { root, user } => {
                let mut command = Command::new("chroot");

                command
                    .arg(root)
                    .arg("useradd")
                    .arg("--create-home")
                    .arg("--user-group")
                    .arg("--groups")
                    .arg("sudo")
                    .arg("--shell")
                    .arg("/bin/bash")
                    .arg("--comment")
                    .arg(user.display_name())
                    .arg(user.username());

                self.runner.status(&mut command)?;

                let mut password_command = Command::new("chroot");

                password_command.arg(root).arg("chpasswd");

                let password_input = format!(
                    "root:{}\n{}:{}\n",
                    self.root_password,
                    user.username(),
                    self.administrator_password
                );

                self.runner
                    .status_with_input(&mut password_command, password_input.as_bytes())?;

                Ok(())
            }
            InstallationOperation::ConfigureFstab {
                device_path,
                partitions,
                mounts,
            } => {
                let root_partition_number = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::Root)
                    .map(|index| index + 1)
                    .ok_or_else(|| io::Error::other("root partition is missing"))?;

                let efi_partition_number = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::EfiSystem)
                    .map(|index| index + 1);

                let bios_partition_number = partitions
                    .iter()
                    .position(|partition| partition.role() == InstallationPartitionRole::BiosBoot)
                    .map(|index| index + 1);

                if efi_partition_number.is_some() == bios_partition_number.is_some() {
                    return Err(io::Error::other(
                        "installation requires exactly one firmware boot partition",
                    ));
                }

                let root_partition_path = partition_device_path(device_path, root_partition_number);

                let root_uuid = filesystem_uuid(&mut self.runner, &root_partition_path)?;

                let efi_uuid = match efi_partition_number {
                    Some(efi_partition_number) => {
                        let efi_partition_path =
                            partition_device_path(device_path, efi_partition_number);

                        Some(filesystem_uuid(&mut self.runner, &efi_partition_path)?)
                    }
                    None => None,
                };

                let fstab = installation_fstab(&root_uuid, efi_uuid.as_deref(), mounts)?;

                self.file_writer
                    .write(std::path::Path::new("/target/etc/fstab"), fstab.as_bytes())
            }
            InstallationOperation::ConfigureApplianceIdentity { root, identity } => {
                let valid_label = |label: &str| {
                    !label.is_empty()
                        && label.len() <= 63
                        && label
                            .as_bytes()
                            .first()
                            .is_some_and(u8::is_ascii_alphanumeric)
                        && label
                            .as_bytes()
                            .last()
                            .is_some_and(u8::is_ascii_alphanumeric)
                        && label
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                };

                let hostname = identity.hostname();
                let domain = identity.domain_name();

                if !valid_label(hostname)
                    || domain.is_empty()
                    || domain.len() > 253
                    || !domain.split('.').all(valid_label)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid appliance hostname or domain",
                    ));
                }

                if root != &self.target_root
                    || !root.is_absolute()
                    || root == std::path::Path::new("/")
                    || root
                        .components()
                        .any(|component| matches!(component, std::path::Component::ParentDir))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid appliance identity target root",
                    ));
                }

                let existing = self.file_writer.read_hosts(root)?.unwrap_or_else(|| {
                    "127.0.0.1 localhost\n::1 localhost ip6-localhost ip6-loopback\n".to_owned()
                });

                let fqdn = identity.fqdn();
                let mut hosts = String::new();

                for line in existing.lines() {
                    if line.split_whitespace().next() == Some("127.0.1.1") {
                        continue;
                    }
                    hosts.push_str(line);
                    hosts.push('\n');
                }

                hosts.push_str(&format!("127.0.1.1 {fqdn} {hostname}\n"));

                self.file_writer.write_localization(
                    root,
                    std::path::Path::new("etc/hostname"),
                    format!("{hostname}\n").as_bytes(),
                )?;

                self.file_writer.write_localization(
                    root,
                    std::path::Path::new("etc/hosts"),
                    hosts.as_bytes(),
                )
            }
            InstallationOperation::ConfigureLocalization { root, localization } => {
                let valid_identifier = |value: &str| {
                    !value.is_empty()
                        && value.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                        })
                };

                if !valid_identifier(localization.language())
                    || !valid_identifier(localization.country())
                    || !valid_identifier(localization.locale())
                    || !valid_identifier(localization.keyboard_layout())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid localization identifier",
                    ));
                }

                if root != &self.target_root
                    || !root.is_absolute()
                    || root == std::path::Path::new("/")
                    || root
                        .components()
                        .any(|component| matches!(component, std::path::Component::ParentDir))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid localization target root",
                    ));
                }

                for candidate in [
                    root.clone(),
                    root.join("etc"),
                    root.join("etc/default"),
                    root.join("etc/default/locale"),
                    root.join("etc/locale.conf"),
                    root.join("etc/default/keyboard"),
                ] {
                    match std::fs::symlink_metadata(&candidate) {
                        Ok(metadata) if metadata.file_type().is_symlink() => {
                            if candidate == root.join("etc/default/locale")
                                && std::fs::read_link(&candidate)?.as_os_str()
                                    == std::ffi::OsStr::new("../locale.conf")
                            {
                                continue;
                            }
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "localization path contains a symlink: {}",
                                    candidate.display()
                                ),
                            ));
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }

                let locale = format!("LANG={}\n", localization.locale());
                if let Some(zone) = localization.timezone() {
                    self.file_writer.write_timezone(root, zone)?;
                }
                let keyboard = format!("XKBLAYOUT=\"{}\"\n", localization.keyboard_layout());

                self.file_writer.write_localization(
                    root,
                    std::path::Path::new("etc/locale.conf"),
                    locale.as_bytes(),
                )?;
                self.file_writer.write_localization(
                    root,
                    std::path::Path::new("etc/default/keyboard"),
                    keyboard.as_bytes(),
                )
            }
            InstallationOperation::ImportContent { content } => {
                let mut executor = SystemContentImportOperationExecutor::new(
                    SystemContentImportFileSystem::with_root(&self.target_root),
                );

                let imported_content = content.execute(&mut executor)?;
                self.imported_content.extend(imported_content);

                Ok(())
            }
            InstallationOperation::PersistApplianceState {
                root,
                profile_name,
                model_realization_intents,
            } => {
                let mut appliance_state = state::ApplianceState::new(profile_name);
                appliance_state.apply_content_imports(
                    self.imported_content.iter().cloned(),
                    model_realization_intents,
                );

                appliance_state.write_to_root(root)
            }
            InstallationOperation::DeployRuntime { root } => {
                copy_directory_contents(&self.runtime_payload_directory, root)
            }
            InstallationOperation::EnableFirstBoot { root } => {
                if root == &self.target_root {
                    prepare_ssh_defaults(root, false)?;
                    prepare_host_firewall(root, self.ssh_enabled)?;
                    self.runner.status(
                        Command::new("systemctl")
                            .arg(format!("--root={}", root.display()))
                            .arg("enable")
                            .arg("daia-firewall.service"),
                    )?;
                    if self.ssh_enabled {
                        self.runner.status(Command::new("ssh-keygen").arg("-A").arg("-f").arg(root))?;
                        for action in ["unmask", "enable"] {
                            self.runner.status(Command::new("systemctl")
                                .arg(format!("--root={}", root.display()))
                                .arg(action).arg("ssh.service"))?;
                        }
                    }
                }
                let wants_directory = root.join("etc/systemd/system/multi-user.target.wants");
                let service_link = wants_directory.join("daia-firstboot.service");

                std::fs::create_dir_all(&wants_directory)?;

                match std::fs::symlink_metadata(&service_link) {
                    Ok(_) => std::fs::remove_file(&service_link)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }

                std::os::unix::fs::symlink(
                    "/etc/systemd/system/daia-firstboot.service",
                    service_link,
                )?;

                Ok(())
            }
            InstallationOperation::PrepareTargetRuntime { root, firmware } => {
                let target_dev = root.join("dev");

                let mut mkdir = Command::new("mkdir");
                mkdir.arg("-p").arg(&target_dev);

                self.runner.status(&mut mkdir)?;

                let mut mount = Command::new("mount");
                mount.arg("--bind").arg("/dev").arg(&target_dev);

                self.runner.status(&mut mount)?;

                let target_dev_pts = root.join("dev/pts");

                let mut mkdir = Command::new("mkdir");
                mkdir.arg("-p").arg(&target_dev_pts);

                self.runner.status(&mut mkdir)?;

                let mut mount = Command::new("mount");
                mount.arg("--bind").arg("/dev/pts").arg(&target_dev_pts);

                self.runner.status(&mut mount)?;

                let target_proc = root.join("proc");

                let mut mkdir = Command::new("mkdir");
                mkdir.arg("-p").arg(&target_proc);

                self.runner.status(&mut mkdir)?;

                let mut mount = Command::new("mount");
                mount.arg("-t").arg("proc").arg("proc").arg(&target_proc);

                self.runner.status(&mut mount)?;
                let target_sys = root.join("sys");

                let mut mkdir = Command::new("mkdir");
                mkdir.arg("-p").arg(&target_sys);

                self.runner.status(&mut mkdir)?;

                let mut mount = Command::new("mount");
                mount.arg("--bind").arg("/sys").arg(&target_sys);

                self.runner.status(&mut mount)?;

                if *firmware == InstallationFirmwareMode::Uefi {
                    // Mount EFI variables without recursively importing cgroup mounts.
                    let target_efivars = target_sys.join("firmware/efi/efivars");

                    let mut mkdir = Command::new("mkdir");
                    mkdir.arg("-p").arg(&target_efivars);

                    self.runner.status(&mut mkdir)?;

                    let mut mount = Command::new("mount");
                    mount
                        .arg("--bind")
                        .arg("/sys/firmware/efi/efivars")
                        .arg(&target_efivars);

                    self.runner.status(&mut mount)?;
                }
                let target_run = root.join("run");

                let mut mkdir = Command::new("mkdir");
                mkdir.arg("-p").arg(&target_run);

                self.runner.status(&mut mkdir)?;

                let mut mount = Command::new("mount");
                mount.arg("--bind").arg("/run").arg(&target_run);

                self.runner.status(&mut mount)
            }
            InstallationOperation::InstallBootloader {
                root,
                device_path,
                firmware,
            } => {
                match firmware {
                    InstallationFirmwareMode::Uefi => {
                        let mut grub_install = command_in_root(
                            root,
                            "grub-install",
                            &[
                                "--target=x86_64-efi",
                                "--efi-directory=/boot/efi",
                                "--bootloader-id=DAIA",
                                "--removable",
                            ],
                        );

                        self.runner.status(&mut grub_install)?;

                        let mut registered_grub_install = command_in_root(
                            root,
                            "grub-install",
                            &[
                                "--target=x86_64-efi",
                                "--efi-directory=/boot/efi",
                                "--bootloader-id=DAIA",
                            ],
                        );

                        self.runner.status(&mut registered_grub_install)?;
                    }
                    InstallationFirmwareMode::Bios => {
                        let device = device_path.to_string_lossy();
                        let mut grub_install = command_in_root(
                            root,
                            "grub-install",
                            &["--target=i386-pc", device.as_ref()],
                        );

                        self.runner.status(&mut grub_install)?;
                    }
                }

                let mut update_grub = command_in_root(root, "update-grub", &[]);

                self.runner.status(&mut update_grub)
            }
            InstallationOperation::CleanupTargetRuntime { root } => {
                let mut first_error = None;

                for target in [
                    root.join("run"),
                    root.join("sys"),
                    root.join("proc"),
                    root.join("dev"),
                ] {
                    let mut unmount = Command::new("umount");
                    unmount.arg("-R").arg(target);

                    if let Err(error) = self.runner.status(&mut unmount) {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }

                match first_error {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            }

            InstallationOperation::UnmountFilesystems { mounts } => {
                let efi_mount = mounts
                    .iter()
                    .find(|mount| mount.role() == InstallationPartitionRole::EfiSystem);

                let mut first_error = None;

                if let Some(efi_mount) = efi_mount {
                    let mut unmount = Command::new("umount");
                    unmount.arg(efi_mount.mount_point());

                    if let Err(error) = self.runner.status(&mut unmount) {
                        first_error = Some(error);
                    }
                }

                if let Some(root_mount) = mounts
                    .iter()
                    .find(|mount| mount.role() == InstallationPartitionRole::Root)
                {
                    let mut unmount = Command::new("umount");
                    unmount.arg(root_mount.mount_point());

                    if let Err(error) = self.runner.status(&mut unmount) {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                } else if first_error.is_none() {
                    first_error = Some(io::Error::other("root mount is missing"));
                }

                match first_error {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            }
        }
    }
}

impl<R, W, S> InstallationExecutor for SystemInstallationOperationExecutor<R, W, S>
where
    R: InstallationCommandRunner,
    W: InstallationFileWriter,
    S: StorageInspector,
{
    type Error = io::Error;

    fn execute(&mut self, installation: &PreparedInstallation) -> Result<(), Self::Error> {
        let firmware = detect_installation_firmware_mode();
        let plan = installation.installation_plan_for_firmware(firmware);

        plan.execute_with_cleanup(self)
    }
}
/// Ordered non-executed operations for installing an appliance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationPlan {
    operations: Vec<InstallationOperation>,
}

impl InstallationPlan {
    /// Creates an installation plan.
    #[must_use]
    pub const fn new(operations: Vec<InstallationOperation>) -> Self {
        Self { operations }
    }

    /// Returns the ordered installation operations.
    #[must_use]
    pub fn operations(&self) -> &[InstallationOperation] {
        &self.operations
    }

    /// Executes the planned operations in order.
    ///
    /// # Errors
    ///
    /// Returns the first error produced by the operation executor.
    pub fn execute<E>(&self, executor: &mut E) -> Result<(), E::Error>
    where
        E: InstallationOperationExecutor,
    {
        for operation in &self.operations {
            executor.execute_operation(operation)?;
        }

        Ok(())
    }
    /// Executes planned operations while allowing cleanup operations to run after failure.
    ///
    /// # Errors
    ///
    /// Returns the first operation error after attempting all remaining cleanup operations.
    pub fn execute_with_cleanup<E>(&self, executor: &mut E) -> Result<(), E::Error>
    where
        E: InstallationOperationExecutor,
    {
        let mut first_error = None;

        for operation in &self.operations {
            if first_error.is_some() && !operation.is_cleanup() {
                continue;
            }

            if let Err(error) = executor.execute_operation(operation) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
/// A validated installation ready for later execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedInstallation {
    intent: InstallationIntent,
    storage: DiscoveredStorage,
    plans: Vec<Plan>,
    system_image: PathBuf,
    gpu_driver_decision: crate::GpuDriverDecision,
    gpu_compatibility_records: Vec<crate::GpuCompatibilityRecord>,
}

impl PreparedInstallation {
    /// Creates a prepared installation from validated components.
    #[must_use]
    pub const fn new(
        intent: InstallationIntent,
        storage: DiscoveredStorage,
        plans: Vec<Plan>,
        system_image: PathBuf,
    ) -> Self {
        Self {
            intent,
            storage,
            plans,
            system_image,
            gpu_driver_decision: crate::GpuDriverDecision::NotEvaluated,
            gpu_compatibility_records: Vec::new(),
        }
    }

    /// Attaches the GPU driver-evaluation decision.
    #[must_use]
    pub fn with_gpu_driver_decision(mut self, decision: crate::GpuDriverDecision) -> Self {
        self.gpu_driver_decision = decision;
        self
    }

    /// Returns the GPU driver-evaluation decision.
    #[must_use]
    pub const fn gpu_driver_decision(&self) -> crate::GpuDriverDecision {
        self.gpu_driver_decision
    }

    /// Attaches independently evaluated GPU driver-family records.
    ///
    /// These records do not authorize driver installation.
    #[must_use]
    pub fn with_gpu_compatibility_records(
        mut self,
        records: Vec<crate::GpuCompatibilityRecord>,
    ) -> Self {
        self.gpu_compatibility_records = records;
        self
    }

    /// Returns the recorded GPU driver-family classifications.
    #[must_use]
    pub fn gpu_compatibility_records(&self) -> &[crate::GpuCompatibilityRecord] {
        &self.gpu_compatibility_records
    }

    /// Builds the existing UEFI installation-operation plan.
    #[must_use]
    pub fn installation_plan(&self) -> InstallationPlan {
        self.installation_plan_for_firmware(InstallationFirmwareMode::Uefi)
    }

    /// Builds the installation plan for an explicitly selected firmware mode.
    #[must_use]
    pub fn installation_plan_for_firmware(
        &self,
        firmware: InstallationFirmwareMode,
    ) -> InstallationPlan {
        let partitions = installation_partitions_for_firmware(firmware);
        let mounts = installation_mounts_for_firmware(firmware);

        InstallationPlan::new(vec![
            InstallationOperation::PrepareDisk {
                storage_id: self.intent.storage_id().clone(),
                device_path: self.storage.device_path().to_path_buf(),
            },
            InstallationOperation::PartitionDisk {
                storage_id: self.intent.storage_id().clone(),
                device_path: self.storage.device_path().to_path_buf(),
                partitions: partitions.clone(),
            },
            InstallationOperation::CreateFilesystems {
                device_path: self.storage.device_path().to_path_buf(),
                partitions: partitions.clone(),
            },
            InstallationOperation::MountFilesystems {
                device_path: self.storage.device_path().to_path_buf(),
                partitions: partitions.clone(),
                mounts: mounts.clone(),
            },
            InstallationOperation::InstallSystemImage {
                root: "/target".into(),
                image: self.system_image.clone(),
            },
            InstallationOperation::NormalizeInstalledSystem {
                root: "/target".into(),
            },
            InstallationOperation::CreateAdministrator {
                root: "/target".into(),
                user: self.intent.user().clone(),
            },
            InstallationOperation::ConfigureFstab {
                device_path: self.storage.device_path().to_path_buf(),
                partitions: partitions.clone(),
                mounts: mounts.clone(),
            },
            InstallationOperation::DeployRuntime {
                root: "/target".into(),
            },
            InstallationOperation::EnableFirstBoot {
                root: "/target".into(),
            },
            InstallationOperation::PrepareTargetRuntime {
                root: "/target".into(),
                firmware,
            },
            InstallationOperation::InstallBootloader {
                root: "/target".into(),
                device_path: self.storage.device_path().to_path_buf(),
                firmware,
            },
            InstallationOperation::CleanupTargetRuntime {
                root: "/target".into(),
            },
            InstallationOperation::UnmountFilesystems {
                mounts: mounts.clone(),
            },
        ])
    }

    /// Returns the confirmed installation intent.
    #[must_use]
    pub const fn intent(&self) -> &InstallationIntent {
        &self.intent
    }

    /// Returns the validated installation storage.
    #[must_use]
    pub const fn storage(&self) -> &DiscoveredStorage {
        &self.storage
    }

    /// Returns the execution plans for the installation.
    #[must_use]
    pub fn plans(&self) -> &[Plan] {
        &self.plans
    }
    /// Returns the prepared DAIA system image used for installation.
    #[must_use]
    pub const fn system_image(&self) -> &PathBuf {
        &self.system_image
    }
    /// Returns a human-readable dry-run summary.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "Profile: {}\nStorage: {} ({})\nDevice: {}\nPlans: {}",
            self.intent.profile_name(),
            self.intent.storage_id(),
            self.storage.kind(),
            self.storage.device_path().display(),
            self.plans.len()
        )
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedApplianceInstallation {
    installation: PreparedInstallation,
    content: crate::PreparedContentImport,
    model_realization_intents: Vec<model::ModelRealizationIntent>,
    localization: Option<model::LocalizationConfiguration>,
    appliance_identity: Option<model::ApplianceIdentity>,
}

impl PreparedApplianceInstallation {
    pub const fn new(
        installation: PreparedInstallation,
        content: crate::PreparedContentImport,
        model_realization_intents: Vec<model::ModelRealizationIntent>,
    ) -> Self {
        Self {
            installation,
            content,
            model_realization_intents,
            localization: None,
            appliance_identity: None,
        }
    }

    /// Attaches the evaluated GPU driver decision to the installation.
    ///
    /// This does not install or select a GPU driver.
    #[must_use]
    pub fn with_gpu_driver_decision(mut self, decision: crate::GpuDriverDecision) -> Self {
        self.installation = self.installation.with_gpu_driver_decision(decision);
        self
    }

    /// Attaches independently evaluated GPU driver-family records.
    ///
    /// These records do not authorize driver installation.
    #[must_use]
    pub fn with_gpu_compatibility_records(
        mut self,
        records: Vec<crate::GpuCompatibilityRecord>,
    ) -> Self {
        self.installation = self.installation.with_gpu_compatibility_records(records);
        self
    }

    /// Attaches confirmed localization selections.
    #[must_use]
    pub fn with_localization(
        mut self,
        localization: Option<model::LocalizationConfiguration>,
    ) -> Self {
        self.localization = localization;
        self
    }

    /// Returns confirmed localization selections, if any.
    #[must_use]
    pub const fn localization(&self) -> Option<&model::LocalizationConfiguration> {
        self.localization.as_ref()
    }

    /// Attaches the confirmed appliance identity.
    #[must_use]
    pub fn with_appliance_identity(mut self, identity: Option<model::ApplianceIdentity>) -> Self {
        self.appliance_identity = identity;
        self
    }

    /// Returns the confirmed appliance identity.
    #[must_use]
    pub const fn appliance_identity(&self) -> Option<&model::ApplianceIdentity> {
        self.appliance_identity.as_ref()
    }

    pub const fn installation(&self) -> &PreparedInstallation {
        &self.installation
    }

    pub const fn content(&self) -> &crate::PreparedContentImport {
        &self.content
    }

    /// Returns model realization intents associated with the prepared content.
    #[must_use]
    pub fn model_realization_intents(&self) -> &[model::ModelRealizationIntent] {
        &self.model_realization_intents
    }

    #[must_use]
    pub fn installation_plan(&self) -> InstallationPlan {
        self.installation_plan_for_firmware(InstallationFirmwareMode::Uefi)
    }

    /// Builds the complete appliance plan for the selected firmware mode.
    #[must_use]
    pub fn installation_plan_for_firmware(
        &self,
        firmware: InstallationFirmwareMode,
    ) -> InstallationPlan {
        let installation_plan = self.installation.installation_plan_for_firmware(firmware);
        let additional_operations = 1
            + usize::from(!self.content.intent().items().is_empty())
            + usize::from(self.localization.is_some())
            + usize::from(self.appliance_identity.is_some());
        let mut operations =
            Vec::with_capacity(installation_plan.operations().len() + additional_operations);

        for operation in installation_plan.operations() {
            operations.push(operation.clone());

            if matches!(operation, InstallationOperation::ConfigureFstab { .. }) {
                if let Some(identity) = &self.appliance_identity {
                    operations.push(InstallationOperation::ConfigureApplianceIdentity {
                        root: PathBuf::from("/target"),
                        identity: identity.clone(),
                    });
                }

                if let Some(localization) = &self.localization {
                    operations.push(InstallationOperation::ConfigureLocalization {
                        root: PathBuf::from("/target"),
                        localization: localization.clone(),
                    });
                }

                if !self.content.intent().items().is_empty() {
                    operations.push(InstallationOperation::ImportContent {
                        content: self.content.clone(),
                    });
                }

                operations.push(InstallationOperation::PersistApplianceState {
                    root: PathBuf::from("/target"),
                    profile_name: self.installation.intent().profile_name().to_owned(),
                    model_realization_intents: self.model_realization_intents.clone(),
                });
            }
        }

        InstallationPlan::new(operations)
    }
}

/// Executes a prepared installation.
pub trait InstallationExecutor {
    /// Error produced by the executor.
    type Error;

    /// Executes the prepared installation.
    ///
    /// # Errors
    ///
    /// Returns an executor-specific error if execution fails.
    fn execute(&mut self, installation: &PreparedInstallation) -> Result<(), Self::Error>;
}
/// Non-destructive installation executor used for validation and previews.
#[derive(Clone, Debug, Default)]
pub struct DryRunInstallationExecutor {
    summary: Option<String>,
    plan: Option<InstallationPlan>,
    executed_operations: Vec<InstallationOperation>,
}

impl DryRunInstallationExecutor {
    /// Returns the summary recorded during the most recent execution.
    #[must_use]
    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Returns the installation plan recorded during the most recent execution.
    #[must_use]
    pub const fn plan(&self) -> Option<&InstallationPlan> {
        self.plan.as_ref()
    }

    /// Returns operations recorded through the execution pipeline.
    #[must_use]
    pub fn executed_operations(&self) -> &[InstallationOperation] {
        &self.executed_operations
    }
}

impl InstallationExecutor for DryRunInstallationExecutor {
    type Error = std::convert::Infallible;

    fn execute(&mut self, installation: &PreparedInstallation) -> Result<(), Self::Error> {
        self.summary = Some(installation.summary());

        let plan = installation.installation_plan();

        plan.execute_with_cleanup(self)?;

        self.plan = Some(plan);

        Ok(())
    }
}

impl InstallationOperationExecutor for DryRunInstallationExecutor {
    type Error = std::convert::Infallible;

    fn execute_operation(&mut self, operation: &InstallationOperation) -> Result<(), Self::Error> {
        self.executed_operations.push(operation.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        InstallationCommandRunner, InstallationExecutor, InstallationFileWriter,
        InstallationFirmwareMode, InstallationMount, InstallationOperation,
        InstallationOperationExecutor, InstallationPartition, InstallationPartitionRole,
        InstallationPlan, PathBuf, PreparedInstallation, ProcessInstallationCommandRunner,
        REQUIRED_INSTALLATION_COMMANDS, RUNTIME_PAYLOAD_DIRECTORY,
        SystemInstallationOperationExecutor, command_in_root, default_installation_mounts,
        default_installation_partitions, filesystem_uuid, installation_command_exists,
        installation_command_exists_in_path, installation_command_path_is_executable,
        installation_fstab, installed_mount_point, partition_device_path,
        validate_installation_commands,
    };
    use model::{DiscoveredStorage, DiscoveredStorageId, InstallationIntent, StorageKind};

    use std::{io, process::Command};

    #[derive(Default)]
    struct RecordingInstallationFileWriter {
        writes: Vec<(PathBuf, Vec<u8>)>,
    }

    impl InstallationFileWriter for RecordingInstallationFileWriter {
        fn write(&mut self, path: &std::path::Path, contents: &[u8]) -> io::Result<()> {
            self.writes.push((path.to_path_buf(), contents.to_vec()));
            Ok(())
        }

        fn write_localization(
            &mut self,
            root: &std::path::Path,
            relative_path: &std::path::Path,
            contents: &[u8],
        ) -> io::Result<()> {
            self.write(&root.join(relative_path), contents)
        }
    }
    #[derive(Default)]
    struct RecordingCommandRunner {
        commands: Vec<Vec<String>>,
        inputs: Vec<Vec<u8>>,
        outputs: Vec<Vec<u8>>,
    }
    struct FailingCommandRunner;

    impl InstallationCommandRunner for FailingCommandRunner {
        fn status(&mut self, _command: &mut Command) -> io::Result<()> {
            Err(io::Error::other("command failed"))
        }

        fn status_with_input(&mut self, _command: &mut Command, _input: &[u8]) -> io::Result<()> {
            Err(io::Error::other("command failed"))
        }

        fn output(&mut self, _command: &mut Command) -> io::Result<Vec<u8>> {
            Err(io::Error::other("command failed"))
        }
    }

    impl InstallationCommandRunner for RecordingCommandRunner {
        fn status(&mut self, command: &mut Command) -> io::Result<()> {
            let mut recorded = vec![command.get_program().to_string_lossy().into_owned()];

            recorded.extend(
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned()),
            );

            self.commands.push(recorded);

            Ok(())
        }

        fn status_with_input(&mut self, command: &mut Command, input: &[u8]) -> io::Result<()> {
            let mut recorded = vec![command.get_program().to_string_lossy().into_owned()];

            recorded.extend(
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned()),
            );

            self.commands.push(recorded);
            self.inputs.push(input.to_vec());

            Ok(())
        }

        fn output(&mut self, command: &mut Command) -> io::Result<Vec<u8>> {
            let mut recorded = vec![command.get_program().to_string_lossy().into_owned()];

            recorded.extend(
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned()),
            );

            self.commands.push(recorded);

            if self.outputs.is_empty() {
                return Err(io::Error::other("no recorded command output"));
            }

            Ok(self.outputs.remove(0))
        }
    }

    impl RecordingCommandRunner {
        fn with_outputs(outputs: Vec<Vec<u8>>) -> Self {
            Self {
                commands: Vec::new(),
                inputs: Vec::new(),
                outputs,
            }
        }
    }

    struct FailingAtCommandRunner {
        commands: Vec<Vec<String>>,
        fail_at: usize,
    }

    impl InstallationCommandRunner for FailingAtCommandRunner {
        fn status(&mut self, command: &mut Command) -> io::Result<()> {
            let mut recorded = vec![command.get_program().to_string_lossy().into_owned()];

            recorded.extend(
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned()),
            );

            self.commands.push(recorded);

            if self.commands.len() == self.fail_at {
                Err(io::Error::other("command failed"))
            } else {
                Ok(())
            }
        }

        fn status_with_input(&mut self, command: &mut Command, _input: &[u8]) -> io::Result<()> {
            self.status(command)
        }

        fn output(&mut self, _command: &mut Command) -> io::Result<Vec<u8>> {
            Err(io::Error::other("unexpected command output request"))
        }
    }

    #[test]
    fn installation_plan_unmounts_filesystems_after_content_import_failure() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let source = temporary_directory.path().join("missing-model.gguf");

        let item = model::ExternalContentItem::new(model::ContentSourceId::new("local"), source);

        let content = crate::PreparedContentImport::new(
            model::ContentImportIntent::new(vec![item.id().clone()]),
            vec![item],
            model::ContentImportDestination::new("/var/lib/daia/content"),
        );

        let target_root = temporary_directory.path().join("target");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_target_root(target_root);

        let plan = InstallationPlan::new(vec![
            InstallationOperation::ImportContent { content },
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            },
        ]);

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("content import failure should be reported");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["umount".to_owned(), "/target/boot/efi".to_owned()],
                vec!["umount".to_owned(), "/target".to_owned()],
            ]
        );
    }

    #[test]
    fn system_executor_configures_appliance_identity_and_preserves_hosts() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        std::fs::create_dir_all(root.join("etc")).expect("create etc");

        let original_hosts = concat!(
            "127.0.0.1 localhost\n",
            "::1 localhost ip6-localhost ip6-loopback\n",
            "192.0.2.10 internal.example.test\n",
            "# Preserve this comment\n",
            "127.0.1.1 old.example.test old\n",
        );

        std::fs::write(root.join("etc/hosts"), original_hosts).expect("seed hosts");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_target_root(root.clone());

        let operation = InstallationOperation::ConfigureApplianceIdentity {
            root: root.clone(),
            identity: model::ApplianceIdentity::new("daia", "home.arpa"),
        };

        executor
            .execute_operation(&operation)
            .expect("configure identity");

        assert_eq!(
            std::fs::read_to_string(root.join("etc/hostname")).expect("read hostname"),
            "daia\n"
        );

        let hosts = std::fs::read_to_string(root.join("etc/hosts")).expect("read hosts");
        assert!(hosts.contains("127.0.0.1 localhost\n"));
        assert!(hosts.contains("::1 localhost ip6-localhost ip6-loopback\n"));
        assert!(hosts.contains("192.0.2.10 internal.example.test\n"));
        assert!(hosts.contains("# Preserve this comment\n"));
        assert!(hosts.contains("127.0.1.1 daia.home.arpa daia\n"));
        assert!(!hosts.contains("old.example.test"));

        executor
            .execute_operation(&operation)
            .expect("repeat configuration");
        assert_eq!(
            std::fs::read_to_string(root.join("etc/hosts")).expect("read repeated hosts"),
            hosts,
            "repeated configuration must be idempotent"
        );
    }

    #[test]
    fn system_executor_rejects_invalid_appliance_identity_without_writes() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        std::fs::create_dir_all(root.join("etc")).expect("create etc");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_target_root(root.clone());

        for (hostname, domain) in [
            ("", "home.arpa"),
            ("bad host", "home.arpa"),
            ("-invalid", "home.arpa"),
            ("daia", ""),
            ("daia", "bad..domain"),
            ("daia", "bad domain"),
        ] {
            let error = executor
                .execute_operation(&InstallationOperation::ConfigureApplianceIdentity {
                    root: root.clone(),
                    identity: model::ApplianceIdentity::new(hostname, domain),
                })
                .expect_err("invalid identity must fail");

            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }

        assert!(!root.join("etc/hostname").exists());
        assert!(!root.join("etc/hosts").exists());
    }

    #[test]
    fn system_executor_rejects_appliance_identity_target_root_mismatch() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        let other = temporary.path().join("other");

        std::fs::create_dir_all(root.join("etc")).expect("create target");
        std::fs::create_dir_all(other.join("etc")).expect("create other");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_target_root(root.clone());

        let error = executor
            .execute_operation(&InstallationOperation::ConfigureApplianceIdentity {
                root: other.clone(),
                identity: model::ApplianceIdentity::new("daia", "home.arpa"),
            })
            .expect_err("mismatched target root must fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!other.join("etc/hostname").exists());
        assert!(!other.join("etc/hosts").exists());
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_rejects_symlinked_appliance_hosts() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        std::fs::create_dir_all(root.join("etc")).expect("create etc");

        let outside = temporary.path().join("outside-hosts");
        std::fs::write(&outside, "external content\n").expect("seed external file");
        symlink(&outside, root.join("etc/hosts")).expect("create hosts symlink");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_target_root(root.clone());

        assert!(
            executor
                .execute_operation(&InstallationOperation::ConfigureApplianceIdentity {
                    root: root.clone(),
                    identity: model::ApplianceIdentity::new("daia", "home.arpa"),
                })
                .is_err(),
            "symlinked hosts must be rejected"
        );

        assert_eq!(
            std::fs::read_to_string(&outside).expect("read external file"),
            "external content\n"
        );
        assert!(!root.join("etc/hostname").exists());
    }

    #[test]
    fn runtime_payload_directory_uses_live_boot_medium() {
        assert_eq!(RUNTIME_PAYLOAD_DIRECTORY, "/run/live/medium/daia");
    }

    #[test]
    fn system_executor_installs_prepared_system_image() {
        let runner = RecordingCommandRunner::default();
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(runner);

        executor
            .execute_operation(&InstallationOperation::InstallSystemImage {
                root: PathBuf::from("/target"),
                image: PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
            })
            .expect("prepared system image should be installed");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "unsquashfs".to_owned(),
                "-f".to_owned(),
                "-d".to_owned(),
                "/target".to_owned(),
                "/run/live/medium/live/filesystem.squashfs".to_owned(),
            ]]
        );
    }

    #[test]
    fn system_executor_normalizes_installed_system() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");
        let target_root = temporary_directory.path().join("target");
        let systemd_directory = target_root.join("etc/systemd/system");

        std::fs::create_dir_all(&systemd_directory).expect("systemd directory should be created");

        let installer_service = systemd_directory.join("daia-installer.service");
        std::fs::write(&installer_service, b"live installer service")
            .expect("live installer service should be written");

        let live_sddm_directory = target_root.join("etc/sddm.conf.d");
        std::fs::create_dir_all(&live_sddm_directory)
            .expect("Live SDDM configuration directory should be created");
        let live_autologin = live_sddm_directory.join("90-daia-live-autologin.conf");
        std::fs::write(
            &live_autologin,
            b"[Autologin]\\nUser=daia\\nSession=plasmax11.desktop\\n",
        )
        .expect("Live SDDM autologin configuration should be written");

        let recovery_target = systemd_directory.join("daia-recovery.target");
        let recovery_service = systemd_directory.join("daia-recovery.service");

        std::fs::write(&recovery_target, b"Live recovery target")
            .expect("Live recovery target should be written");
        std::fs::write(&recovery_service, b"Live recovery service")
            .expect("Live recovery service should be written");

        let runner = RecordingCommandRunner::default();
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(runner);

        executor
            .execute_operation(&InstallationOperation::NormalizeInstalledSystem {
                root: target_root.clone(),
            })
            .expect("installed system should be normalized");

        assert!(
            !installer_service.exists(),
            "live installer service must be removed from the installed system"
        );
        assert!(
            !live_autologin.exists(),
            "Live SDDM autologin must not survive installation"
        );
        assert!(
            !recovery_target.exists(),
            "Live recovery target must not survive installation"
        );
        assert!(
            !recovery_service.exists(),
            "Live recovery service must not survive installation"
        );

        let root_argument = format!("--root={}", target_root.display());

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "systemctl".to_owned(),
                    root_argument.clone(),
                    "disable".to_owned(),
                    "daia-installer.service".to_owned(),
                ],
                vec![
                    "systemctl".to_owned(),
                    root_argument.clone(),
                    "set-default".to_owned(),
                    "graphical.target".to_owned(),
                ],
                vec![
                    "systemctl".to_owned(),
                    root_argument,
                    "enable".to_owned(),
                    "getty@tty1.service".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_normalizes_installed_system_when_live_service_is_absent() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");
        let target_root = temporary_directory.path().join("target");

        std::fs::create_dir_all(target_root.join("etc/systemd/system"))
            .expect("systemd directory should be created");

        let runner = RecordingCommandRunner::default();
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(runner);

        executor
            .execute_operation(&InstallationOperation::NormalizeInstalledSystem {
                root: target_root,
            })
            .expect("normalization should tolerate an absent live installer service");

        assert_eq!(executor.runner.commands.len(), 3);
    }

    #[test]
    fn system_executor_deploys_runtime_file_under_target_root() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");
        std::fs::set_permissions(
            temporary_directory.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("temporary parent directory should be secured");

        let runtime_payload_directory = temporary_directory.path().join("payload");
        std::fs::create_dir_all(&runtime_payload_directory)
            .expect("runtime payload directory should be created");

        std::fs::write(
            runtime_payload_directory.join("runtime.txt"),
            b"runtime data",
        )
        .expect("runtime payload file should be written");

        let target_root = temporary_directory.path().join("target");
        std::fs::create_dir_all(&target_root).expect("target root should be created");
        std::fs::set_permissions(
            &target_root,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .expect("target root permissions should be secured");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(runtime_payload_directory);

        executor
            .execute_operation(&InstallationOperation::DeployRuntime {
                root: target_root.clone(),
            })
            .expect("runtime deployment should succeed");

        assert_eq!(
            std::fs::read(target_root.join("runtime.txt"))
                .expect("deployed runtime file should exist"),
            b"runtime data"
        );
    }

    #[test]
    fn system_executor_deploys_runtime_directories_under_target_root() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");
        std::fs::set_permissions(
            temporary_directory.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("temporary parent directory should be secured");

        let runtime_payload_directory = temporary_directory.path().join("payload");
        let nested_runtime_directory = runtime_payload_directory.join("opt/daia");

        std::fs::create_dir_all(&nested_runtime_directory)
            .expect("nested runtime payload directory should be created");

        std::fs::write(
            nested_runtime_directory.join("runtime.txt"),
            b"nested runtime data",
        )
        .expect("nested runtime payload file should be written");

        let target_root = temporary_directory.path().join("target");
        std::fs::create_dir_all(&target_root).expect("target root should be created");
        std::fs::set_permissions(
            &target_root,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .expect("target root permissions should be secured");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(runtime_payload_directory);

        executor
            .execute_operation(&InstallationOperation::DeployRuntime {
                root: target_root.clone(),
            })
            .expect("runtime deployment should succeed");

        assert_eq!(
            std::fs::read(target_root.join("opt/daia/runtime.txt"))
                .expect("nested deployed runtime file should exist"),
            b"nested runtime data"
        );
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn system_executor_rejects_symlinked_runtime_destination_parent() {
        use std::os::unix::fs::symlink;

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let payload = temporary_directory.path().join("payload");
        let target = temporary_directory.path().join("target");
        let outside = temporary_directory.path().join("outside");

        std::fs::create_dir_all(payload.join("opt/daia")).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        std::fs::write(payload.join("opt/daia/runtime.txt"), b"runtime payload").unwrap();

        symlink(&outside, target.join("opt")).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result = executor.execute_operation(&InstallationOperation::DeployRuntime {
            root: target.clone(),
        });

        assert!(
            result.is_err(),
            "runtime deployment must reject symlinked destination parents"
        );

        assert!(
            !outside.join("daia/runtime.txt").exists(),
            "runtime payload must not escape the installation target"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_rejects_symlinked_runtime_root_ancestor() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let payload = temporary.path().join("payload");
        let outside = temporary.path().join("outside");
        let link = temporary.path().join("link");

        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(payload.join("runtime.txt"), b"runtime payload").unwrap();

        symlink(&outside, &link).unwrap();

        let target = link.join("target");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result =
            executor.execute_operation(&InstallationOperation::DeployRuntime { root: target });

        assert!(
            result.is_err(),
            "runtime deployment must reject symlinked root ancestors"
        );

        assert!(
            !outside.join("target/runtime.txt").exists(),
            "runtime deployment must not escape through a root ancestor"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_rejects_symlinked_runtime_root() {
        use std::os::unix::fs::symlink;

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let payload = temporary_directory.path().join("payload");
        let target = temporary_directory.path().join("target");
        let outside = temporary_directory.path().join("outside");

        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        std::fs::write(payload.join("runtime.txt"), b"runtime payload").unwrap();

        symlink(&outside, &target).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result =
            executor.execute_operation(&InstallationOperation::DeployRuntime { root: target });

        assert!(
            result.is_err(),
            "runtime deployment must reject a symlinked target root"
        );

        assert!(
            !outside.join("runtime.txt").exists(),
            "runtime deployment must not write outside the target root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_rejects_symlinked_runtime_destination_file() {
        use std::os::unix::fs::symlink;

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let payload = temporary_directory.path().join("payload");
        let target = temporary_directory.path().join("target");
        let outside = temporary_directory.path().join("outside-secret");

        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(&target).unwrap();

        std::fs::write(payload.join("runtime.txt"), b"new runtime").unwrap();
        std::fs::write(&outside, b"original secret").unwrap();

        symlink(&outside, target.join("runtime.txt")).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result = executor.execute_operation(&InstallationOperation::DeployRuntime {
            root: target.clone(),
        });

        assert!(
            result.is_err(),
            "runtime deployment must reject destination symlinks"
        );

        assert_eq!(
            std::fs::read(&outside).unwrap(),
            b"original secret",
            "outside file must remain unchanged"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_rejects_symlinked_runtime_source_file() {
        use std::os::unix::fs::symlink;

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let payload = temporary_directory.path().join("payload");
        let target = temporary_directory.path().join("target");
        let outside = temporary_directory.path().join("outside-secret");

        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(&outside, b"must not be deployed").unwrap();

        symlink(&outside, payload.join("untrusted-file")).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result = executor.execute_operation(&InstallationOperation::DeployRuntime {
            root: target.clone(),
        });

        assert!(
            result.is_err(),
            "runtime deployment must reject source symlinks"
        );

        assert!(
            !target.join("untrusted-file").exists(),
            "symlink target content must not be deployed"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_executor_rejects_runtime_source_fifo() {
        use rustix::fs::{Mode, OFlags};

        let temporary = tempfile::tempdir().unwrap();
        let payload = temporary.path().join("payload");
        let target = temporary.path().join("target");

        std::fs::create_dir_all(&payload).unwrap();

        let directory = rustix::fs::open(
            &payload,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        rustix::fs::mkfifoat(&directory, "unsafe-pipe", Mode::from_raw_mode(0o600)).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result = executor.execute_operation(&InstallationOperation::DeployRuntime {
            root: target.clone(),
        });

        assert!(
            result.is_err(),
            "runtime deployment must reject FIFO source entries"
        );

        assert!(
            !target.join("unsafe-pipe").exists(),
            "FIFO must not be deployed"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_executor_rejects_symlinked_runtime_source_directory() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let payload = temporary.path().join("payload");
        let outside = temporary.path().join("outside");
        let target = temporary.path().join("target");

        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"outside content").unwrap();

        symlink(&outside, payload.join("linked-directory")).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        let result = executor.execute_operation(&InstallationOperation::DeployRuntime {
            root: target.clone(),
        });

        assert!(
            result.is_err(),
            "deployment must reject symlinked source directories"
        );

        assert!(
            !target.join("linked-directory/secret.txt").exists(),
            "deployment must not copy content outside the source payload"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_executor_rejects_symlinked_runtime_source_root() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let actual_payload = temporary.path().join("actual-payload");
        let linked_payload = temporary.path().join("linked-payload");
        let target = temporary.path().join("target");

        std::fs::create_dir_all(&actual_payload).unwrap();
        std::fs::write(actual_payload.join("runtime.txt"), b"untrusted").unwrap();
        symlink(&actual_payload, &linked_payload).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(linked_payload);

        let result = executor.execute_operation(&InstallationOperation::DeployRuntime {
            root: target.clone(),
        });

        assert!(
            result.is_err(),
            "runtime deployment must reject a symlinked source root"
        );

        assert!(
            !target.join("runtime.txt").exists(),
            "runtime deployment must not copy from a symlinked source root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_replaces_existing_regular_runtime_file() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o700)).unwrap();

        let payload = temporary.path().join("payload");
        let target = temporary.path().join("target");

        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();

        let source = payload.join("runtime.sh");
        let destination = target.join("runtime.sh");

        std::fs::write(&source, b"#!/bin/sh\\necho new\\n").unwrap();
        std::fs::write(&destination, b"#!/bin/sh\\necho old\\n").unwrap();

        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(payload);

        executor
            .execute_operation(&InstallationOperation::DeployRuntime { root: target })
            .expect("regular runtime file replacement should succeed");

        assert_eq!(
            std::fs::read(&destination).unwrap(),
            b"#!/bin/sh\\necho new\\n"
        );

        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }

    #[test]
    fn system_executor_preserves_runtime_file_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");
        std::fs::set_permissions(
            temporary_directory.path(),
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("temporary parent directory should be secured");

        let runtime_payload_directory = temporary_directory.path().join("payload");
        let runtime_script = runtime_payload_directory.join("opt/daia/bootstrap.sh");

        std::fs::create_dir_all(
            runtime_script
                .parent()
                .expect("runtime script should have a parent directory"),
        )
        .expect("runtime payload directory should be created");

        std::fs::write(&runtime_script, b"#!/bin/sh\n").expect("runtime script should be written");

        std::fs::set_permissions(&runtime_script, std::fs::Permissions::from_mode(0o755))
            .expect("runtime script permissions should be set");

        let target_root = temporary_directory.path().join("target");
        std::fs::create_dir_all(&target_root).expect("target root should be created");
        std::fs::set_permissions(&target_root, std::fs::Permissions::from_mode(0o755))
            .expect("target root permissions should be secured");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(runtime_payload_directory);

        executor
            .execute_operation(&InstallationOperation::DeployRuntime {
                root: target_root.clone(),
            })
            .expect("runtime deployment should succeed");

        let deployed_mode = std::fs::metadata(target_root.join("opt/daia/bootstrap.sh"))
            .expect("deployed runtime script should exist")
            .permissions()
            .mode()
            & 0o777;

        assert_eq!(deployed_mode, 0o755);
    }

    #[test]
    fn system_executor_rejects_missing_runtime_payload_directory() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let runtime_payload_directory = temporary_directory.path().join("missing-payload");
        let target_root = temporary_directory.path().join("target");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_runtime_payload_directory(runtime_payload_directory);

        let error = executor
            .execute_operation(&InstallationOperation::DeployRuntime { root: target_root })
            .expect_err("missing runtime payload should fail deployment");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn system_executor_sets_account_passwords_through_stdin() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_root_password("root-secret-password")
        .with_administrator_password("admin-secret-password");

        executor
            .execute_operation(&InstallationOperation::CreateAdministrator {
                root: "/target".into(),
                user: model::UserConfiguration::new("admin", "DAIA Administrator"),
            })
            .expect("administrator creation should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "chroot",
                    "/target",
                    "useradd",
                    "--create-home",
                    "--user-group",
                    "--groups",
                    "sudo",
                    "--shell",
                    "/bin/bash",
                    "--comment",
                    "DAIA Administrator",
                    "admin",
                ],
                vec!["chroot", "/target", "chpasswd"],
            ]
        );
        assert_eq!(
            executor.runner.inputs,
            vec![b"root:root-secret-password\nadmin:admin-secret-password\n".to_vec()]
        );
        assert!(executor.runner.commands.iter().flatten().all(|argument| {
            !argument.contains("root-secret-password")
                && !argument.contains("admin-secret-password")
        }));
    }

    #[cfg(unix)]
    #[test]
    fn firewall_policy_is_repeatable_and_protects_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("etc")).unwrap();

        super::prepare_host_firewall(root, false).unwrap();
        super::prepare_host_firewall(root, false).unwrap();

        let path = root.join("etc/daia-host.nft");
        let original = std::fs::read(&path).unwrap();

        assert!(super::prepare_host_firewall(root, true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);

        std::fs::write(&path, b"custom policy").unwrap();
        assert!(super::prepare_host_firewall(root, false).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"custom policy");
    }

    #[cfg(unix)]
    #[test]
    fn firewall_policy_rejects_symlinks_and_unsafe_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let outside = root.join("outside");
        std::fs::write(&outside, b"unchanged").unwrap();
        std::fs::create_dir(root.join("etc")).unwrap();

        std::os::unix::fs::symlink(
            &outside,
            root.join("etc/daia-host.nft"),
        ).unwrap();

        assert!(super::prepare_host_firewall(root, false).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"unchanged");

        assert!(super::prepare_host_firewall(
            std::path::Path::new("/"), false,
        ).is_err());

        assert!(super::prepare_host_firewall(
            std::path::Path::new("relative"), false,
        ).is_err());

        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(
            root.join("etc"), other.path().join("etc"),
        ).unwrap();

        assert!(super::prepare_host_firewall(other.path(), true).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn ssh_policy_is_opt_in() {
        for enabled in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().to_owned();
            let units = root.join("etc/systemd/system");
            std::fs::create_dir_all(&units).unwrap();
            std::fs::create_dir_all(root.join("etc/ssh")).unwrap();
            let key = root.join("etc/ssh/ssh_host_ed25519_key");
            std::fs::write(&key, b"fixture").unwrap();
            super::prepare_ssh_defaults(&root, true).unwrap();
            let mut ex = SystemInstallationOperationExecutor::with_dependencies(
                RecordingCommandRunner::default(),
            );
            ex.target_root = root.clone();
            assert!(!ex.ssh_enabled);
            ex.set_ssh_enabled(enabled);
            ex.execute_operation(&InstallationOperation::EnableFirstBoot { root: root.clone() }).unwrap();
            assert!(!key.exists());

            let policy = std::fs::read_to_string(
                root.join("etc/daia-host.nft"),
            ).unwrap();

            assert!(policy.contains("policy drop;"));
            assert!(policy.contains("@ollama_peers"));
            assert_eq!(
                policy.matches("tcp dport 22 accept").count(),
                usize::from(enabled),
            );
            assert!(!policy.contains("# DAIA_SSH_POLICY"));
            assert!(!policy.contains("flush ruleset"));
            for unit in ["ssh.service", "ssh.socket"] {
                assert_eq!(std::fs::read_link(units.join(unit)).unwrap(), PathBuf::from("/dev/null"));
            }
            let commands = ex.runner.commands;
            assert!(!commands.is_empty());
            assert_eq!(commands[0][0], "systemctl");
            assert_eq!(commands[0][1], format!("--root={}", root.display()));
            assert_eq!(commands[0][2], "enable");
            assert_eq!(commands[0][3], "daia-firewall.service");
            let calls = &commands[1..];
            if enabled {
                assert_eq!(calls.len(), 3);
                assert_eq!(calls[0][0], "ssh-keygen");
                assert_eq!(calls[1][2], "unmask");
                assert_eq!(calls[2][2], "enable");
                assert_eq!(calls[2][3], "ssh.service");
            } else {
                assert!(calls.is_empty());
            }
        }
    }

    #[test]
    fn system_executor_enables_first_boot_service() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let target_root = temporary_directory.path().join("target");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        executor
            .execute_operation(&InstallationOperation::EnableFirstBoot {
                root: target_root.clone(),
            })
            .expect("first-boot activation should succeed");

        let service_link =
            target_root.join("etc/systemd/system/multi-user.target.wants/daia-firstboot.service");

        assert_eq!(
            std::fs::read_link(service_link).expect("first-boot service symlink should exist"),
            std::path::PathBuf::from("/etc/systemd/system/daia-firstboot.service")
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_executor_can_enable_first_boot_service_twice() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let target_root = temporary_directory.path().join("target");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::EnableFirstBoot {
            root: target_root.clone(),
        };

        executor
            .execute_operation(&operation)
            .expect("first first-boot activation should succeed");

        executor
            .execute_operation(&operation)
            .expect("second first-boot activation should succeed");

        assert_eq!(
            std::fs::read_link(
                target_root
                    .join("etc/systemd/system/multi-user.target.wants/daia-firstboot.service")
            )
            .expect("first-boot service symlink should exist"),
            std::path::PathBuf::from("/etc/systemd/system/daia-firstboot.service")
        );
    }

    #[test]
    fn system_executor_imports_content_under_target_root() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let source = temporary_directory.path().join("model.gguf");
        std::fs::write(&source, b"model data").expect("source content should be written");

        let item = model::ExternalContentItem::new(model::ContentSourceId::new("local"), source);
        let source_item_id = item.id().clone();

        let content = crate::PreparedContentImport::new(
            model::ContentImportIntent::new(vec![item.id().clone()]),
            vec![item],
            model::ContentImportDestination::new("/var/lib/daia/content"),
        );

        let matching_realization_intent = model::ModelRealizationIntent::new(
            model::ModelRealizationId::new("model"),
            model::InferenceEngineId::ollama(),
            source_item_id,
        );

        let unmatched_realization_intent = model::ModelRealizationIntent::new(
            model::ModelRealizationId::new("missing-model"),
            model::InferenceEngineId::ollama(),
            model::ExternalContentItemId::new("missing-source"),
        );

        let target_root = temporary_directory.path().join("target");

        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        )
        .with_target_root(target_root.clone());

        executor
            .execute_operation(&InstallationOperation::ImportContent { content })
            .expect("content import should succeed");

        assert_eq!(
            std::fs::read(target_root.join("var/lib/daia/content/model.gguf"))
                .expect("imported content should exist"),
            b"model data"
        );

        assert_eq!(executor.imported_content().len(), 1);
        assert_eq!(
            executor.imported_content()[0].path(),
            target_root.join("var/lib/daia/content/model.gguf")
        );

        executor
            .execute_operation(&InstallationOperation::PersistApplianceState {
                root: target_root.clone(),
                profile_name: "desktop".to_owned(),
                model_realization_intents: vec![
                    matching_realization_intent,
                    unmatched_realization_intent,
                ],
            })
            .expect("appliance state persistence should succeed");

        let persisted_state = std::fs::read_to_string(target_root.join("var/lib/daia/state.json"))
            .expect("appliance state should be written beneath target root");

        let persisted_state: serde_json::Value =
            serde_json::from_str(&persisted_state).expect("appliance state should be valid JSON");

        assert_eq!(persisted_state["profile_name"], "desktop");

        let imported_content = persisted_state["imported_content"]
            .as_array()
            .expect("imported content should be an array");

        assert_eq!(imported_content.len(), 1);
        assert_eq!(
            imported_content[0]["source_item_id"],
            executor.imported_content()[0].source_item_id().as_str()
        );
        assert_eq!(
            imported_content[0]["path"],
            target_root
                .join("var/lib/daia/content/model.gguf")
                .to_string_lossy()
                .as_ref()
        );

        let model_realizations = persisted_state["model_realizations"]
            .as_array()
            .expect("model realizations should be an array");

        assert_eq!(
            model_realizations.len(),
            1,
            "only intents backed by successfully imported content should persist"
        );
        assert_eq!(model_realizations[0]["id"], "model");
        assert_eq!(model_realizations[0]["engine"], "ollama");
        assert_eq!(
            model_realizations[0]["content"]["source_item_id"],
            executor.imported_content()[0].source_item_id().as_str()
        );
        assert_eq!(
            model_realizations[0]["content"]["path"],
            target_root
                .join("var/lib/daia/content/model.gguf")
                .to_string_lossy()
                .as_ref()
        );
    }

    #[test]
    fn system_executor_implements_installation_executor() {
        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");

        let prepared = PreparedInstallation::new(
            intent,
            storage,
            Vec::new(),
            PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
        );

        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingCommandRunner);

        let error = InstallationExecutor::execute(&mut executor, &prepared)
            .expect_err("system installation should report command failure");

        assert_eq!(error.to_string(), "command failed");
    }

    #[test]
    fn identifies_installation_cleanup_operations() {
        assert!(
            InstallationOperation::CleanupTargetRuntime {
                root: "/target".into(),
            }
            .is_cleanup()
        );

        assert!(
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            }
            .is_cleanup()
        );

        assert!(
            !InstallationOperation::InstallBootloader {
                root: "/target".into(),
                device_path: "/dev/sdb".into(),
                firmware: InstallationFirmwareMode::Uefi,
            }
            .is_cleanup()
        );
    }

    #[test]
    fn installation_plan_unmounts_filesystems_after_mount_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 3,
            });

        let plan = InstallationPlan::new(vec![
            InstallationOperation::MountFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
                mounts: default_installation_mounts(),
            },
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            },
        ]);

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("mount failure should be reported");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["mkdir".to_owned(), "-p".to_owned(), "/target".to_owned()],
                vec![
                    "mount".to_owned(),
                    "/dev/sdb2".to_owned(),
                    "/target".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/boot/efi".to_owned(),
                ],
                vec!["umount".to_owned(), "/target/boot/efi".to_owned()],
                vec!["umount".to_owned(), "/target".to_owned()],
            ]
        );
    }

    #[test]
    fn system_executor_unmounts_bios_root_without_efi() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::UnmountFilesystems {
            mounts: super::installation_mounts_for_firmware(InstallationFirmwareMode::Bios),
        };

        executor
            .execute_operation(&operation)
            .expect("BIOS root filesystem unmount should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![vec!["umount".to_owned(), "/target".to_owned()]]
        );
    }

    #[test]
    fn system_executor_unmounts_installation_filesystems() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::UnmountFilesystems {
            mounts: default_installation_mounts(),
        };

        executor
            .execute_operation(&operation)
            .expect("filesystem unmount should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["umount".to_owned(), "/target/boot/efi".to_owned(),],
                vec!["umount".to_owned(), "/target".to_owned(),],
            ]
        );
    }
    #[test]
    fn system_executor_continues_filesystem_unmount_after_command_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 1,
            });

        let operation = InstallationOperation::UnmountFilesystems {
            mounts: default_installation_mounts(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("filesystem unmount should report command failure");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["umount".to_owned(), "/target/boot/efi".to_owned(),],
                vec!["umount".to_owned(), "/target".to_owned(),],
            ]
        );
    }

    #[test]
    fn system_executor_cleans_up_target_run_runtime_mount() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::CleanupTargetRuntime {
            root: "/target".into(),
        };

        executor
            .execute_operation(&operation)
            .expect("target runtime cleanup should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/run".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/dev".to_owned(),
                ],
            ]
        );
    }
    #[test]
    fn installation_plan_cleans_up_after_target_runtime_preparation_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 5,
            });

        let plan = InstallationPlan::new(vec![
            InstallationOperation::PrepareTargetRuntime {
                root: "/target".into(),
                firmware: InstallationFirmwareMode::Uefi,
            },
            InstallationOperation::CleanupTargetRuntime {
                root: "/target".into(),
            },
        ]);

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("target runtime preparation failure should be reported");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/dev".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/dev".to_owned(),
                    "/target/dev".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/dev/pts".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/dev/pts".to_owned(),
                    "/target/dev/pts".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/run".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/dev".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_continues_target_runtime_cleanup_after_command_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 1,
            });

        let operation = InstallationOperation::CleanupTargetRuntime {
            root: "/target".into(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("target runtime cleanup should report command failure");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/run".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/dev".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_prepares_bios_runtime_without_efi_variables() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::PrepareTargetRuntime {
            root: "/target".into(),
            firmware: InstallationFirmwareMode::Bios,
        };

        executor
            .execute_operation(&operation)
            .expect("BIOS runtime preparation should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/dev".to_owned()
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/dev".to_owned(),
                    "/target/dev".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/dev/pts".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/dev/pts".to_owned(),
                    "/target/dev/pts".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/proc".to_owned()
                ],
                vec![
                    "mount".to_owned(),
                    "-t".to_owned(),
                    "proc".to_owned(),
                    "proc".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/sys".to_owned()
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/sys".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/run".to_owned()
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/run".to_owned(),
                    "/target/run".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_prepares_target_runtime_mounts() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::PrepareTargetRuntime {
            root: "/target".into(),
            firmware: InstallationFirmwareMode::Uefi,
        };

        executor
            .execute_operation(&operation)
            .expect("target runtime preparation should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/dev".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/dev".to_owned(),
                    "/target/dev".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/dev/pts".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/dev/pts".to_owned(),
                    "/target/dev/pts".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "-t".to_owned(),
                    "proc".to_owned(),
                    "proc".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/sys".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/sys/firmware/efi/efivars".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/sys/firmware/efi/efivars".to_owned(),
                    "/target/sys/firmware/efi/efivars".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/run".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "--bind".to_owned(),
                    "/run".to_owned(),
                    "/target/run".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn installation_plan_cleans_up_after_bootloader_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 1,
            });

        let plan = InstallationPlan::new(vec![
            InstallationOperation::InstallBootloader {
                root: "/target".into(),
                device_path: "/dev/sdb".into(),
                firmware: InstallationFirmwareMode::Uefi,
            },
            InstallationOperation::CleanupTargetRuntime {
                root: "/target".into(),
            },
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            },
        ]);

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("bootloader failure should be reported");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                    "--removable".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/run".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/sys".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/proc".to_owned(),
                ],
                vec![
                    "umount".to_owned(),
                    "-R".to_owned(),
                    "/target/dev".to_owned(),
                ],
                vec!["umount".to_owned(), "/target/boot/efi".to_owned()],
                vec!["umount".to_owned(), "/target".to_owned()],
            ]
        );
    }

    #[test]
    fn system_executor_installs_bios_grub_on_selected_disk() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::InstallBootloader {
            root: "/target".into(),
            device_path: "/dev/sdb".into(),
            firmware: InstallationFirmwareMode::Bios,
        };

        executor
            .execute_operation(&operation)
            .expect("BIOS GRUB installation should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=i386-pc".to_owned(),
                    "/dev/sdb".to_owned(),
                ],
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "update-grub".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_stops_bootloader_installation_when_grub_install_fails() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 1,
            });

        let operation = InstallationOperation::InstallBootloader {
            root: "/target".into(),
            device_path: "/dev/sdb".into(),
            firmware: InstallationFirmwareMode::Uefi,
        };

        executor
            .execute_operation(&operation)
            .expect_err("grub-install failure should fail bootloader installation");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "sudo".to_owned(),
                "/usr/sbin/chroot".to_owned(),
                "/target".to_owned(),
                "grub-install".to_owned(),
                "--target=x86_64-efi".to_owned(),
                "--efi-directory=/boot/efi".to_owned(),
                "--bootloader-id=DAIA".to_owned(),
                "--removable".to_owned(),
            ]]
        );
    }

    #[test]
    fn system_executor_stops_when_uefi_registration_fails() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 2,
            });

        let operation = InstallationOperation::InstallBootloader {
            root: "/target".into(),
            device_path: "/dev/sdb".into(),
            firmware: InstallationFirmwareMode::Uefi,
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("UEFI registration failure should fail bootloader installation");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                    "--removable".to_owned(),
                ],
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_returns_update_grub_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 3,
            });

        let operation = InstallationOperation::InstallBootloader {
            root: "/target".into(),
            device_path: "/dev/sdb".into(),
            firmware: InstallationFirmwareMode::Uefi,
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("update-grub failure should fail bootloader installation");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                    "--removable".to_owned(),
                ],
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                ],
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "update-grub".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_runs_grub_install_in_target_root() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::InstallBootloader {
            root: "/target".into(),
            device_path: "/dev/sdb".into(),
            firmware: InstallationFirmwareMode::Uefi,
        };

        executor
            .execute_operation(&operation)
            .expect("bootloader installation should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                    "--removable".to_owned(),
                ],
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "grub-install".to_owned(),
                    "--target=x86_64-efi".to_owned(),
                    "--efi-directory=/boot/efi".to_owned(),
                    "--bootloader-id=DAIA".to_owned(),
                ],
                vec![
                    "sudo".to_owned(),
                    "/usr/sbin/chroot".to_owned(),
                    "/target".to_owned(),
                    "update-grub".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn finds_existing_installation_command() {
        assert!(installation_command_exists("sh"));
    }

    #[test]
    fn rejects_missing_installation_command() {
        assert!(!installation_command_exists(
            "daia-command-that-should-not-exist"
        ));
    }

    #[test]
    fn rejects_non_executable_installation_command() {
        use std::os::unix::fs::PermissionsExt;

        let directory = std::env::temp_dir().join(format!(
            "daia-installation-command-test-{}",
            std::process::id()
        ));

        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("existing test directory should be removed");
        }

        std::fs::create_dir(&directory).expect("test directory should be created");

        let command = directory.join("not-executable");

        std::fs::write(&command, "#!/bin/sh\nexit 0\n").expect("test command should be written");

        let mut permissions = std::fs::metadata(&command)
            .expect("test command metadata should be available")
            .permissions();

        permissions.set_mode(0o644);

        std::fs::set_permissions(&command, permissions)
            .expect("test command permissions should be set");

        assert!(!installation_command_exists_in_path(
            "not-executable",
            directory.as_os_str()
        ));

        std::fs::remove_dir_all(&directory).expect("test directory should be removed");
    }

    #[test]
    fn required_installation_commands_include_executor_dependencies() {
        assert_eq!(
            REQUIRED_INSTALLATION_COMMANDS,
            &[
                "wipefs",
                "parted",
                "mkfs.fat",
                "mkfs.ext4",
                "mkdir",
                "mount",
                "umount",
                "blkid",
                "sudo",
                "unsquashfs",
                "systemctl",
            ]
        );
    }

    #[test]
    fn installation_chroot_path_is_executable() {
        assert!(installation_command_path_is_executable(
            std::path::Path::new("/usr/sbin/chroot")
        ));
    }

    #[test]
    fn validates_available_installation_commands() {
        if REQUIRED_INSTALLATION_COMMANDS
            .iter()
            .all(|command| installation_command_exists(command))
        {
            validate_installation_commands()
                .expect("available installation commands should validate");
        }
    }

    #[test]
    fn command_in_root_constructs_chroot_command() {
        let command = command_in_root(
            std::path::Path::new("/target"),
            "example-command",
            &["--first", "value"],
        );

        let recorded = std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|value| value.to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert_eq!(
            recorded,
            vec![
                "sudo".to_owned(),
                "/usr/sbin/chroot".to_owned(),
                "/target".to_owned(),
                "example-command".to_owned(),
                "--first".to_owned(),
                "value".to_owned(),
            ]
        );
    }

    #[test]
    fn installation_plan_unmounts_filesystems_after_fstab_failure() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );

        let plan = InstallationPlan::new(vec![
            InstallationOperation::ConfigureFstab {
                device_path: "/dev/sdb".into(),
                partitions: vec![InstallationPartition::new(
                    InstallationPartitionRole::EfiSystem,
                    "fat32",
                    Some(512),
                )],
                mounts: default_installation_mounts(),
            },
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            },
        ]);

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("fstab failure should be reported");

        assert_eq!(error.to_string(), "root partition is missing");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["umount".to_owned(), "/target/boot/efi".to_owned()],
                vec!["umount".to_owned(), "/target".to_owned()],
            ]
        );

        assert!(executor.file_writer.writes.is_empty());
    }

    #[test]
    fn system_executor_does_not_write_fstab_for_missing_root_partition() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );

        let operation = InstallationOperation::ConfigureFstab {
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::EfiSystem,
                "fat32",
                Some(512),
            )],
            mounts: default_installation_mounts(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing root partition should fail fstab configuration");

        assert!(error.to_string().contains("root partition is missing"));
        assert!(executor.runner.commands.is_empty());
        assert!(executor.file_writer.writes.is_empty());
    }

    #[test]
    fn system_executor_does_not_write_fstab_when_uuid_lookup_fails() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            FailingCommandRunner,
            RecordingInstallationFileWriter::default(),
        );

        let operation = InstallationOperation::ConfigureFstab {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
            mounts: default_installation_mounts(),
        };

        executor
            .execute_operation(&operation)
            .expect_err("UUID lookup failure should fail fstab configuration");

        assert!(executor.file_writer.writes.is_empty());
    }

    #[test]
    fn system_executor_configures_bios_fstab_without_efi_uuid() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::with_outputs(vec![b"root-uuid\n".to_vec()]),
            RecordingInstallationFileWriter::default(),
        );

        let operation = InstallationOperation::ConfigureFstab {
            device_path: "/dev/sdb".into(),
            partitions: super::installation_partitions_for_firmware(
                super::InstallationFirmwareMode::Bios,
            ),
            mounts: super::installation_mounts_for_firmware(super::InstallationFirmwareMode::Bios),
        };

        executor
            .execute_operation(&operation)
            .expect("BIOS fstab configuration should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "blkid".to_owned(),
                "-s".to_owned(),
                "UUID".to_owned(),
                "-o".to_owned(),
                "value".to_owned(),
                "/dev/sdb2".to_owned(),
            ]]
        );

        assert_eq!(
            executor.file_writer.writes,
            vec![(
                PathBuf::from("/target/etc/fstab"),
                b"UUID=root-uuid\t/\text4\tdefaults\t0\t1\n".to_vec(),
            )]
        );
    }

    #[test]
    fn system_executor_configures_fstab_with_filesystem_uuids() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::with_outputs(vec![
                b"root-uuid\n".to_vec(),
                b"efi-uuid\n".to_vec(),
            ]),
            RecordingInstallationFileWriter::default(),
        );

        let operation = InstallationOperation::ConfigureFstab {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
            mounts: default_installation_mounts(),
        };

        executor
            .execute_operation(&operation)
            .expect("fstab configuration should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "blkid".to_owned(),
                    "-s".to_owned(),
                    "UUID".to_owned(),
                    "-o".to_owned(),
                    "value".to_owned(),
                    "/dev/sdb2".to_owned(),
                ],
                vec![
                    "blkid".to_owned(),
                    "-s".to_owned(),
                    "UUID".to_owned(),
                    "-o".to_owned(),
                    "value".to_owned(),
                    "/dev/sdb1".to_owned(),
                ],
            ]
        );

        assert_eq!(
            executor.file_writer.writes,
            vec![(
                PathBuf::from("/target/etc/fstab"),
                concat!(
                    "UUID=root-uuid\t/\text4\tdefaults\t0\t1\n",
                    "UUID=efi-uuid\t/boot/efi\tvfat\tumask=0077\t0\t2\n",
                )
                .as_bytes()
                .to_vec(),
            )]
        );
    }
    #[test]
    fn system_executor_writes_localization_beneath_target_root() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );

        executor
            .execute_operation(&InstallationOperation::ConfigureLocalization {
                root: PathBuf::from("/target"),
                localization: model::LocalizationConfiguration::new(
                    "hi",
                    "IN",
                    "hi_IN.UTF-8",
                    "us",
                ),
            })
            .expect("localization configuration should succeed");

        assert_eq!(
            executor.file_writer.writes,
            vec![
                (
                    PathBuf::from("/target/etc/locale.conf"),
                    b"LANG=hi_IN.UTF-8\n".to_vec(),
                ),
                (
                    PathBuf::from("/target/etc/default/keyboard"),
                    b"XKBLAYOUT=\"us\"\n".to_vec(),
                ),
            ]
        );
        assert!(executor.runner.commands.is_empty());
    }

    #[test]
    fn system_executor_rejects_invalid_localization_without_writes() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );

        let error = executor
            .execute_operation(&InstallationOperation::ConfigureLocalization {
                root: PathBuf::from("/target"),
                localization: model::LocalizationConfiguration::new(
                    "en",
                    "US",
                    "en_US.UTF-8",
                    "us\\nBAD=1",
                ),
            })
            .expect_err("unsafe keyboard identifier should be rejected");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(executor.file_writer.writes.is_empty());
    }

    #[test]
    fn system_executor_rejects_unsafe_localization_root() {
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );

        let error = executor
            .execute_operation(&InstallationOperation::ConfigureLocalization {
                root: PathBuf::from("/"),
                localization: model::LocalizationConfiguration::new(
                    "en",
                    "US",
                    "en_US.UTF-8",
                    "us",
                ),
            })
            .expect_err("host root must not be accepted");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(executor.file_writer.writes.is_empty());
    }

    #[test]
    fn system_executor_rejects_symlinked_localization_destination() {
        use std::os::unix::fs::symlink;

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");
        let root = temporary_directory.path().join("target");
        let default_directory = root.join("etc/default");

        std::fs::create_dir_all(&default_directory)
            .expect("localization directory should be created");

        let outside_file = temporary_directory.path().join("outside-locale");
        std::fs::write(&outside_file, b"original").expect("outside file should be created");

        symlink(&outside_file, default_directory.join("locale"))
            .expect("localization symlink should be created");

        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );
        executor.target_root = root.clone();

        let error = executor
            .execute_operation(&InstallationOperation::ConfigureLocalization {
                root,
                localization: model::LocalizationConfiguration::new(
                    "en",
                    "US",
                    "en_US.UTF-8",
                    "us",
                ),
            })
            .expect_err("symlinked locale destination must be rejected");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(executor.file_writer.writes.is_empty());
        assert_eq!(
            std::fs::read(&outside_file).expect("outside file should remain readable"),
            b"original"
        );
    }

    #[test]
    fn localization_timezone_installs_selected_zone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("target");
        std::fs::create_dir_all(root.join("etc/default")).unwrap();
        std::fs::create_dir_all(root.join("usr/share/zoneinfo/Asia")).unwrap();
        std::fs::write(root.join("usr/share/zoneinfo/Asia/Kolkata"), b"TZif2").unwrap();
        let outside = tmp.path().join("outside");
        std::fs::write(&outside, b"safe").unwrap();
        let local = root.join("etc/localtime");
        std::os::unix::fs::symlink(&outside, &local).unwrap();
        let mut exec = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(), super::SystemInstallationFileWriter,
        );
        exec.target_root = root.clone();
        exec.execute_operation(&InstallationOperation::ConfigureLocalization {
            root,
            localization: model::LocalizationConfiguration::new("en", "IN", "en_IN.UTF-8", "us")
                .with_timezone("Asia/Kolkata").unwrap(),
        }).unwrap();
        assert_eq!(std::fs::read_link(&local).unwrap(), PathBuf::from("../usr/share/zoneinfo/Asia/Kolkata"));
        assert_eq!(std::fs::read(&local).unwrap(), b"TZif2");
        assert_eq!(std::fs::read(&outside).unwrap(), b"safe");
    }

    #[test]
    fn localization_timezone_rejects_invalid_targets() {
        use super::InstallationFileWriter;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("target");
        let db = root.join("usr/share/zoneinfo");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::create_dir_all(root.join("etc")).unwrap();
        let local = root.join("etc/localtime");
        std::fs::write(&local, b"old").unwrap();
        std::fs::write(db.join("Bad"), b"junk").unwrap();
        let outside = tmp.path().join("outside");
        std::fs::write(&outside, b"TZif2").unwrap();
        std::os::unix::fs::symlink(&outside, db.join("Escape")).unwrap();
        let mut writer = super::SystemInstallationFileWriter;
        for zone in ["Missing", "Bad", "Escape", "../UTC", "/etc/passwd"] {
            assert!(writer.write_timezone(&root, zone).is_err());
            assert_eq!(std::fs::read(&local).unwrap(), b"old");
        }
    }

    #[test]
    fn localization_accepts_debian_compatibility_link() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("target");
        std::fs::create_dir_all(root.join("etc/default")).unwrap();
        let alias = root.join("etc/default/locale");
        std::os::unix::fs::symlink("../locale.conf", &alias).unwrap();
        let mut executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            super::SystemInstallationFileWriter,
        );
        executor.target_root = root.clone();
        executor
            .execute_operation(&InstallationOperation::ConfigureLocalization {
                root: root.clone(),
                localization: model::LocalizationConfiguration::new("en", "IN", "en_IN.UTF-8", "us"),
            })
            .unwrap();
        assert_eq!(std::fs::read_link(&alias).unwrap(), PathBuf::from("../locale.conf"));
        assert_eq!(std::fs::read_to_string(&alias).unwrap(), "LANG=en_IN.UTF-8\n");
        assert!(root.join("etc/default/keyboard").is_file());
    }

    #[test]
    fn production_localization_writer_writes_inside_target() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        std::fs::create_dir_all(root.join("etc/default")).expect("create target directories");

        let mut writer = super::SystemInstallationFileWriter;
        writer
            .write_localization(
                &root,
                std::path::Path::new("etc/locale.conf"),
                b"LANG=en_US.UTF-8\n",
            )
            .expect("secure locale write");

        assert_eq!(
            std::fs::read(root.join("etc/locale.conf")).expect("read installed locale"),
            b"LANG=en_US.UTF-8\n"
        );
    }

    #[test]
    fn production_localization_writer_rejects_destination_symlink() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        std::fs::create_dir_all(root.join("etc/default")).expect("create target directories");

        let outside = temporary.path().join("outside");
        std::fs::write(&outside, b"original").expect("create outside file");
        symlink(&outside, root.join("etc/locale.conf")).expect("create destination symlink");

        let mut writer = super::SystemInstallationFileWriter;
        assert!(
            writer
                .write_localization(
                    &root,
                    std::path::Path::new("etc/locale.conf"),
                    b"changed",
                )
                .is_err(),
            "symlinked destination must be rejected"
        );

        assert_eq!(
            std::fs::read(&outside).expect("read outside file"),
            b"original"
        );
    }

    #[test]
    fn production_localization_writer_rejects_parent_symlink() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        let outside_directory = temporary.path().join("outside");
        std::fs::create_dir_all(&root).expect("create target etc");
        std::fs::create_dir_all(&outside_directory).expect("create outside directory");

        symlink(&outside_directory, root.join("etc")).expect("create parent symlink");

        let mut writer = super::SystemInstallationFileWriter;
        assert!(
            writer
                .write_localization(
                    &root,
                    std::path::Path::new("etc/locale.conf"),
                    b"changed",
                )
                .is_err(),
            "symlinked parent must be rejected"
        );

        assert!(!outside_directory.join("locale.conf").exists());
    }

    #[test]
    fn production_localization_writer_rejects_directory_destination() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");

        std::fs::create_dir_all(root.join("etc/locale.conf"))
            .expect("create directory at locale destination");

        let mut writer = super::SystemInstallationFileWriter;
        let result = writer.write_localization(
            &root,
            std::path::Path::new("etc/locale.conf"),
            b"LANG=en_US.UTF-8\n",
        );

        assert!(result.is_err(), "directory destination must be rejected");
        assert!(root.join("etc/locale.conf").is_dir());
    }

    #[test]
    fn production_localization_writer_replaces_existing_file() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        let destination = root.join("etc/locale.conf");

        std::fs::create_dir_all(destination.parent().expect("parent directory"))
            .expect("create target directories");
        std::fs::write(&destination, b"LANG=old\n").expect("create existing locale file");

        let mut writer = super::SystemInstallationFileWriter;
        writer
            .write_localization(
                &root,
                std::path::Path::new("etc/locale.conf"),
                b"LANG=en_US.UTF-8\n",
            )
            .expect("replace existing locale");

        assert_eq!(
            std::fs::read(&destination).expect("read replaced locale"),
            b"LANG=en_US.UTF-8\n"
        );
    }

    #[test]
    fn production_localization_writer_atomically_replaces_existing_file() {
        use std::io::{Read, Seek, SeekFrom};

        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        let destination = root.join("etc/locale.conf");

        std::fs::create_dir_all(destination.parent().expect("parent directory"))
            .expect("create target directories");
        std::fs::write(&destination, b"LANG=old\n").expect("create existing locale file");

        let mut original_file = std::fs::File::open(&destination).expect("open original file");

        let mut writer = super::SystemInstallationFileWriter;
        writer
            .write_localization(
                &root,
                std::path::Path::new("etc/locale.conf"),
                b"LANG=en_US.UTF-8\n",
            )
            .expect("replace locale");

        assert_eq!(
            std::fs::read(&destination).expect("read replacement"),
            b"LANG=en_US.UTF-8\n"
        );

        original_file
            .seek(SeekFrom::Start(0))
            .expect("rewind original file");

        let mut original_contents = Vec::new();
        original_file
            .read_to_end(&mut original_contents)
            .expect("read original file descriptor");

        assert_eq!(
            original_contents, b"LANG=old\n",
            "replacement must not modify the original inode"
        );
    }

    #[test]
    fn production_localization_writer_preserves_external_hardlink() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("target");
        let destination = root.join("etc/locale.conf");
        let external = temporary.path().join("external-locale");

        std::fs::create_dir_all(destination.parent().expect("parent"))
            .expect("create target directories");
        std::fs::write(&external, b"LANG=external\n").expect("create external file");
        std::fs::hard_link(&external, &destination).expect("create hard link");

        let mut writer = super::SystemInstallationFileWriter;
        writer
            .write_localization(
                &root,
                std::path::Path::new("etc/locale.conf"),
                b"LANG=en_US.UTF-8\n",
            )
            .expect("replace localization file");

        assert_eq!(
            std::fs::read(&destination).expect("read replacement"),
            b"LANG=en_US.UTF-8\n"
        );
        assert_eq!(
            std::fs::read(&external).expect("read external file"),
            b"LANG=external\n",
            "atomic replacement must not modify external hard links"
        );
    }

    #[test]
    fn system_executor_accepts_recording_file_writer_dependency() {
        let executor = SystemInstallationOperationExecutor::with_all_dependencies(
            RecordingCommandRunner::default(),
            RecordingInstallationFileWriter::default(),
        );

        assert!(executor.file_writer.writes.is_empty());
    }

    #[test]
    fn installation_fstab_rejects_missing_efi_mount() {
        let mounts = vec![InstallationMount::new(
            InstallationPartitionRole::Root,
            "/target",
        )];

        let error = installation_fstab("root-uuid", Some("efi-uuid"), &mounts)
            .expect_err("missing EFI mount should fail");

        assert!(error.to_string().contains("EFI mount is missing"));
    }

    #[test]
    fn installed_mount_point_converts_target_root_to_root() {
        let mount = InstallationMount::new(InstallationPartitionRole::Root, "/target");

        assert_eq!(
            installed_mount_point(&mount).expect("root mount should convert"),
            PathBuf::from("/")
        );
    }

    #[test]
    fn installed_mount_point_strips_target_prefix() {
        let mount =
            InstallationMount::new(InstallationPartitionRole::EfiSystem, "/target/boot/efi");

        assert_eq!(
            installed_mount_point(&mount).expect("EFI mount should convert"),
            PathBuf::from("/boot/efi")
        );
    }

    #[test]
    fn installation_fstab_supports_bios_root_only() {
        let mounts = super::installation_mounts_for_firmware(super::InstallationFirmwareMode::Bios);

        let fstab =
            installation_fstab("root-uuid", None, &mounts).expect("BIOS fstab should be generated");

        assert_eq!(fstab, "UUID=root-uuid\t/\text4\tdefaults\t0\t1\n",);
    }

    #[test]
    fn installation_fstab_uses_filesystem_uuids() {
        let fstab = installation_fstab(
            "root-uuid",
            Some("efi-uuid"),
            &default_installation_mounts(),
        )
        .expect("fstab should be generated");

        assert_eq!(
            fstab,
            concat!(
                "UUID=root-uuid\t/\text4\tdefaults\t0\t1\n",
                "UUID=efi-uuid\t/boot/efi\tvfat\tumask=0077\t0\t2\n",
            )
        );
    }

    #[test]
    fn filesystem_uuid_reads_uuid_with_blkid() {
        let mut runner = RecordingCommandRunner::with_outputs(vec![b"root-uuid\n".to_vec()]);

        let uuid = filesystem_uuid(&mut runner, std::path::Path::new("/dev/sdb2"))
            .expect("filesystem UUID should be discovered");

        assert_eq!(uuid, "root-uuid");

        assert_eq!(
            runner.commands,
            vec![vec![
                "blkid".to_owned(),
                "-s".to_owned(),
                "UUID".to_owned(),
                "-o".to_owned(),
                "value".to_owned(),
                "/dev/sdb2".to_owned(),
            ]]
        );
    }

    #[test]
    fn filesystem_uuid_returns_command_failure() {
        let mut runner = FailingCommandRunner;

        let error = filesystem_uuid(&mut runner, std::path::Path::new("/dev/sdb2"))
            .expect_err("blkid failure should be returned");

        assert!(error.to_string().contains("command failed"));
    }

    #[test]
    fn filesystem_uuid_rejects_empty_output() {
        let mut runner = RecordingCommandRunner::with_outputs(vec![b"\n".to_vec()]);

        let error = filesystem_uuid(&mut runner, std::path::Path::new("/dev/sdb2"))
            .expect_err("empty UUID should fail");

        assert!(error.to_string().contains("filesystem UUID is missing"));
    }

    #[test]
    fn recording_command_runner_returns_command_output() {
        let mut runner = RecordingCommandRunner::with_outputs(vec![b"root-uuid\n".to_vec()]);

        let mut command = Command::new("blkid");
        command
            .arg("-s")
            .arg("UUID")
            .arg("-o")
            .arg("value")
            .arg("/dev/sdb2");

        let output = runner
            .output(&mut command)
            .expect("recording runner should return command output");

        assert_eq!(output, b"root-uuid\n");

        assert_eq!(
            runner.commands,
            vec![vec![
                "blkid".to_owned(),
                "-s".to_owned(),
                "UUID".to_owned(),
                "-o".to_owned(),
                "value".to_owned(),
                "/dev/sdb2".to_owned(),
            ]]
        );
    }

    #[test]
    fn installation_plan_configures_identity_after_fstab_before_unmount() {
        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");

        let installation = PreparedInstallation::new(
            intent,
            storage,
            Vec::new(),
            PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
        );

        let identity = model::ApplianceIdentity::new("daia", "home.arpa");

        let prepared = super::PreparedApplianceInstallation::new(
            installation,
            crate::PreparedContentImport::new(
                model::ContentImportIntent::new(Vec::new()),
                Vec::new(),
                model::ContentImportDestination::new("/var/lib/daia/content"),
            ),
            Vec::new(),
        )
        .with_appliance_identity(Some(identity.clone()));

        let plan = prepared.installation_plan();
        let operations = plan.operations();

        let position = |predicate: fn(&InstallationOperation) -> bool| {
            operations
                .iter()
                .position(predicate)
                .expect("required installation operation")
        };

        let image = position(|op| matches!(op, InstallationOperation::InstallSystemImage { .. }));

        let fstab = position(|op| matches!(op, InstallationOperation::ConfigureFstab { .. }));

        let identity_position =
            position(|op| matches!(op, InstallationOperation::ConfigureApplianceIdentity { .. }));

        let persist =
            position(|op| matches!(op, InstallationOperation::PersistApplianceState { .. }));

        let unmount = position(|op| matches!(op, InstallationOperation::UnmountFilesystems { .. }));

        assert!(image < fstab);
        assert!(fstab < identity_position);
        assert!(identity_position < persist);
        assert!(persist < unmount);

        match &operations[identity_position] {
            InstallationOperation::ConfigureApplianceIdentity {
                root,
                identity: planned_identity,
            } => {
                assert_eq!(root.as_path(), std::path::Path::new("/target"));
                assert_eq!(planned_identity, &identity);
            }
            _ => panic!("expected appliance identity operation"),
        }

        assert_eq!(
            operations
                .iter()
                .filter(|op| matches!(op, InstallationOperation::ConfigureApplianceIdentity { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn prepared_installation_defaults_to_unevaluated_gpu() {
        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");

        let prepared = PreparedInstallation::new(
            intent,
            storage,
            Vec::new(),
            PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
        );

        assert_eq!(
            prepared.gpu_driver_decision(),
            crate::GpuDriverDecision::NotEvaluated
        );
    }

    #[test]
    fn prepared_installation_preserves_explicit_gpu_decision() {
        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");

        let prepared = PreparedInstallation::new(
            intent,
            storage,
            Vec::new(),
            PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
        )
        .with_gpu_driver_decision(crate::GpuDriverDecision::EvaluateNvidiaDriver);

        assert_eq!(
            prepared.gpu_driver_decision(),
            crate::GpuDriverDecision::EvaluateNvidiaDriver
        );
    }

    #[test]
    fn installation_plan_selects_bios_layout_and_bootloader() {
        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );
        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");
        let prepared = PreparedInstallation::new(
            intent,
            storage,
            Vec::new(),
            PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
        );

        let plan = prepared.installation_plan_for_firmware(InstallationFirmwareMode::Bios);
        let partitions =
            super::installation_partitions_for_firmware(InstallationFirmwareMode::Bios);
        let mounts = super::installation_mounts_for_firmware(InstallationFirmwareMode::Bios);

        assert!(plan.operations().iter().any(|operation| matches!(
            operation,
            InstallationOperation::PartitionDisk {
                partitions: actual,
                ..
            } if actual == &partitions
        )));
        assert!(plan.operations().iter().any(|operation| matches!(
            operation,
            InstallationOperation::MountFilesystems {
                partitions: actual_partitions,
                mounts: actual_mounts,
                ..
            } if actual_partitions == &partitions && actual_mounts == &mounts
        )));
        assert!(plan.operations().iter().any(|operation| matches!(
            operation,
            InstallationOperation::PrepareTargetRuntime {
                firmware: InstallationFirmwareMode::Bios,
                ..
            }
        )));
        assert!(plan.operations().iter().any(|operation| matches!(
            operation,
            InstallationOperation::InstallBootloader {
                firmware: InstallationFirmwareMode::Bios,
                device_path,
                ..
            } if device_path == &PathBuf::from("/dev/sdb")
        )));
        assert!(plan.operations().iter().any(|operation| matches!(
            operation,
            InstallationOperation::UnmountFilesystems {
                mounts: actual,
            } if actual == &mounts
        )));
    }

    #[test]
    fn installation_plan_carries_system_image() {
        let image = PathBuf::from("/run/live/medium/live/filesystem.squashfs");

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");

        let prepared = PreparedInstallation::new(intent, storage, Vec::new(), image.clone());

        let plan = prepared.installation_plan();

        let image_operation = plan
            .operations()
            .iter()
            .find_map(|operation| match operation {
                InstallationOperation::InstallSystemImage { root, image } => Some((root, image)),
                _ => None,
            })
            .expect("installation plan should contain system image operation");

        assert_eq!(image_operation.0, std::path::Path::new("/target"));
        assert_eq!(image_operation.1, &image);
    }

    #[test]
    fn system_executor_rejects_missing_efi_partition_before_mounting() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::Root,
                "ext4",
                None,
            )],
            mounts: default_installation_mounts(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing EFI partition should fail");

        assert!(
            error
                .to_string()
                .contains("installation requires exactly one firmware boot partition")
        );
        assert!(executor.runner.commands.is_empty());
    }

    #[test]
    fn system_executor_rejects_missing_root_partition_before_mounting() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::EfiSystem,
                "fat32",
                Some(512),
            )],
            mounts: default_installation_mounts(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing root partition should fail");

        assert!(error.to_string().contains("root partition is missing"));
        assert!(executor.runner.commands.is_empty());
    }

    #[test]
    fn system_executor_mounts_custom_partition_order() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![
                InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
                InstallationPartition::new(
                    InstallationPartitionRole::EfiSystem,
                    "fat32",
                    Some(512),
                ),
            ],
            mounts: default_installation_mounts(),
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept command");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["mkdir".to_owned(), "-p".to_owned(), "/target".to_owned(),],
                vec![
                    "mount".to_owned(),
                    "/dev/sdb1".to_owned(),
                    "/target".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/boot/efi".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "/dev/sdb2".to_owned(),
                    "/target/boot/efi".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_rejects_missing_root_mount_before_execution() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
            mounts: vec![InstallationMount::new(
                InstallationPartitionRole::EfiSystem,
                "/target/boot/efi",
            )],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing root mount should fail");

        assert!(error.to_string().contains("root mount is missing"));
        assert!(executor.runner.commands.is_empty());
    }

    #[test]
    fn system_executor_rejects_missing_efi_mount_before_execution() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
            mounts: vec![InstallationMount::new(
                InstallationPartitionRole::Root,
                "/target",
            )],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing EFI mount should fail");

        assert!(error.to_string().contains("EFI mount is missing"));
        assert!(executor.runner.commands.is_empty());
    }

    #[test]
    fn default_layout_places_root_on_second_partition() {
        let root_partition_number = default_installation_partitions()
            .iter()
            .position(|partition| partition.role() == InstallationPartitionRole::Root)
            .map(|index| index + 1);

        assert_eq!(root_partition_number, Some(2));
    }

    #[test]
    fn system_executor_mounts_only_root_filesystem_for_bios() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: super::installation_partitions_for_firmware(
                super::InstallationFirmwareMode::Bios,
            ),
            mounts: super::installation_mounts_for_firmware(super::InstallationFirmwareMode::Bios),
        };

        executor
            .execute_operation(&operation)
            .expect("BIOS root filesystem mount should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["mkdir".to_owned(), "-p".to_owned(), "/target".to_owned(),],
                vec![
                    "mount".to_owned(),
                    "/dev/sdb2".to_owned(),
                    "/target".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_creates_mount_points_and_mounts_filesystems() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::MountFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
            mounts: default_installation_mounts(),
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept command");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec!["mkdir".to_owned(), "-p".to_owned(), "/target".to_owned(),],
                vec![
                    "mount".to_owned(),
                    "/dev/sdb2".to_owned(),
                    "/target".to_owned(),
                ],
                vec![
                    "mkdir".to_owned(),
                    "-p".to_owned(),
                    "/target/boot/efi".to_owned(),
                ],
                vec![
                    "mount".to_owned(),
                    "/dev/sdb1".to_owned(),
                    "/target/boot/efi".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn bios_installation_mounts_define_root_only() {
        let mounts = super::installation_mounts_for_firmware(super::InstallationFirmwareMode::Bios);

        assert_eq!(
            mounts,
            vec![InstallationMount::new(
                InstallationPartitionRole::Root,
                "/target",
            )]
        );
    }

    #[test]
    fn default_installation_mounts_define_root_and_efi() {
        let mounts = default_installation_mounts();

        assert_eq!(mounts.len(), 2);

        assert_eq!(mounts[0].role(), InstallationPartitionRole::Root);
        assert_eq!(mounts[0].mount_point(), std::path::Path::new("/target"));

        assert_eq!(mounts[1].role(), InstallationPartitionRole::EfiSystem);
        assert_eq!(
            mounts[1].mount_point(),
            std::path::Path::new("/target/boot/efi")
        );
    }

    #[test]
    fn system_executor_rejects_zero_efi_partition_size() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: vec![
                InstallationPartition::new(InstallationPartitionRole::EfiSystem, "fat32", Some(0)),
                InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
            ],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("zero-sized EFI partition should fail");

        assert!(
            error
                .to_string()
                .contains("EFI partition size must be greater than zero")
        );
    }

    #[test]
    fn system_executor_rejects_efi_partition_without_size() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: vec![
                InstallationPartition::new(InstallationPartitionRole::EfiSystem, "fat32", None),
                InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
            ],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("EFI partition without size should fail");

        assert!(error.to_string().contains("EFI partition size is missing"));
    }

    #[test]
    fn system_executor_rejects_partition_layout_without_efi() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::Root,
                "ext4",
                None,
            )],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing EFI partition should fail");

        assert!(
            error
                .to_string()
                .contains("installation requires exactly one firmware boot partition")
        );
    }

    #[test]
    fn system_executor_rejects_partition_layout_without_root() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::EfiSystem,
                "fat32",
                Some(512),
            )],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing root partition should fail");

        assert!(error.to_string().contains("root partition is missing"));
    }

    #[test]
    fn system_executor_rejects_missing_efi_partition() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::Root,
                "ext4",
                None,
            )],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing EFI partition should fail");

        assert!(
            error
                .to_string()
                .contains("installation requires exactly one firmware boot partition")
        );
    }

    #[test]
    fn system_executor_rejects_missing_root_partition() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![InstallationPartition::new(
                InstallationPartitionRole::EfiSystem,
                "fat32",
                Some(512),
            )],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("missing root partition should fail");

        assert!(error.to_string().contains("root partition is missing"));
    }
    #[test]
    fn system_executor_rejects_unsupported_efi_filesystem() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![
                InstallationPartition::new(InstallationPartitionRole::EfiSystem, "ext4", Some(512)),
                InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
            ],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("unsupported EFI filesystem should fail");

        assert!(error.to_string().contains("unsupported EFI filesystem"));
    }

    #[test]
    fn system_executor_rejects_unsupported_root_filesystem() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: vec![
                InstallationPartition::new(
                    InstallationPartitionRole::EfiSystem,
                    "fat32",
                    Some(512),
                ),
                InstallationPartition::new(InstallationPartitionRole::Root, "xfs", None),
            ],
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("unsupported root filesystem should fail");

        assert!(error.to_string().contains("unsupported root filesystem"));
    }
    #[test]
    fn system_executor_returns_efi_filesystem_command_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingCommandRunner);

        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("EFI filesystem creation should return command failure");

        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn system_executor_returns_root_filesystem_command_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingAtCommandRunner {
                commands: Vec::new(),
                fail_at: 2,
            });

        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("root filesystem creation should return command failure");

        assert_eq!(error.to_string(), "command failed");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "mkfs.fat".to_owned(),
                    "-F".to_owned(),
                    "32".to_owned(),
                    "/dev/sdb1".to_owned(),
                ],
                vec![
                    "mkfs.ext4".to_owned(),
                    "-F".to_owned(),
                    "/dev/sdb2".to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn system_executor_creates_only_root_filesystem_for_bios() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: super::installation_partitions_for_firmware(
                super::InstallationFirmwareMode::Bios,
            ),
        };

        executor
            .execute_operation(&operation)
            .expect("BIOS filesystem creation should succeed");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "mkfs.ext4".to_owned(),
                "-F".to_owned(),
                "/dev/sdb2".to_owned(),
            ]]
        );
    }

    #[test]
    fn system_executor_creates_efi_and_root_filesystems() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::CreateFilesystems {
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept command");

        assert_eq!(
            executor.runner.commands,
            vec![
                vec![
                    "mkfs.fat".to_owned(),
                    "-F".to_owned(),
                    "32".to_owned(),
                    "/dev/sdb1".to_owned(),
                ],
                vec![
                    "mkfs.ext4".to_owned(),
                    "-F".to_owned(),
                    "/dev/sdb2".to_owned(),
                ],
            ]
        );
    }
    #[test]
    fn builds_partition_path_for_sd_device() {
        assert_eq!(
            partition_device_path(std::path::Path::new("/dev/sdb"), 1),
            std::path::PathBuf::from("/dev/sdb1")
        );
    }

    #[test]
    fn builds_partition_path_for_nvme_device() {
        assert_eq!(
            partition_device_path(std::path::Path::new("/dev/nvme0n1"), 2),
            std::path::PathBuf::from("/dev/nvme0n1p2")
        );
    }

    #[test]
    fn installation_partition_describes_role_and_filesystem() {
        let partition =
            InstallationPartition::new(InstallationPartitionRole::EfiSystem, "fat32", Some(512));

        assert_eq!(partition.role(), InstallationPartitionRole::EfiSystem);
        assert_eq!(partition.filesystem(), "fat32");
        assert_eq!(partition.size_mib(), Some(512));
    }

    #[test]
    fn installation_partition_can_use_remaining_space() {
        let partition = InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None);

        assert_eq!(partition.role(), InstallationPartitionRole::Root);
        assert_eq!(partition.filesystem(), "ext4");
        assert_eq!(partition.size_mib(), None);
    }

    #[test]
    fn default_installation_partitions_define_efi_and_root() {
        let partitions = default_installation_partitions();

        assert_eq!(partitions.len(), 2);

        assert_eq!(partitions[0].role(), InstallationPartitionRole::EfiSystem);
        assert_eq!(partitions[0].filesystem(), "fat32");
        assert_eq!(partitions[0].size_mib(), Some(512));

        assert_eq!(partitions[1].role(), InstallationPartitionRole::Root);
        assert_eq!(partitions[1].filesystem(), "ext4");
        assert_eq!(partitions[1].size_mib(), None);
    }

    #[test]
    fn process_command_runner_does_not_inherit_standard_input() {
        let input = tempfile::NamedTempFile::new().expect("create input fixture");
        std::fs::write(input.path(), b"unexpected-input\n").expect("write input fixture");

        let mut runner = ProcessInstallationCommandRunner;
        let mut command = Command::new("/bin/sh");

        command
            .arg("-c")
            .arg("if IFS= read -r line; then exit 1; else exit 0; fi")
            .stdin(std::fs::File::open(input.path()).expect("open input fixture"));

        runner
            .status(&mut command)
            .expect("installation runner must override inherited standard input");
    }

    #[test]
    fn process_command_runner_accepts_successful_command() {
        let mut runner = ProcessInstallationCommandRunner;
        let mut command = Command::new("true");

        runner
            .status(&mut command)
            .expect("successful command should succeed");
    }

    #[test]
    fn process_command_runner_rejects_unsuccessful_command() {
        let mut runner = ProcessInstallationCommandRunner;
        let mut command = Command::new("false");

        runner
            .status(&mut command)
            .expect_err("unsuccessful command should fail");
    }

    #[test]
    fn creates_system_executor_with_command_runner() {
        let executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        assert!(executor.runner.commands.is_empty());
    }
    struct ControlledStorageInspector {
        discovered: Vec<DiscoveredStorage>,
        fail: bool,
    }

    impl inspector::StorageInspector for ControlledStorageInspector {
        fn inspect(&self) -> Result<Vec<DiscoveredStorage>, inspector::StorageInspectError> {
            if self.fail {
                return Err(inspector::StorageInspectError::Io(io::Error::other(
                    "simulated inspection failure",
                )));
            }

            Ok(self.discovered.clone())
        }
    }

    #[test]
    fn destructive_operations_issue_no_commands_for_unsafe_storage() {
        use model::StorageKind;

        let safe = DiscoveredStorage::new("serial:test-disk", StorageKind::Secondary, "/dev/sdb");

        let cases = [
            ("missing disk", vec![], false, "serial:test-disk"),
            (
                "duplicate identity",
                vec![safe.clone(), safe.clone()],
                false,
                "serial:test-disk",
            ),
            (
                "changed path",
                vec![DiscoveredStorage::new(
                    "serial:test-disk",
                    StorageKind::Secondary,
                    "/dev/sdc",
                )],
                false,
                "serial:test-disk",
            ),
            (
                "system disk",
                vec![DiscoveredStorage::new(
                    "serial:test-disk",
                    StorageKind::System,
                    "/dev/sdb",
                )],
                false,
                "serial:test-disk",
            ),
            (
                "path identity mismatch",
                vec![DiscoveredStorage::new(
                    "path:/dev/sdc",
                    StorageKind::Secondary,
                    "/dev/sdb",
                )],
                false,
                "path:/dev/sdc",
            ),
            ("inspection failure", vec![safe], true, "serial:test-disk"),
        ];

        for (name, discovered, fail, identity) in cases {
            for partition_disk in [false, true] {
                let executor = SystemInstallationOperationExecutor::with_dependencies(
                    RecordingCommandRunner::default(),
                );

                // Replace the test inspector with a controlled inspector.
                let mut executor = SystemInstallationOperationExecutor {
                    runner: executor.runner,
                    storage_inspector: ControlledStorageInspector {
                        discovered: discovered.clone(),
                        fail,
                    },
                    file_writer: executor.file_writer,
                    target_root: executor.target_root,
                    runtime_payload_directory: executor.runtime_payload_directory,
                    imported_content: executor.imported_content,
                    root_password: executor.root_password,
                    ssh_enabled: false,
                    administrator_password: executor.administrator_password,
                };

                let operation = if partition_disk {
                    InstallationOperation::PartitionDisk {
                        storage_id: DiscoveredStorageId::new(identity),
                        device_path: "/dev/sdb".into(),
                        partitions: default_installation_partitions(),
                    }
                } else {
                    InstallationOperation::PrepareDisk {
                        storage_id: DiscoveredStorageId::new(identity),
                        device_path: "/dev/sdb".into(),
                    }
                };

                let result = executor.execute_operation(&operation);

                assert!(
                    result.is_err(),
                    "{name}: unsafe operation unexpectedly succeeded"
                );

                assert!(
                    executor.runner.commands.is_empty(),
                    "{name}: destructive command was issued: {:?}",
                    executor.runner.commands
                );
            }
        }
    }

    #[test]
    fn system_executor_sends_wipefs_command_for_prepare_disk() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PrepareDisk {
            storage_id: DiscoveredStorageId::new("serial:usb-disk"),
            device_path: "/dev/sdb".into(),
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept command");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "wipefs".to_owned(),
                "--all".to_owned(),
                "/dev/sdb".to_owned(),
            ]]
        );
    }
    #[test]
    fn system_executor_returns_prepare_disk_command_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingCommandRunner);
        let operation = InstallationOperation::PrepareDisk {
            storage_id: DiscoveredStorageId::new("serial:usb-disk"),
            device_path: "/dev/sdb".into(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("prepare disk should return command failure");

        assert_eq!(error.kind(), io::ErrorKind::Other);
    }
    #[test]
    fn system_executor_returns_partition_disk_command_failure() {
        let mut executor =
            SystemInstallationOperationExecutor::with_dependencies(FailingCommandRunner);

        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
        };

        let error = executor
            .execute_operation(&operation)
            .expect_err("partition disk should return command failure");

        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn system_executor_sends_bios_grub_parted_command() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );

        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: super::installation_partitions_for_firmware(
                super::InstallationFirmwareMode::Bios,
            ),
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept BIOS partition command");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "parted".to_owned(),
                "--script".to_owned(),
                "/dev/sdb".to_owned(),
                "mklabel".to_owned(),
                "gpt".to_owned(),
                "mkpart".to_owned(),
                "primary".to_owned(),
                "1MiB".to_owned(),
                "3MiB".to_owned(),
                "set".to_owned(),
                "1".to_owned(),
                "bios_grub".to_owned(),
                "on".to_owned(),
                "mkpart".to_owned(),
                "primary".to_owned(),
                "ext4".to_owned(),
                "3MiB".to_owned(),
                "100%".to_owned(),
            ]]
        );
    }

    #[test]
    fn system_executor_sends_parted_command_for_partition_disk() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: default_installation_partitions(),
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept command");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "parted".to_owned(),
                "--script".to_owned(),
                "/dev/sdb".to_owned(),
                "mklabel".to_owned(),
                "gpt".to_owned(),
                "mkpart".to_owned(),
                "ESP".to_owned(),
                "fat32".to_owned(),
                "1MiB".to_owned(),
                "513MiB".to_owned(),
                "mkpart".to_owned(),
                "primary".to_owned(),
                "ext4".to_owned(),
                "513MiB".to_owned(),
                "100%".to_owned(),
                "set".to_owned(),
                "1".to_owned(),
                "esp".to_owned(),
                "on".to_owned(),
            ]]
        );
    }
    #[test]
    fn root_partition_start_follows_efi_partition_size() {
        let mut executor = SystemInstallationOperationExecutor::with_dependencies(
            RecordingCommandRunner::default(),
        );
        let operation = InstallationOperation::PartitionDisk {
            storage_id: DiscoveredStorageId::new("serial:test-disk"),
            device_path: "/dev/sdb".into(),
            partitions: vec![
                InstallationPartition::new(
                    InstallationPartitionRole::EfiSystem,
                    "fat32",
                    Some(256),
                ),
                InstallationPartition::new(InstallationPartitionRole::Root, "ext4", None),
            ],
        };

        executor
            .execute_operation(&operation)
            .expect("recording runner should accept command");

        assert_eq!(
            executor.runner.commands,
            vec![vec![
                "parted".to_owned(),
                "--script".to_owned(),
                "/dev/sdb".to_owned(),
                "mklabel".to_owned(),
                "gpt".to_owned(),
                "mkpart".to_owned(),
                "ESP".to_owned(),
                "fat32".to_owned(),
                "1MiB".to_owned(),
                "257MiB".to_owned(),
                "mkpart".to_owned(),
                "primary".to_owned(),
                "ext4".to_owned(),
                "257MiB".to_owned(),
                "100%".to_owned(),
                "set".to_owned(),
                "1".to_owned(),
                "esp".to_owned(),
                "on".to_owned(),
            ]]
        );
    }
}

#[cfg(test)]
mod prepared_gpu_compatibility_tests {
    use super::{DiscoveredStorage, DiscoveredStorageId, InstallationIntent, PreparedInstallation};
    use crate::{GpuCompatibilityRecord, GpuDriverDecision, NvidiaDriverCompatibility};
    use model::StorageKind;
    use std::path::PathBuf;

    fn prepared() -> PreparedInstallation {
        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:test-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage =
            DiscoveredStorage::new("serial:test-disk", StorageKind::Removable, "/dev/test-disk");

        PreparedInstallation::new(
            intent,
            storage,
            Vec::new(),
            PathBuf::from("/test/filesystem.squashfs"),
        )
    }

    #[test]
    fn defaults_to_empty_gpu_compatibility_records() {
        let installation = prepared();

        assert!(installation.gpu_compatibility_records().is_empty());
        assert_eq!(
            installation.gpu_driver_decision(),
            GpuDriverDecision::NotEvaluated,
        );
    }

    #[test]
    fn preserves_multiple_gpu_compatibility_records_in_order() {
        let records = vec![
            GpuCompatibilityRecord::new("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver),
            GpuCompatibilityRecord::new("0000:02:00.0", NvidiaDriverCompatibility::Tesla535Driver),
        ];

        let installation = prepared().with_gpu_compatibility_records(records.clone());

        assert_eq!(installation.gpu_compatibility_records(), records);
    }

    #[test]
    fn gpu_compatibility_records_do_not_change_driver_decision() {
        let installation = prepared()
            .with_gpu_driver_decision(GpuDriverDecision::EvaluateNvidiaDriver)
            .with_gpu_compatibility_records(vec![GpuCompatibilityRecord::new(
                "0000:01:00.0",
                NvidiaDriverCompatibility::UnsupportedLegacy,
            )]);

        assert_eq!(
            installation.gpu_driver_decision(),
            GpuDriverDecision::EvaluateNvidiaDriver,
        );

        assert_eq!(
            installation.gpu_compatibility_records()[0].compatibility(),
            NvidiaDriverCompatibility::UnsupportedLegacy,
        );
    }
}

#[cfg(test)]
mod firmware_partition_layout_tests {
    use super::{
        InstallationFirmwareMode, InstallationPartitionRole, default_installation_partitions,
        installation_partitions_for_firmware,
    };

    #[test]
    fn bios_partition_layout_has_embedding_partition() {
        let partitions = installation_partitions_for_firmware(InstallationFirmwareMode::Bios);

        assert_eq!(partitions.len(), 2);
        assert_eq!(partitions[0].role(), InstallationPartitionRole::BiosBoot);
        assert_eq!(partitions[0].filesystem(), "none");
        assert_eq!(partitions[0].size_mib(), Some(2));
        assert_eq!(partitions[1].role(), InstallationPartitionRole::Root);
        assert_eq!(partitions[1].filesystem(), "ext4");
        assert_eq!(partitions[1].size_mib(), None);
    }

    #[test]
    fn uefi_partition_layout_preserves_existing_default() {
        let partitions = installation_partitions_for_firmware(InstallationFirmwareMode::Uefi);

        assert_eq!(partitions, default_installation_partitions());
        assert_eq!(partitions[0].role(), InstallationPartitionRole::EfiSystem);
        assert_eq!(partitions[0].filesystem(), "fat32");
        assert_eq!(partitions[0].size_mib(), Some(512));
        assert_eq!(partitions[1].role(), InstallationPartitionRole::Root);
    }
}

#[cfg(test)]
mod ssh_image_regression_tests {
    use super::prepare_ssh_defaults_with;
    use std::cell::Cell;
    use std::fs;
    use std::io;
    use std::path::Path;

    #[test]
    fn ssh_image_uses_injected_filesystem_operations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let units = root.join("etc/systemd/system");
        let ssh = root.join("etc/ssh");

        fs::create_dir_all(&units).unwrap();
        fs::create_dir_all(&ssh).unwrap();

        for algorithm in ["rsa", "ecdsa", "ed25519"] {
            for suffix in ["", ".pub"] {
                fs::write(
                    ssh.join(format!("ssh_host_{algorithm}_key{suffix}")),
                    b"fixture",
                ).unwrap();
            }
        }

        fs::write(ssh.join("sshd_config"), b"fixture").unwrap();

        let masks = Cell::new(0);
        let removals = Cell::new(0);

        prepare_ssh_defaults_with(
            root,
            true,
            |target, link| {
                assert_eq!(target, Path::new("/dev/null"));
                assert_eq!(link.parent(), Some(units.as_path()));
                masks.set(masks.get() + 1);
                std::os::unix::fs::symlink(target, link)
            },
            |path| {
                assert_eq!(path.parent(), Some(ssh.as_path()));
                removals.set(removals.get() + 1);
                fs::remove_file(path)
            },
        ).unwrap();

        assert_eq!(masks.get(), 2);
        assert_eq!(removals.get(), 6);
        assert!(ssh.join("sshd_config").is_file());

        for unit in ["ssh.socket", "ssh.service"] {
            assert_eq!(
                fs::read_link(units.join(unit)).unwrap(),
                Path::new("/dev/null")
            );
        }

        super::prepare_ssh_defaults(root, true).unwrap();
    }

    #[test]
    fn ssh_image_rejects_unexpected_unit_override() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let units = root.join("etc/systemd/system");
        fs::create_dir_all(&units).unwrap();

        fs::write(units.join("ssh.socket"), b"existing").unwrap();

        assert!(super::prepare_ssh_defaults(root, true).is_err());
        assert_eq!(
            fs::read(units.join("ssh.socket")).unwrap(),
            b"existing"
        );
    }

    #[test]
    fn ssh_image_propagates_permission_failure() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("etc/systemd/system")).unwrap();

        let error = prepare_ssh_defaults_with(
            root,
            true,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |_| panic!("unexpected removal"),
        ).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn ssh_image_rejects_symlinked_ssh_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        fs::create_dir_all(root.join("etc/systemd/system")).unwrap();
        fs::create_dir_all(root.join("outside")).unwrap();

        std::os::unix::fs::symlink(
            root.join("outside"),
            root.join("etc/ssh"),
        ).unwrap();

        assert!(super::prepare_ssh_defaults(root, true).is_err());
    }

    #[test]
    fn ssh_installed_identity_is_never_removed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        fs::create_dir_all(root.join("etc/systemd/system")).unwrap();
        fs::create_dir_all(root.join("etc/ssh")).unwrap();

        let key = root.join("etc/ssh/ssh_host_rsa_key");
        fs::write(&key, b"existing").unwrap();

        assert!(super::prepare_ssh_defaults(root, false).is_err());
        assert_eq!(fs::read(key).unwrap(), b"existing");
    }
}
