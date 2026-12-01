//! ISO pipeline stages.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use super::IsoContext;


fn privileged_squashfs_command() -> io::Result<Command> {
    #[cfg(test)]
    {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "privileged SquashFS execution denied during unit testing",
        ))
    }

    #[cfg(not(test))]
    {
        Ok(Command::new("sudo"))
    }
}

#[cfg(test)]
mod privilege_isolation_tests {
    #[test]
    fn unit_test_squashfs_privilege_execution_is_denied() {
        let error = super::privileged_squashfs_command()
            .expect_err("unit tests must not obtain privileged commands");

        assert_eq!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}

use inspector::{IsoInspector, IsoMetadata};
/// Validates the source ISO before the build begins.
pub struct SourceIsoStage;

impl SourceIsoStage {
    /// Validates that the configured source ISO exists, is a regular file and
    /// is readable.
    ///
    /// # Errors
    ///
    /// Returns an error if the source ISO does not exist, is not a regular
    /// file, or cannot be opened for reading.
    pub fn run(context: &IsoContext) -> io::Result<()> {
        let source_iso = &context.config.source_iso;

        let metadata = fs::metadata(source_iso)?;

        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("source ISO is not a regular file: {}", source_iso.display()),
            ));
        }

        fs::File::open(source_iso)?;

        Ok(())
    }
}
/// Inspects metadata from the source ISO.
pub struct InspectionStage;

impl InspectionStage {
    /// Inspects and identifies the configured source ISO.
    ///
    /// # Errors
    ///
    /// Returns an error if the source ISO cannot be inspected or identified.
    pub fn run(context: &IsoContext, inspector: &dyn IsoInspector) -> io::Result<IsoMetadata> {
        inspector
            .inspect(&context.config.source_iso)
            .map_err(|error| io::Error::other(error.to_string()))
    }
}
/// Validates inspected source ISO metadata.
pub struct MetadataValidationStage;

impl MetadataValidationStage {
    /// Validates metadata discovered from the configured source ISO.
    ///
    /// # Errors
    ///
    /// Returns an error if metadata is missing, inconsistent, or unsupported.
    pub fn run(context: &IsoContext) -> io::Result<()> {
        let metadata = context.state.metadata.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "source ISO metadata is missing")
        })?;

        if metadata.path() != context.config.source_iso {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "inspected ISO path does not match configured source ISO: expected {}, found {}",
                    context.config.source_iso.display(),
                    metadata.path().display(),
                ),
            ));
        }

        if !metadata.distribution().eq_ignore_ascii_case("Debian")
            && !metadata
                .distribution()
                .eq_ignore_ascii_case("Debian GNU/Linux")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported ISO distribution: {}", metadata.distribution()),
            ));
        }
        validate_metadata_field("version", metadata.version())?;
        validate_metadata_field("codename", metadata.codename())?;
        validate_metadata_field("architecture", metadata.architecture())?;
        validate_metadata_field("media type", metadata.media_type())?;

        if metadata.boot_modes().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source ISO does not provide a supported boot mode",
            ));
        }

        Ok(())
    }
}

fn validate_metadata_field(name: &str, value: &str) -> io::Result<()> {
    if value.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("source ISO metadata field is empty: {name}"),
        ));
    }

    Ok(())
}
/// Validates that required external build tools are available.
pub struct ToolValidationStage;

impl ToolValidationStage {
    /// Ensures all required external commands report a successful version.
    ///
    /// # Errors
    ///
    /// Returns an error if any required tool cannot be executed or its
    /// tool-specific version command exits unsuccessfully.
    pub fn run(context: &IsoContext) -> io::Result<()> {
        validate_tool(&context.config.mksquashfs_command, "-version")?;
        validate_tool(&context.config.xorriso_command, "--version")?;
        validate_tool(&context.config.grub_mkrescue_command, "--version")?;
        validate_tool(Path::new("/usr/bin/python3"), "--version")?;
        Ok(())
    }
}

fn validate_tool(command: &Path, version_arg: &str) -> io::Result<()> {
    match Command::new(command).arg(version_arg).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(io::Error::other(format!(
            "required tool failed: {} ({status})",
            command.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("required tool not found: {}", command.display()),
        )),
        Err(error) => Err(error),
    }
}
/// Creates the ISO workspace layout.
pub struct WorkspaceStage;

impl WorkspaceStage {
    /// Creates the ISO workspace directories.
    ///
    /// # Errors
    ///
    /// Returns an error if the workspace layout cannot be created.
    pub fn run(context: &IsoContext) -> io::Result<()> {
        context.config.layout.create()
    }
}

/// Publishes the DAIA payload into the ISO workspace.
#[path = "payload_security.rs"]
mod payload_security;

pub struct DaiaPayloadStage;

impl DaiaPayloadStage {
    /// Copies the configured DAIA payload into the ISO `/daia` directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the payload directory cannot be read or copied.
    pub fn run(context: &IsoContext) -> io::Result<()> {
        let Some(source) = context.config.daia_payload_directory.as_deref() else {
            return Ok(());
        };

        payload_security::validate(source)?;
        let destination = context.config.layout.daia_payload();
        copy_directory_contents(source, &destination)?;
        payload_security::validate(&destination)
    }
}

#[cfg(target_os = "linux")]
fn copy_directory_contents(source: &Path, destination: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::ffi::OsStrExt;

    let source_fd = crate::secure_copy::open_source_directory_nofollow(source)?;

    if !destination.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ISO payload destination must be absolute",
        ));
    }

    let mut destination_fd = rustix::fs::open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;

    for component in destination.components() {
        use std::path::Component;

        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                let name = std::ffi::CString::new(name.as_bytes()).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "ISO destination component contains NUL",
                    )
                })?;

                destination_fd =
                    crate::secure_copy::open_or_create_directory_nofollow(&destination_fd, &name)?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ISO destination contains an unsupported path component",
                ));
            }
        }
    }

    crate::secure_copy::copy_directory_contents_at(
        &source_fd,
        &destination_fd,
        &crate::secure_copy::open_or_create_directory_nofollow,
    )
}

#[cfg(not(target_os = "linux"))]
fn copy_directory_contents(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;

    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());

        let metadata = fs::symlink_metadata(&source_path)?;
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DAIA payload must not contain symbolic links",
            ));
        }

        if metadata.is_dir() {
            copy_directory_contents(&source_path, &destination_path)?;
        } else if metadata.is_file() {
            fs::copy(&source_path, &destination_path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DAIA payload contains an unsupported filesystem entry",
            ));
        }
    }

    Ok(())
}

/// Discovers the Linux kernel in the prepared root filesystem.
pub struct KernelStage;

impl KernelStage {
    /// Finds the Linux kernel under the root filesystem's `/boot` directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the boot directory cannot be read, no kernel is
    /// found, or more than one kernel is present.
    pub fn run(context: &IsoContext) -> io::Result<PathBuf> {
        let boot_directory = context.config.rootfs.join("boot");
        find_kernel(&boot_directory)
    }
}
/// Discovers the initramfs in the prepared root filesystem.
pub struct InitramfsStage;

impl InitramfsStage {
    /// Finds the initramfs under the root filesystem's `/boot` directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the boot directory cannot be read, no initramfs is
    /// found, or more than one initramfs is present.
    pub fn run(context: &IsoContext) -> io::Result<PathBuf> {
        let boot_directory = context.config.rootfs.join("boot");

        find_initramfs(&boot_directory)
    }
}

/// Copies boot artifacts into the ISO live directory.
pub struct BootArtifactsStage;

impl BootArtifactsStage {
    /// Copies and renames the discovered kernel and initramfs.
    ///
    /// # Errors
    ///
    /// Returns an error if either boot artifact cannot be copied.
    pub fn run(context: &IsoContext, kernel: &Path, initramfs: &Path) -> io::Result<()> {
        fs::copy(kernel, context.config.layout.live_kernel())?;
        fs::copy(initramfs, context.config.layout.live_initramfs())?;

        Ok(())
    }
}
/// Generates the GRUB boot menu configuration.
pub struct GrubConfigStage;

impl GrubConfigStage {
    /// Writes the GRUB configuration into the ISO boot directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the GRUB configuration cannot be written.
    pub fn run(context: &IsoContext) -> io::Result<PathBuf> {
        let output = context.config.layout.grub_config();
        let grub = &context.config.grub;
        let contents = format!(
            concat!(
                "set default=0\n",
                "set timeout={}\n",
                "\n",
                "menuentry \"Try DAIA Live\" {{\n",
                "    linux /live/vmlinuz {} daia.mode=live systemd.unit=graphical.target\n",
                "    initrd /live/initrd.img\n",
                "}}\n",
                "\n",
                "menuentry \"Install DAIA\" {{\n",
                "    linux /live/vmlinuz {} daia.mode=install systemd.unit=multi-user.target\n",
                "    initrd /live/initrd.img\n",
                "}}\n",
                "\n",
                "menuentry \"DAIA Recovery Mode\" {{\n",
                "    linux /live/vmlinuz {} daia.mode=recovery systemd.unit=daia-recovery.target\n",
                "    initrd /live/initrd.img\n",
                "}}\n",
            ),
            grub.timeout,
            grub.kernel_command_line,
            grub.kernel_command_line,
            grub.kernel_command_line,
        );

        fs::write(&output, contents)?;

        Ok(output)
    }
}
/// Determines the location of the `SquashFS` image.
/// Builds the compressed root filesystem image.
pub struct SquashFsStage;

impl SquashFsStage {
    /// Builds the `SquashFS` image from the prepared root filesystem.
    ///
    /// # Errors
    ///
    /// Returns an error if `mksquashfs` cannot be started or exits
    /// unsuccessfully.
    pub fn run(context: &IsoContext) -> io::Result<PathBuf> {
        let output = context.config.layout.filesystem_squashfs();
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        let squashfs = &context.config.squashfs;
        let mut command = if context.config.privileged_squashfs {
            let mut command = privileged_squashfs_command()?;
            command.arg(&context.config.mksquashfs_command);
            command
        } else {
            Command::new(&context.config.mksquashfs_command)
        };

        command.arg(&context.config.rootfs).arg(&output).args([
            "-comp",
            &squashfs.compression,
            "-noappend",
        ]);

        if !squashfs.exclusions.is_empty() {
            command.arg("-e").args(&squashfs.exclusions);
        }

        println!("Running mksquashfs command: {command:?}");
        let status = command.status()?;

        if !status.success() {
            return Err(io::Error::other(format!(
                "mksquashfs failed with status {status}"
            )));
        }

        // Privileged mksquashfs may create a root-owned 0600 image.
        // Keep the workspace private while making the image readable
        // by the unprivileged GRUB packaging process.
        if context.config.privileged_squashfs {
            let owner = format!(
                "{}:{}",
                rustix::process::getuid().as_raw(),
                rustix::process::getgid().as_raw()
            );
            let status = privileged_squashfs_command()?
                .args(["chown", "--", &owner])
                .arg(&output)
                .status()?;
            if !status.success() {
                return Err(io::Error::other("failed to transfer SquashFS ownership"));
            }
        }

        let metadata = fs::symlink_metadata(&output)?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::other("SquashFS output is not a regular file"));
        }
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != rustix::process::getuid().as_raw() {
            return Err(io::Error::other("SquashFS output ownership mismatch"));
        }
        fs::set_permissions(&output, fs::Permissions::from_mode(0o600))?;

        Ok(output)
    }
}
/// Generates a bootable GRUB ISO image.
pub struct GrubRescueStage;

impl GrubRescueStage {
    /// Creates the GRUB boot image.
    ///
    /// # Errors
    ///
    /// Returns an error if grub-mkrescue fails.
    pub fn run(context: &IsoContext) -> io::Result<PathBuf> {
        let output = context.config.output_iso.clone();

        use rustix::fs::{Mode, OFlags};
        let absolute_output = if output.is_absolute() {
            output.clone()
        } else {
            std::env::current_dir()?.join(&output)
        };
        let output_parent_path = absolute_output
            .parent()
            .ok_or_else(|| io::Error::other("Missing output parent"))?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut output_parent_fd = rustix::fs::open("/", flags, Mode::empty())?;
        let uid = rustix::process::geteuid().as_raw();
        for component in output_parent_path.components() {
            match component {
                std::path::Component::RootDir => {}
                std::path::Component::Normal(name) => {
                    output_parent_fd =
                        match rustix::fs::openat(&output_parent_fd, name, flags, Mode::empty()) {
                            Ok(fd) => fd,
                            Err(rustix::io::Errno::NOENT) => {
                                rustix::fs::mkdirat(
                                    &output_parent_fd,
                                    name,
                                    Mode::from_bits_truncate(0o700),
                                )?;
                                rustix::fs::openat(&output_parent_fd, name, flags, Mode::empty())?
                            }
                            Err(error) => return Err(error.into()),
                        };
                    let m = rustix::fs::fstat(&output_parent_fd)?;
                    if (m.st_uid != 0 && m.st_uid != uid)
                        || (m.st_mode & 0o7022 != 0
                            && !(m.st_uid == 0 && m.st_mode & 0o7777 == 0o1777))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "Untrusted output ancestor",
                        ));
                    }
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Invalid output component",
                    ))
                }
            }
        }
        let parent_metadata = rustix::fs::fstat(&output_parent_fd)?;
        if parent_metadata.st_mode & 0o7022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Untrusted output parent",
            ));
        }

        // Recheck the complete staged appliance payload
        // immediately before external ISO packaging.
        let payload = context.config.layout.daia_payload();
        match fs::symlink_metadata(&payload) {
            Ok(_) => payload_security::validate(&payload)?,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && context.config.daia_payload_directory.is_none() => {}
            Err(error) => return Err(error),
        }

        // GRUB's rationalized Rock Ridge option destroys
        // the staged permission contract.
        let adapter_directory = tempfile::Builder::new().prefix("loom-xorriso-").tempdir()?;
        let adapter = adapter_directory.path().join("xorriso-adapter.py");
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(&adapter, include_bytes!("xorriso_adapter.py"))?;
            fs::set_permissions(&adapter, fs::Permissions::from_mode(0o700))?;
        }

        // Capture the expected payload before external packaging.
        let verifier = adapter_directory.path().join("iso-payload-verifier.py");
        let manifest = adapter_directory.path().join("payload-manifest.json");

        let verify_payload = match fs::symlink_metadata(&payload) {
            Ok(_) => {
                payload_security::validate(&payload)?;
                true
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && context.config.daia_payload_directory.is_none() =>
            {
                false
            }
            Err(error) => return Err(error),
        };

        if verify_payload {
            fs::write(&verifier, include_bytes!("iso_payload_verifier.py"))?;

            let status = Command::new("/usr/bin/python3")
                .args(["-B", "-u"])
                .arg(&verifier)
                .arg("capture")
                .arg(&payload)
                .arg(&manifest)
                .status()?;

            if !status.success() {
                return Err(io::Error::other("ISO payload inventory capture failed"));
            }
        }

        // Never expose an unverified image at the requested output path.
        match fs::symlink_metadata(&output) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "ISO output already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let candidate_directory = tempfile::Builder::new()
            .prefix(".loom-iso-candidate-")
            .tempdir_in(output_parent_path)?;

        let candidate_output = candidate_directory.path().join("candidate.iso");

        let mut adapter_option = std::ffi::OsString::from("--xorriso=");
        adapter_option.push(&adapter);

        let status = Command::new(&context.config.grub_mkrescue_command)
            .arg(adapter_option)
            .env("LOOM_PACKAGING_XORRISO", &context.config.xorriso_command)
            .arg("-o")
            .arg(&candidate_output)
            .arg(context.config.layout.root())
            .status()?;

        if !status.success() {
            return Err(io::Error::other(format!(
                "grub-mkrescue failed with status {status}"
            )));
        }

        if !candidate_output.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "grub-mkrescue completed without creating {}",
                    candidate_output.display()
                ),
            ));
        }

        // Verify actual packaged metadata and content before success.
        if verify_payload {
            let status = Command::new("/usr/bin/python3")
                .args(["-B", "-u"])
                .arg(&verifier)
                .arg("verify")
                .arg(&context.config.xorriso_command)
                .arg(&candidate_output)
                .arg(&payload)
                .arg(&manifest)
                .status()?;

            if !status.success() {
                return Err(io::Error::other("ISO payload verification failed"));
            }
        }

        // Publish the private candidate atomically without replacing an output.
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::symlink_metadata(&candidate_output)?;
            let candidate_fd =
                crate::secure_copy::open_source_directory_nofollow(candidate_directory.path())?;
            let file_fd = rustix::fs::openat(
                &candidate_fd,
                "candidate.iso",
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let m = rustix::fs::fstat(&file_fd)?;
            if !metadata.is_file()
                || rustix::fs::FileType::from_raw_mode(m.st_mode)
                    != rustix::fs::FileType::RegularFile
                || m.st_nlink != 1
                || m.st_uid != uid
                || m.st_dev as u64 != metadata.dev()
                || m.st_ino as u64 != metadata.ino()
            {
                return Err(io::Error::other("Untrusted ISO candidate metadata"));
            }
            rustix::fs::fchmod(&file_fd, Mode::from_bits_truncate(0o600))?;
            rustix::fs::fsync(&file_fd)?;
            let reopened = crate::secure_copy::open_source_directory_nofollow(output_parent_path)?;
            let current = rustix::fs::fstat(&reopened)?;
            if current.st_dev != parent_metadata.st_dev
                || current.st_ino != parent_metadata.st_ino
                || current.st_mode & 0o7022 != 0
            {
                return Err(io::Error::other("Output parent changed"));
            }
            let named = rustix::fs::statat(
                &candidate_fd,
                "candidate.iso",
                rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
            )?;
            if named.st_dev != m.st_dev || named.st_ino != m.st_ino || named.st_nlink != 1 {
                return Err(io::Error::other("ISO candidate changed"));
            }
            let output_name = absolute_output
                .file_name()
                .ok_or_else(|| io::Error::other("Missing output filename"))?;
            // Synchronize directory metadata before publication.
            // Failure here leaves the final output unpublished.
            rustix::fs::fsync(&candidate_fd)?;
            rustix::fs::fsync(&output_parent_fd)?;

            rustix::fs::renameat_with(
                &candidate_fd,
                "candidate.iso",
                &output_parent_fd,
                output_name,
                rustix::fs::RenameFlags::NOREPLACE,
            )?;

            // Persist the destination entry and source removal.
            // After rename, a synchronization failure means that
            // publication occurred but durability is unconfirmed.
            rustix::fs::fsync(&output_parent_fd).map_err(|error| {
                io::Error::other(format!(
                    "ISO published but output directory synchronization failed: {error}"
                ))
            })?;
            rustix::fs::fsync(&candidate_fd).map_err(|error| {
                io::Error::other(format!(
                    "ISO published but candidate directory synchronization failed: {error}"
                ))
            })?;
        }

        Ok(output)
    }
}
fn find_kernel(boot_directory: &Path) -> io::Result<PathBuf> {
    find_single_file(boot_directory, "vmlinuz-", "Linux kernel")
}

fn find_initramfs(boot_directory: &Path) -> io::Result<PathBuf> {
    find_single_file(boot_directory, "initrd.img-", "initramfs")
}

fn find_single_file(directory: &Path, prefix: &str, artifact_name: &str) -> io::Result<PathBuf> {
    let mut matching_files = fs::read_dir(directory)?
        .filter_map(|entry| match entry {
            Ok(entry) if has_prefix(&entry.file_name(), prefix) => Some(Ok(entry.path())),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .collect::<io::Result<Vec<_>>>()?;

    matching_files.sort();

    match matching_files.as_slice() {
        [path] => Ok(path.clone()),
        [] => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no {artifact_name} was found in {}", directory.display()),
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "multiple {artifact_name} files were found in {}",
                directory.display()
            ),
        )),
    }
}

fn has_prefix(file_name: &OsStr, prefix: &str) -> bool {
    file_name
        .to_str()
        .is_some_and(|name| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use inspector::{BootMode, InspectError, IsoInspector, IsoMetadata};
    use std::{
        fs::{self, File},
        os::unix::fs::{DirBuilderExt, PermissionsExt},
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::{
        find_initramfs, find_kernel, validate_tool, BootArtifactsStage, DaiaPayloadStage,
        GrubConfigStage, GrubRescueStage, InitramfsStage, InspectionStage, KernelStage,
        MetadataValidationStage, SourceIsoStage, SquashFsStage, ToolValidationStage,
        WorkspaceStage,
    };
    use crate::backend::iso::{
        GrubConfig, IsoConfig, IsoContext, IsoState, Layout, SquashFsConfig,
    };

    static NEXT_DIRECTORY_ID: AtomicUsize = AtomicUsize::new(0);

    struct TestDirectory {
        path: PathBuf,
    }

    impl TestDirectory {
        fn create() -> Self {
            let directory_id = NEXT_DIRECTORY_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "daia-kernel-stage-{}-{directory_id}",
                std::process::id()
            ));

            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .expect("private test directory should be created");

            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn create_file(&self, name: &str) -> PathBuf {
            let path = self.path.join(name);

            File::create(&path).expect("test file should be created");

            path
        }

        fn create_executable(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.path.join(name);

            fs::write(&path, contents).expect("test executable should be written");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .expect("test executable should be made executable");

            path
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.path).expect("test directory should be removed");
        }
    }
    fn valid_metadata(path: &Path) -> IsoMetadata {
        IsoMetadata::new(
            path.to_path_buf(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        )
    }
    fn iso_context(source_iso: &Path, metadata: Option<IsoMetadata>) -> IsoContext {
        IsoContext {
            config: IsoConfig {
                rootfs: PathBuf::from("build/rootfs"),
                source_iso: source_iso.to_path_buf(),
                output_iso: PathBuf::from("build/output.iso"),
                daia_payload_directory: None,
                ollama_offline_approved: false,
                mksquashfs_command: PathBuf::from("mksquashfs"),
                privileged_squashfs: false,
                xorriso_command: PathBuf::from("xorriso"),

                grub_mkrescue_command: PathBuf::from("grub-mkrescue"),
                layout: Layout::new("build/work/iso"),
                grub: GrubConfig {
                    menu_title: "Debian AI Appliance".to_owned(),
                    timeout: 5,

                    kernel_command_line: "boot=live components username=daia user-fullname=\"DAIA Live User\" hostname=daia quiet".to_owned(),
                },
                squashfs: SquashFsConfig {
                    compression: "xz".to_owned(),
                    exclusions: vec!["boot".to_owned()],
                },
            },
            state: IsoState {
                metadata,
                ..IsoState::default()
            },
        }
    }
    #[test]
    fn creates_iso_workspace_layout() {
        let directory = TestDirectory::create();
        let context = IsoContext {
            config: IsoConfig {
                layout: Layout::new(directory.path()),
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        WorkspaceStage::run(&context).expect("workspace should be created");

        assert!(directory.path().join("live").exists());
        assert!(directory.path().join("boot").exists());
    }
    #[test]
    fn rejects_symlink_in_daia_payload() {
        let directory = TestDirectory::create();
        let source = directory.path().join("payload");
        let destination = directory.path().join("published");
        fs::create_dir_all(&source).expect("payload directory should exist");

        let outside = directory.path().join("outside-secret");
        fs::write(&outside, b"must-not-copy").expect("outside file should exist");

        std::os::unix::fs::symlink(&outside, source.join("linked-secret"))
            .expect("payload symlink should be created");

        let error = super::copy_directory_contents(&source, &destination)
            .expect_err("payload symlink must be rejected");

        assert!(
            error.kind() == std::io::ErrorKind::InvalidData || error.raw_os_error() == Some(40),
            "unexpected symlink rejection error: {error}"
        );
        assert!(!destination.join("linked-secret").exists());
    }

    #[test]
    fn rejects_fifo_in_daia_payload() {
        let directory = TestDirectory::create();
        let source = directory.path().join("payload");
        let destination = directory.path().join("published");
        fs::create_dir_all(&source).expect("payload directory should exist");

        let fifo = source.join("unexpected-fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo should execute");
        assert!(status.success(), "FIFO creation should succeed");

        let error = super::copy_directory_contents(&source, &destination)
            .expect_err("payload FIFO must be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(!destination.join("unexpected-fifo").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_symlink_at_iso_payload_destination() {
        let directory = TestDirectory::create();
        let source = directory.path().join("payload");
        let destination = directory.path().join("published");
        let outside = directory.path().join("outside");

        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(source.join("config"), b"payload-data").unwrap();

        std::os::unix::fs::symlink(&outside, &destination).unwrap();

        super::copy_directory_contents(&source, &destination)
            .expect_err("destination symlink must be rejected");

        assert!(!outside.join("config").exists());
        assert!(fs::symlink_metadata(&destination)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_symlink_in_iso_workspace_ancestor() {
        let directory = TestDirectory::create();
        let source = directory.path().join("payload");
        let outside = directory.path().join("outside");
        let workspace_link = directory.path().join("workspace-link");
        let destination = workspace_link.join("daia");

        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(source.join("config"), b"payload-data").unwrap();

        std::os::unix::fs::symlink(&outside, &workspace_link).unwrap();

        super::copy_directory_contents(&source, &destination)
            .expect_err("workspace ancestor symlink must be rejected");

        assert!(!outside.join("daia").exists());
        assert!(!outside.join("config").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_symlink_at_iso_payload_source_root() {
        let directory = TestDirectory::create();
        let real_source = directory.path().join("real-payload");
        let linked_source = directory.path().join("linked-payload");
        let destination = directory.path().join("published");

        fs::create_dir_all(&real_source).unwrap();
        fs::write(real_source.join("config"), b"payload-data").unwrap();

        std::os::unix::fs::symlink(&real_source, &linked_source).unwrap();

        super::copy_directory_contents(&linked_source, &destination)
            .expect_err("source root symlink must be rejected");

        assert!(!destination.join("config").exists());
    }

    #[test]
    fn copies_daia_payload_into_iso_workspace() {
        let directory = TestDirectory::create();
        let source = directory.path().join("payload");

        let runtime_directory = source.join("opt/daia");
        let systemd_directory = source.join("etc/systemd/system");

        fs::create_dir_all(&runtime_directory)
            .expect("runtime payload directory should be created");
        fs::create_dir_all(&systemd_directory)
            .expect("systemd payload directory should be created");

        fs::write(runtime_directory.join("runtime.sh"), b"runtime")
            .expect("runtime orchestrator should be written");
        fs::write(runtime_directory.join("firstboot.sh"), b"firstboot")
            .expect("first-boot orchestrator should be written");
        fs::write(
            systemd_directory.join("daia-firstboot.service"),
            b"firstboot-service",
        )
        .expect("first-boot service should be written");

        let context = IsoContext {
            config: IsoConfig {
                daia_payload_directory: Some(source),
                layout: Layout::new(directory.path().join("iso")),
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        WorkspaceStage::run(&context).expect("workspace should be created");
        DaiaPayloadStage::run(&context).expect("DAIA payload should be copied");

        let published_payload = context.config.layout.daia_payload();

        assert_eq!(
            fs::read(published_payload.join("opt/daia/runtime.sh"))
                .expect("published runtime orchestrator should be readable"),
            b"runtime"
        );
        assert_eq!(
            fs::read(published_payload.join("opt/daia/firstboot.sh"))
                .expect("published first-boot orchestrator should be readable"),
            b"firstboot"
        );
        assert_eq!(
            fs::read(published_payload.join("etc/systemd/system/daia-firstboot.service"))
                .expect("published first-boot service should be readable"),
            b"firstboot-service"
        );
    }

    #[test]
    fn finds_single_kernel() {
        let boot_directory = TestDirectory::create();
        let expected = boot_directory.create_file("vmlinuz-6.12.0-amd64");

        boot_directory.create_file("initrd.img-6.12.0-amd64");
        boot_directory.create_file("config-6.12.0-amd64");

        let kernel = find_kernel(boot_directory.path()).expect("kernel should be found");

        assert_eq!(kernel, expected);
    }
    #[test]
    fn kernel_stage_finds_kernel_from_rootfs() {
        let directory = TestDirectory::create();
        let rootfs = directory.path().join("rootfs");
        let boot = rootfs.join("boot");

        fs::create_dir_all(&boot).expect("boot directory should be created");

        let expected = boot.join("vmlinuz-6.12.0-amd64");
        File::create(&expected).expect("kernel file should be created");

        let context = IsoContext {
            config: IsoConfig {
                rootfs,
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        let kernel = KernelStage::run(&context).expect("kernel stage should find kernel");

        assert_eq!(kernel, expected);
    }
    #[test]
    fn initramfs_stage_finds_initramfs_from_rootfs() {
        let directory = TestDirectory::create();
        let rootfs = directory.path().join("rootfs");
        let boot = rootfs.join("boot");

        fs::create_dir_all(&boot).expect("boot directory should be created");

        let expected = boot.join("initrd.img-6.12.0-amd64");
        File::create(&expected).expect("initramfs file should be created");

        let context = IsoContext {
            config: IsoConfig {
                rootfs,
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        let initramfs =
            InitramfsStage::run(&context).expect("initramfs stage should find initramfs");

        assert_eq!(initramfs, expected);
    }
    #[test]
    fn copies_boot_artifacts_into_live_directory() {
        let directory = TestDirectory::create();
        let context = IsoContext {
            config: IsoConfig {
                layout: Layout::new(directory.path()),
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        let kernel = directory.create_file("vmlinuz-source");
        let initramfs = directory.create_file("initrd-source");
        WorkspaceStage::run(&context).expect("workspace should be created");
        BootArtifactsStage::run(&context, &kernel, &initramfs)
            .expect("boot artifacts should be copied");

        assert!(context.config.layout.live_kernel().exists());
        assert!(context.config.layout.live_initramfs().exists());
    }
    #[test]
    fn creates_grub_configuration() {
        let directory = TestDirectory::create();

        let context = IsoContext {
            config: IsoConfig {
                layout: Layout::new(directory.path()),
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        WorkspaceStage::run(&context).expect("workspace should be created");

        let output = GrubConfigStage::run(&context).expect("grub configuration should be created");

        assert_eq!(output, context.config.layout.grub_config());

        let contents = fs::read_to_string(output).expect("grub configuration should be readable");

        for (title, mode, target) in [
            ("Try DAIA Live", "live", "graphical.target"),
            ("Install DAIA", "install", "multi-user.target"),
            ("DAIA Recovery Mode", "recovery", "daia-recovery.target"),
        ] {
            let entry = format!("menuentry \"{title}\"");
            let start = contents.find(&entry).expect("boot entry must exist");
            let body = &contents[start..];
            let end = body.find('}').expect("boot entry must close");
            let body = &body[..end];

            assert!(
                body.contains(&format!("daia.mode={mode}")),
                "{title} must select the correct DAIA mode"
            );
            assert!(
                body.contains(&format!("systemd.unit={target}")),
                "{title} must select the correct systemd target"
            );
        }
        assert!(contents.contains(
    "boot=live components username=daia user-fullname=\"DAIA Live User\" hostname=daia quiet"
));
    }
    #[test]
    fn creates_squashfs_image() {
        let directory = TestDirectory::create();

        let mksquashfs =
            directory.create_executable("mksquashfs", "#!/bin/sh\nprintf squashfs > \"$2\"\n");

        let context = IsoContext {
            config: IsoConfig {
                layout: Layout::new(directory.path()),
                rootfs: directory.path().join("rootfs"),
                mksquashfs_command: mksquashfs,
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        WorkspaceStage::run(&context).expect("workspace should be created");

        let output = SquashFsStage::run(&context).expect("squashfs image should be created");

        assert_eq!(output, context.config.layout.filesystem_squashfs());
        assert!(output.exists());
    }

    // Real miniature ISO fixtures. No rootfs, appliance build,
    // package downloads or privileged operations are involved.
    fn verified_iso_fixture(directory: &TestDirectory, behavior: &str) -> IsoContext {
        let script = match behavior {
            "valid" => {
                r#"#!/bin/sh
set -eu
test "$#" -eq 4
adapter="${1#--xorriso=}"
test "$2" = "-o"
exec "$adapter" -as mkisofs -o "$3" -r "$4"
"#
            }
            "normalized" => {
                r#"#!/bin/sh
set -eu
test "$#" -eq 4
test "$2" = "-o"
exec /usr/bin/xorriso -as mkisofs -o "$3" -r "$4"
"#
            }
            "tampered" => {
                r#"#!/bin/sh
set -eu
test "$#" -eq 4
test "$2" = "-o"
adapter="${1#--xorriso=}"
printf 'tampered' > "$4/daia/config"
exec "$adapter" -as mkisofs -o "$3" -r "$4"
"#
            }
            "invalid" => {
                r#"#!/bin/sh
set -eu
test "$#" -eq 4
test "$2" = "-o"
printf 'not an ISO' > "$3"
exit 0
"#
            }
            _ => panic!("unsupported test behavior"),
        };

        let grub = directory.create_executable("fixture-grub", script);
        let source_iso = directory.create_file("source.iso");
        let output_iso = directory.path().join("output").join("fixture.iso");

        let context = IsoContext {
            config: IsoConfig {
                source_iso,
                output_iso,
                xorriso_command: PathBuf::from("/usr/bin/xorriso"),
                grub_mkrescue_command: grub,
                layout: Layout::new(directory.path().join("workspace")),
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        WorkspaceStage::run(&context).unwrap();

        let payload = context.config.layout.daia_payload();
        fs::create_dir_all(&payload).unwrap();

        fs::set_permissions(&payload, fs::Permissions::from_mode(0o755)).unwrap();

        let config = payload.join("config");
        fs::write(&config, b"original").unwrap();

        fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();

        context
    }

    fn assert_no_private_candidate(output: &Path) {
        let parent = output.parent().unwrap();

        for entry in fs::read_dir(parent).unwrap() {
            let name = entry.unwrap().file_name();

            assert!(
                !name.to_string_lossy().starts_with(".loom-iso-candidate-"),
                "temporary ISO candidate leaked"
            );
        }
    }

    #[test]
    fn verified_iso_publishes_valid_payload() {
        use std::os::unix::fs::MetadataExt;

        let directory = TestDirectory::create();
        let context = verified_iso_fixture(&directory, "valid");

        let output =
            GrubRescueStage::run(&context).expect("verified miniature ISO should be published");

        assert_eq!(output, context.config.output_iso);

        let metadata = fs::symlink_metadata(&output).unwrap();

        assert!(metadata.file_type().is_file());
        assert_eq!(metadata.permissions().mode() & 0o7777, 0o600);
        assert_eq!(metadata.nlink(), 1);

        assert_no_private_candidate(&output);
    }

    #[test]
    fn verified_iso_rejects_normalized_permissions() {
        let directory = TestDirectory::create();
        let context = verified_iso_fixture(&directory, "normalized");

        let error =
            GrubRescueStage::run(&context).expect_err("normalized ISO must not be published");

        assert!(error
            .to_string()
            .contains("ISO payload verification failed"));
        assert!(!context.config.output_iso.exists());

        assert_no_private_candidate(&context.config.output_iso);
    }

    #[test]
    fn verified_iso_rejects_tampered_content() {
        let directory = TestDirectory::create();
        let context = verified_iso_fixture(&directory, "tampered");

        let error = GrubRescueStage::run(&context).expect_err("tampered ISO must not be published");

        assert!(error
            .to_string()
            .contains("ISO payload verification failed"));
        assert!(!context.config.output_iso.exists());

        assert_no_private_candidate(&context.config.output_iso);
    }

    #[test]
    fn verified_iso_rejects_invalid_image_after_successful_packager() {
        let directory = TestDirectory::create();
        let context = verified_iso_fixture(&directory, "invalid");

        let error = GrubRescueStage::run(&context).expect_err("invalid ISO must not be published");

        assert!(error
            .to_string()
            .contains("ISO payload verification failed"));
        assert!(!context.config.output_iso.exists());

        assert_no_private_candidate(&context.config.output_iso);
    }

    #[test]
    fn verified_iso_rejects_symlinked_output_parent() {
        let directory = TestDirectory::create();
        let mut context = verified_iso_fixture(&directory, "valid");
        let real = directory.path().join("real-output");
        let alias = directory.path().join("alias-output");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        context.config.output_iso = alias.join("fixture.iso");
        assert!(GrubRescueStage::run(&context).is_err());
        assert!(!real.join("fixture.iso").exists());
    }

    #[test]
    fn verified_iso_rejects_writable_output_parent() {
        let directory = TestDirectory::create();
        let mut context = verified_iso_fixture(&directory, "valid");
        let parent = directory.path().join("writable-output");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        context.config.output_iso = parent.join("fixture.iso");
        let result = GrubRescueStage::run(&context);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let error = result.expect_err("Writable output parent must be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!context.config.output_iso.exists());
    }

    #[test]
    fn verified_iso_preserves_existing_output() {
        let directory = TestDirectory::create();
        let context = verified_iso_fixture(&directory, "valid");
        let output = &context.config.output_iso;

        fs::create_dir_all(output.parent().unwrap()).unwrap();
        fs::write(output, b"existing ISO").unwrap();

        let error =
            GrubRescueStage::run(&context).expect_err("existing output must not be replaced");

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(output).unwrap(), b"existing ISO");

        assert_no_private_candidate(output);
    }

    #[test]
    fn creates_grub_rescue_iso() {
        let directory = TestDirectory::create();

        let xorriso = directory.create_executable("xorriso", include_str!("test_xorriso.sh"));
        let grub =
            directory.create_executable("grub-mkrescue", include_str!("test_grub_mkrescue.sh"));

        let source_iso = directory.create_file("source.iso");
        let output_iso = directory.path().join("output").join("appliance.iso");

        let context = IsoContext {
            config: IsoConfig {
                source_iso,
                output_iso: output_iso.clone(),
                xorriso_command: xorriso,
                grub_mkrescue_command: grub,
                layout: Layout::new(directory.path()),
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        WorkspaceStage::run(&context).expect("workspace should be created");

        let output = GrubRescueStage::run(&context).expect("GRUB rescue ISO should be created");
        assert_eq!(output, output_iso);
        assert!(output.is_file());
    }
    #[test]
    fn accepts_existing_source_iso_file() {
        let directory = TestDirectory::create();
        let source_iso = directory.create_file("source.iso");
        let context = iso_context(&source_iso, None);

        SourceIsoStage::run(&context).expect("existing source ISO should be accepted");
    }
    #[test]
    fn rejects_source_iso_directory() {
        let directory = TestDirectory::create();
        let context = iso_context(directory.path(), None);

        let error =
            SourceIsoStage::run(&context).expect_err("source ISO directory should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
    #[test]
    fn rejects_missing_source_iso() {
        let directory = TestDirectory::create();
        let source_iso = directory.path().join("missing.iso");
        let context = iso_context(&source_iso, None);

        let error =
            SourceIsoStage::run(&context).expect_err("missing source ISO should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
    #[test]
    fn returns_error_when_kernel_is_missing() {
        let boot_directory = TestDirectory::create();

        boot_directory.create_file("initrd.img-6.12.0-amd64");

        let error =
            find_kernel(boot_directory.path()).expect_err("missing kernel should return an error");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn returns_error_when_multiple_kernels_exist() {
        let boot_directory = TestDirectory::create();

        boot_directory.create_file("vmlinuz-6.12.0-amd64");
        boot_directory.create_file("vmlinuz-6.13.0-amd64");

        let error = find_kernel(boot_directory.path())
            .expect_err("multiple kernels should return an error");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn finds_single_initramfs() {
        let boot_directory = TestDirectory::create();
        let expected = boot_directory.create_file("initrd.img-6.12.0-amd64");

        boot_directory.create_file("vmlinuz-6.12.0-amd64");
        boot_directory.create_file("config-6.12.0-amd64");

        let initramfs = find_initramfs(boot_directory.path()).expect("initramfs should be found");

        assert_eq!(initramfs, expected);
    }

    #[test]
    fn returns_error_when_initramfs_is_missing() {
        let boot_directory = TestDirectory::create();

        boot_directory.create_file("vmlinuz-6.12.0-amd64");

        let error = find_initramfs(boot_directory.path())
            .expect_err("missing initramfs should return an error");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn returns_error_when_multiple_initramfs_images_exist() {
        let boot_directory = TestDirectory::create();

        boot_directory.create_file("initrd.img-6.12.0-amd64");
        boot_directory.create_file("initrd.img-6.13.0-amd64");

        let error = find_initramfs(boot_directory.path())
            .expect_err("multiple initramfs images should return an error");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn accepts_tool_with_successful_version_command() {
        let directory = TestDirectory::create();

        let squashfs = directory.create_executable(
            "strict-squashfs",
            "#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = \"-version\" ]\n",
        );

        let xorriso = directory.create_executable(
            "strict-xorriso",
            "#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = \"--version\" ]\n",
        );

        let grub = directory.create_executable(
            "strict-grub",
            "#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = \"--version\" ]\n",
        );

        assert!(validate_tool(&squashfs, "--version").is_err());
        assert!(validate_tool(&xorriso, "-version").is_err());
        assert!(validate_tool(&grub, "-version").is_err());

        let context = IsoContext {
            config: IsoConfig {
                mksquashfs_command: squashfs,
                xorriso_command: xorriso,
                grub_mkrescue_command: grub,
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        ToolValidationStage::run(&context)
            .expect("each build tool must receive its supported version argument");
    }
    #[test]
    fn rejects_missing_tool() {
        let directory = TestDirectory::create();
        let tool = directory.path().join("missing-tool");

        let error = validate_tool(&tool, "--version").expect_err("missing tool should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
    #[test]
    fn rejects_tool_with_failing_version_command() {
        let directory = TestDirectory::create();

        let tool = directory.create_executable("mksquashfs", "#!/bin/sh\nexit 1\n");

        let context = IsoContext {
            config: IsoConfig {
                mksquashfs_command: tool,
                ..iso_context(Path::new("debian.iso"), None).config
            },
            state: IsoState::default(),
        };

        let error = ToolValidationStage::run(&context)
            .expect_err("failed version command must reject the tool");

        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(error.to_string().contains("required tool failed:"));
        assert!(error.to_string().contains("mksquashfs"));
        assert!(error.to_string().contains("exit status: 1"));
    }
    #[test]
    fn rejects_non_executable_tool() {
        let directory = TestDirectory::create();
        let tool = directory.create_file("tool");

        let error = validate_tool(&tool, "--version").expect_err("non-executable tool should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }
    #[test]
    fn accepts_valid_metadata() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = valid_metadata(&source_iso);
        let context = iso_context(&source_iso, Some(metadata));

        MetadataValidationStage::run(&context).expect("valid metadata should be accepted");
    }
    #[test]
    fn accepts_single_boot_mode() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        MetadataValidationStage::run(&context)
            .expect("single supported boot mode should be accepted");
    }
    #[test]
    fn rejects_missing_metadata() {
        let source_iso = PathBuf::from("debian.iso");
        let context = iso_context(&source_iso, None);

        let error = MetadataValidationStage::run(&context)
            .expect_err("missing metadata should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_metadata_for_different_source_iso() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = valid_metadata(Path::new("other.iso"));
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("metadata for another source ISO should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_non_debian_distribution() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Ubuntu".to_owned(),
            "24.04".to_owned(),
            "noble".to_owned(),
            "amd64".to_owned(),
            "live".to_owned(),
            vec![BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("non-Debian metadata should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_empty_version() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            String::new(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error =
            MetadataValidationStage::run(&context).expect_err("empty version should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_whitespace_only_version() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "   ".to_owned(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("whitespace-only version should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_empty_codename() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            String::new(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error =
            MetadataValidationStage::run(&context).expect_err("empty codename should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_whitespace_only_codename() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "   ".to_owned(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("whitespace-only codename should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_empty_architecture() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            String::new(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("empty architecture should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_whitespace_only_architecture() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            "   ".to_owned(),
            "netinst".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("whitespace-only architecture should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_empty_media_type() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            String::new(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("empty media type should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_whitespace_only_media_type() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            "   ".to_owned(),
            vec![BootMode::Bios, BootMode::Uefi],
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("whitespace-only media type should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    #[test]
    fn rejects_empty_boot_modes() {
        let source_iso = PathBuf::from("debian.iso");
        let metadata = IsoMetadata::new(
            source_iso.clone(),
            "Debian".to_owned(),
            "13.1.0".to_owned(),
            "trixie".to_owned(),
            "amd64".to_owned(),
            "netinst".to_owned(),
            Vec::new(),
        );
        let context = iso_context(&source_iso, Some(metadata));

        let error = MetadataValidationStage::run(&context)
            .expect_err("empty boot modes should be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    struct SuccessfulInspector {
        metadata: IsoMetadata,
    }

    impl IsoInspector for SuccessfulInspector {
        fn inspect(&self, _path: &Path) -> Result<IsoMetadata, InspectError> {
            Ok(self.metadata.clone())
        }
    }

    struct FailingInspector;

    impl IsoInspector for FailingInspector {
        fn inspect(&self, _path: &Path) -> Result<IsoMetadata, InspectError> {
            Err(InspectError::InvalidDiskInfo {
                reason: "test failure",
            })
        }
    }
    #[test]
    fn returns_inspected_metadata() {
        let source_iso = PathBuf::from("debian.iso");
        let expected = valid_metadata(&source_iso);
        let context = iso_context(&source_iso, None);
        let inspector = SuccessfulInspector {
            metadata: expected.clone(),
        };

        let metadata =
            InspectionStage::run(&context, &inspector).expect("inspection should succeed");

        assert_eq!(metadata, expected);
    }
    #[test]
    fn converts_inspection_error_to_io_error() {
        let source_iso = PathBuf::from("debian.iso");
        let context = iso_context(&source_iso, None);

        let error = InspectionStage::run(&context, &FailingInspector)
            .expect_err("inspection failure should return an error");

        assert_eq!(error.kind(), std::io::ErrorKind::Other);
    }
}
