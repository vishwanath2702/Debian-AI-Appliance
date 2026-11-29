//! High-level orchestration for the DAIA engine.

mod apt_query;
mod benchmark;
mod benchmark_monitoring;
pub mod benchmark_ollama;
mod benchmark_ollama_runner;
mod benchmark_ollama_transport;
mod export_artifact_verification;
mod export_install_snapshot;
pub mod export_ipc;
pub mod hardware_monitor;
pub mod ollama_export;
pub mod ollama_inventory;
pub use benchmark::{BenchmarkExecutor, BenchmarkInferenceRunner};
pub use benchmark_monitoring::{BenchmarkHardwareObservations, BenchmarkHardwareWorker};
pub use benchmark_ollama_runner::OllamaBenchmarkRunner;
pub use hardware_monitor::{
    HardwareMonitor, HardwareSample, HardwareTelemetrySource, LinuxHardwareTelemetrySource,
};
mod bootstrap;
mod bootstrapper;
mod context;
mod installation;
mod iso_refresh;
mod mmdebstrap;
mod model_realization;
mod reconciliation;
mod secure_copy;
mod verification;
mod workflow;

pub use installation::{
    DryRunInstallationExecutor, InstallationCommandRunner, InstallationExecutor,
    InstallationFirmwareMode, InstallationOperation, InstallationOperationExecutor,
    InstallationPlan, PreparedApplianceInstallation, PreparedInstallation,
    ProcessInstallationCommandRunner, SystemInstallationOperationExecutor,
    default_installation_mounts, default_installation_partitions,
    detect_installation_firmware_mode, validate_installation_commands,
};

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    path::PathBuf,
};

pub use bootstrap::BootstrapConfig;
pub use bootstrapper::Bootstrapper;
pub use context::BuildContext;
use executor::{ExecuteError, RootfsRunError};
use inspector::{
    ContentInspectError, ContentInspector, GgufMetadata, ModelInspectError, StorageInspectError,
    StorageInspector, inspect_model_artifact,
};
pub use iso_refresh::IsoRefreshInputs;
pub use mmdebstrap::{MmdebstrapBootstrapper, MmdebstrapError};
use model::{
    ApplianceProfile, Capability, ContentImportDestination, ContentImportIntent, ContentRepository,
    ContentSource, CurrentResource, CurrentRevision, CurrentStateProposal, DiscoveredContent,
    DiscoveredStorage, ExternalContentItem, ExternalContentItemId, ImportedContentItem,
    InferenceEngineArchitectureSupport, InferenceEngineId, InstallationIntent, Observation,
    ObservationSourceId, ObservationTimestamp, Plan, ResourceId, SchemaVersion,
    ServiceCurrentState, ServiceDesiredState, StorageKind, VerificationConditionResult,
    VerificationEvidenceReference, VerificationOverallResult, VerificationProviderId,
    VerificationProviderVersion, VerificationRequest, VerificationResult, VerificationResultId,
    VerificationRuleReference, VerificationTimestamp,
};
pub use model::{ModelRealization, ModelRealizationId};
pub use model_realization::{
    ModelRealizationExecutor, OllamaCommandRunner, OllamaModelRealizationExecutor,
    ProcessOllamaCommandRunner, RestrictedOllamaRunner,
};

use planner::{PlanError, Planner};
use registry::{PackageRepository, Registry};
use resolver::Resolver;
use workflow::IsoWorkflow;
pub use workflow::verify_desktop_rootfs;

/// Error returned when an appliance build cannot be completed.
#[derive(Debug)]
pub enum BuildError {
    /// An execution plan could not be produced.
    Plan(PlanError),

    /// The build workspace could not be prepared.
    Workspace(std::io::Error),

    /// The root filesystem could not be bootstrapped.
    Bootstrap(MmdebstrapError),

    /// The generated plan could not be executed inside the root filesystem.
    Rootfs(ExecuteError<RootfsRunError>),

    /// The bootable ISO image could not be generated.
    Iso(ExecuteError<std::io::Error>),
}

impl Display for BuildError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(error) => write!(formatter, "failed to build execution plan: {error}"),
            Self::Workspace(error) => {
                write!(formatter, "failed to prepare build workspace: {error}")
            }
            Self::Bootstrap(error) => {
                write!(formatter, "failed to bootstrap root filesystem: {error}")
            }
            Self::Rootfs(error) => {
                write!(
                    formatter,
                    "failed to execute root filesystem build: {error}"
                )
            }
            Self::Iso(error) => {
                write!(formatter, "failed to generate ISO image: {error}")
            }
        }
    }
}

impl Error for BuildError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Plan(error) => Some(error),
            Self::Workspace(error) => Some(error),
            Self::Bootstrap(error) => Some(error),
            Self::Rootfs(error) => Some(error),
            Self::Iso(error) => Some(error),
        }
    }
}
impl From<PlanError> for BuildError {
    fn from(error: PlanError) -> Self {
        Self::Plan(error)
    }
}

impl From<MmdebstrapError> for BuildError {
    fn from(error: MmdebstrapError) -> Self {
        Self::Bootstrap(error)
    }
}

impl From<ExecuteError<RootfsRunError>> for BuildError {
    fn from(error: ExecuteError<RootfsRunError>) -> Self {
        Self::Rootfs(error)
    }
}

impl From<ExecuteError<std::io::Error>> for BuildError {
    fn from(error: ExecuteError<std::io::Error>) -> Self {
        Self::Iso(error)
    }
}
mod backend;

pub use backend::{BuildBackend, IsoBackend, RootfsBackend, RunnerBackend};
/// A non-executed operation required to import external content.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContentImportOperation {
    /// Import one selected external content item.
    ImportItem {
        /// Resolved external content item to import.
        item: ExternalContentItem,

        /// Destination for the imported content.
        destination: ContentImportDestination,
    },
}
/// Executes one planned external content import operation.
pub trait ContentImportOperationExecutor {
    /// Error produced while executing an operation.
    type Error;

    /// Executes one content import operation.
    ///
    /// # Errors
    ///
    /// Returns an executor-specific error if the operation fails.
    fn execute_operation(
        &mut self,
        operation: &ContentImportOperation,
    ) -> Result<ImportedContentItem, Self::Error>;
}
/// Non-destructive content import executor used for validation and previews.
#[derive(Clone, Debug, Default)]
pub struct DryRunContentImportOperationExecutor {
    operations: Vec<ContentImportOperation>,
}

impl DryRunContentImportOperationExecutor {
    /// Returns content import operations recorded during execution.
    #[must_use]
    pub fn executed_operations(&self) -> &[ContentImportOperation] {
        &self.operations
    }
}

impl ContentImportOperationExecutor for DryRunContentImportOperationExecutor {
    type Error = std::convert::Infallible;

    fn execute_operation(
        &mut self,
        operation: &ContentImportOperation,
    ) -> Result<ImportedContentItem, Self::Error> {
        self.operations.push(operation.clone());

        match operation {
            ContentImportOperation::ImportItem { item, destination } => {
                let file_name = item
                    .path()
                    .file_name()
                    .expect("prepared content import item should have a file name");

                Ok(ImportedContentItem::new(
                    item.id().clone(),
                    std::path::Path::new(destination.path()).join(file_name),
                ))
            }
        }
    }
}
/// Provides filesystem operations required by external content import.
pub trait ContentImportFileSystem {
    /// Error produced by a filesystem operation.
    type Error;

    /// Copies one external content item to its import destination.
    ///
    /// # Errors
    ///
    /// Returns a filesystem-specific error if the copy fails.
    fn copy_item(
        &mut self,
        item: &ExternalContentItem,
        destination: &ContentImportDestination,
    ) -> Result<ImportedContentItem, Self::Error>;
}
/// Performs external content import using the host filesystem.
#[derive(Clone, Debug, Default)]
pub struct SystemContentImportFileSystem {
    root: Option<std::path::PathBuf>,
}

impl SystemContentImportFileSystem {
    /// Creates a system content import filesystem.
    #[must_use]
    pub const fn new() -> Self {
        Self { root: None }
    }

    /// Creates a system content import filesystem rooted beneath a target directory.
    #[must_use]
    pub fn with_root(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            root: Some(root.into()),
        }
    }

    fn destination_path(&self, destination: &ContentImportDestination) -> std::path::PathBuf {
        match &self.root {
            Some(root) => root.join(
                std::path::Path::new(destination.path())
                    .strip_prefix("/")
                    .unwrap_or_else(|_| std::path::Path::new(destination.path())),
            ),
            None => std::path::PathBuf::from(destination.path()),
        }
    }
}
/// Copies bytes while reporting cumulative progress.
fn copy_with_progress<R, W, F>(
    reader: &mut R,
    writer: &mut W,
    mut progress: F,
) -> std::io::Result<u64>
where
    R: std::io::Read,
    W: std::io::Write,
    F: FnMut(u64),
{
    let mut buffer = [0_u8; 64 * 1024];
    let mut copied = 0_u64;

    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => return Ok(copied),
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };

        writer.write_all(&buffer[..count])?;
        copied += count as u64;
        progress(copied);
    }
}

#[cfg(test)]
mod content_copy_progress_tests {
    use super::copy_with_progress;
    use std::io::{self, Cursor, Write};

    #[test]
    fn empty_copy_reports_zero_bytes() {
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        let mut updates = Vec::new();

        let copied = copy_with_progress(&mut input, &mut output, |bytes| updates.push(bytes))
            .expect("copy empty content");

        assert_eq!(copied, 0);
        assert!(output.is_empty());
        assert!(updates.is_empty());
    }

    #[test]
    fn copy_reports_cumulative_bytes_across_chunks() {
        let data = vec![0x5a; 150_000];
        let mut input = Cursor::new(data.clone());
        let mut output = Vec::new();
        let mut updates = Vec::new();

        let copied = copy_with_progress(&mut input, &mut output, |bytes| updates.push(bytes))
            .expect("copy content");

        assert_eq!(copied, data.len() as u64);
        assert_eq!(output, data);
        assert_eq!(updates, vec![65_536, 131_072, 150_000]);
    }

    struct FailingWriter {
        accepted: usize,
    }

    impl Write for FailingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.accepted >= 4 {
                return Err(io::Error::other("simulated write failure"));
            }

            let count = bytes.len().min(4 - self.accepted);
            self.accepted += count;
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn failed_write_does_not_report_unfinished_chunk() {
        let mut input = Cursor::new(vec![0x5a; 16]);
        let mut output = FailingWriter { accepted: 0 };
        let mut updates = Vec::new();

        let result = copy_with_progress(&mut input, &mut output, |bytes| updates.push(bytes));

        assert!(result.is_err());
        assert_eq!(output.accepted, 4);
        assert!(updates.is_empty());
    }
}

#[cfg(test)]
mod content_filesystem_progress_tests {
    use super::SystemContentImportFileSystem;
    use model::{ContentImportDestination, ContentSourceId, ExternalContentItem};

    #[test]
    fn filesystem_copy_reports_real_cumulative_bytes() {
        let workspace = tempfile::tempdir().expect("temporary workspace");
        let source = workspace.path().join("progress-test.gguf");
        let destination = workspace.path().join("imported");

        let bytes = vec![0x5a; 150_000];
        std::fs::write(&source, &bytes).expect("write source");

        let item = ExternalContentItem::new(ContentSourceId::new("progress-test"), source);

        let destination_intent =
            ContentImportDestination::new(destination.to_str().expect("destination UTF-8"));

        let mut filesystem = SystemContentImportFileSystem::new();
        let mut updates = Vec::new();

        let imported = filesystem
            .copy_item_with_progress(&item, &destination_intent, &mut |copied| {
                updates.push(copied)
            })
            .expect("copy content with progress");

        assert_eq!(
            std::fs::read(imported.path()).expect("read imported content"),
            bytes
        );

        assert_eq!(updates, vec![65_536, 131_072, 150_000]);
    }
}

#[cfg(target_os = "linux")]
fn validate_content_import_directory_descriptor(
    directory: &std::os::fd::OwnedFd,
    allow_sticky_parent: bool,
) -> std::io::Result<()> {
    let metadata = rustix::fs::fstat(directory)?;
    let effective_uid = rustix::process::geteuid().as_raw();

    if metadata.st_uid != 0 && metadata.st_uid != effective_uid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "content import directory has an untrusted owner",
        ));
    }

    let writable_by_others = metadata.st_mode & 0o022 != 0;
    let sticky = metadata.st_mode & 0o1000 != 0;

    // Permit trusted sticky ancestors such as /tmp, but never
    // permit an unsafe writable final import destination.
    if writable_by_others
        && !(allow_sticky_parent && sticky && metadata.st_uid == 0)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "content import directory has unsafe write permissions",
        ));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn open_content_import_directory(path: &std::path::Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    use std::path::Component;

    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "content import directory must be absolute",
        ));
    }

    let mut directory = rustix::fs::open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;

    validate_content_import_directory_descriptor(&directory, true)?;

    for component in path.components() {
        let Component::Normal(name) = component else {
            if matches!(component, Component::RootDir | Component::CurDir) {
                continue;
            }

            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid content import directory component",
            ));
        };

        validate_content_import_directory_descriptor(&directory, true)?;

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
    }

    validate_content_import_directory_descriptor(&directory, false)?;

    Ok(directory)
}

#[cfg(target_os = "linux")]
fn create_content_import_temporary_file(
    directory: &std::os::fd::OwnedFd,
) -> std::io::Result<(String, std::fs::File)> {
    use rustix::fs::{Mode, OFlags};

    for _ in 0..16 {
        let mut random = [0_u8; 16];
        let filled = rustix::rand::getrandom(&mut random, rustix::rand::GetRandomFlags::empty())?;

        if filled != random.len() {
            return Err(std::io::Error::other(
                "incomplete content import temporary-name randomness",
            ));
        }

        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();

        let name = format!(".daia-import-{suffix}");

        match rustix::fs::openat(
            directory,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        ) {
            Ok(fd) => return Ok((name, std::fs::File::from(fd))),
            Err(rustix::io::Errno::EXIST) => continue,
            Err(error) => return Err(error.into()),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "unable to allocate unique content import temporary file",
    ))
}

impl SystemContentImportFileSystem {
    /// Copies one content item and reports cumulative bytes transferred.
    ///
    /// The callback runs only after a complete write to the destination.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if validation, copying, or publication fails.
    pub fn copy_item_with_progress(
        &mut self,
        item: &ExternalContentItem,
        destination: &ContentImportDestination,
        progress: &mut dyn FnMut(u64),
    ) -> Result<ImportedContentItem, std::io::Error> {
        let file_name = item.path().file_name().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "external content item path has no file name",
            )
        })?;

        let requested_destination = std::path::Path::new(destination.path());

        if requested_destination.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::Prefix(_)
            )
        }) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "content import destination contains invalid path components",
            ));
        }

        let destination = self.destination_path(destination);

        #[cfg(target_os = "linux")]
        let destination_directory_fd = open_content_import_directory(&destination)?;

        #[cfg(not(target_os = "linux"))]
        {
            for component in destination
                .ancestors()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                match std::fs::symlink_metadata(component) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!(
                                "content import destination contains a symlink: {}",
                                component.display()
                            ),
                        ));
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }

            std::fs::create_dir_all(&destination)?;
        }

        let destination = destination.join(file_name);

        #[cfg(target_os = "linux")]
        let mut source_file = {
            use rustix::fs::{Mode, OFlags, ResolveFlags};

            let root_fd = rustix::fs::open(
                "/",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?;

            let source_path = item.path();
            if !source_path.is_absolute()
                || source_path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "content import source must be an absolute path without parent traversal",
                ));
            }

            let relative_source = source_path.strip_prefix("/").map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "invalid content import source path",
                )
            })?;

            let fd = rustix::fs::openat2(
                &root_fd,
                relative_source,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
            )?;

            std::fs::File::from(fd)
        };

        #[cfg(not(target_os = "linux"))]
        let mut source_file = {
            for component in item
                .path()
                .parent()
                .into_iter()
                .flat_map(std::path::Path::ancestors)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                match std::fs::symlink_metadata(component) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!(
                                "content import source contains a directory symlink: {}",
                                component.display()
                            ),
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => return Err(error),
                }
            }

            std::fs::File::open(item.path())?
        };

        if !source_file.metadata()?.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "content import source must be a regular file",
            ));
        }

        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{AtFlags, RenameFlags};
            use std::os::unix::fs::PermissionsExt;

            let (temporary_name, mut temporary_file) =
                create_content_import_temporary_file(&destination_directory_fd)?;

            let result = (|| -> std::io::Result<()> {
                copy_with_progress(&mut source_file, &mut temporary_file, &mut *progress)?;

                temporary_file.set_permissions(std::fs::Permissions::from_mode(0o644))?;

                temporary_file.sync_all()?;

                rustix::fs::renameat_with(
                    &destination_directory_fd,
                    temporary_name.as_str(),
                    &destination_directory_fd,
                    file_name,
                    RenameFlags::NOREPLACE,
                )?;

                Ok(())
            })();

            drop(temporary_file);

            if result.is_err() {
                let _ = rustix::fs::unlinkat(
                    &destination_directory_fd,
                    temporary_name.as_str(),
                    AtFlags::empty(),
                );
            }

            result?;
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut destination_options = std::fs::OpenOptions::new();
            destination_options.write(true).create_new(true);

            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                destination_options.mode(0o600);
            }

            let mut destination_file = destination_options.open(&destination)?;

            if let Err(error) =
                copy_with_progress(&mut source_file, &mut destination_file, &mut *progress)
            {
                drop(destination_file);
                let _ = std::fs::remove_file(&destination);
                return Err(error);
            }

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                destination_file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            }
        }

        Ok(ImportedContentItem::new(item.id().clone(), destination))
    }
}

impl ContentImportFileSystem for SystemContentImportFileSystem {
    type Error = std::io::Error;

    fn copy_item(
        &mut self,
        item: &ExternalContentItem,
        destination: &ContentImportDestination,
    ) -> Result<ImportedContentItem, Self::Error> {
        self.copy_item_with_progress(item, destination, &mut |_| {})
    }
}
/// Executes content import operations against the host system.
#[derive(Clone, Debug)]
pub struct SystemContentImportOperationExecutor<F> {
    file_system: F,
}

impl<F> SystemContentImportOperationExecutor<F> {
    /// Creates a system content import operation executor.
    #[must_use]
    pub const fn new(file_system: F) -> Self {
        Self { file_system }
    }
}
impl SystemContentImportOperationExecutor<SystemContentImportFileSystem> {
    /// Executes a content import operation while reporting cumulative copied bytes.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the import operation fails.
    pub fn execute_operation_with_progress(
        &mut self,
        operation: &ContentImportOperation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<ImportedContentItem, std::io::Error> {
        match operation {
            ContentImportOperation::ImportItem { item, destination } => self
                .file_system
                .copy_item_with_progress(item, destination, progress),
        }
    }
}

impl<F> ContentImportOperationExecutor for SystemContentImportOperationExecutor<F>
where
    F: ContentImportFileSystem,
{
    type Error = F::Error;

    fn execute_operation(
        &mut self,
        operation: &ContentImportOperation,
    ) -> Result<ImportedContentItem, Self::Error> {
        match operation {
            ContentImportOperation::ImportItem { item, destination } => {
                self.file_system.copy_item(item, destination)
            }
        }
    }
}
/// Error returned when external content cannot be prepared for import.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PrepareContentImportError {
    /// A selected external content item could not be resolved.
    UnknownItem(ExternalContentItemId),
}

impl Display for PrepareContentImportError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownItem(item_id) => {
                write!(
                    formatter,
                    "selected external content item not found: {item_id}"
                )
            }
        }
    }
}

impl std::error::Error for PrepareContentImportError {}
/// A validated external content import ready for execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedContentImport {
    intent: ContentImportIntent,
    items: Vec<ExternalContentItem>,
    destination: ContentImportDestination,
}
impl PreparedContentImport {
    /// Creates a prepared external content import.
    #[must_use]
    const fn new(
        intent: ContentImportIntent,
        items: Vec<ExternalContentItem>,
        destination: ContentImportDestination,
    ) -> Self {
        Self {
            intent,
            items,
            destination,
        }
    }
    /// Returns the confirmed content import intent.
    #[must_use]
    pub const fn intent(&self) -> &ContentImportIntent {
        &self.intent
    }

    /// Returns the resolved external content items.
    #[must_use]
    pub fn items(&self) -> &[ExternalContentItem] {
        &self.items
    }
    /// Returns the destination for imported content.
    #[must_use]
    pub const fn destination(&self) -> &ContentImportDestination {
        &self.destination
    }
    /// Builds the ordered content-import operations.
    #[must_use]
    pub fn operations(&self) -> Vec<ContentImportOperation> {
        self.intent
            .items()
            .iter()
            .map(|item_id| {
                self.items
                    .iter()
                    .find(|item| item.id() == item_id)
                    .expect("prepared content import should contain every selected item")
                    .clone()
            })
            .map(|item| ContentImportOperation::ImportItem {
                item,
                destination: self.destination.clone(),
            })
            .collect()
    }
    /// Executes the prepared content-import operations in order.
    ///
    /// # Errors
    ///
    /// Returns the first error produced by the operation executor.
    pub fn execute<E>(&self, executor: &mut E) -> Result<Vec<ImportedContentItem>, E::Error>
    where
        E: ContentImportOperationExecutor,
    {
        let mut imported_items = Vec::new();

        for operation in self.operations() {
            imported_items.push(executor.execute_operation(&operation)?);
        }

        Ok(imported_items)
    }
}
/// Whether discovered GPUs warrant NVIDIA driver evaluation.
///
/// This does not establish driver or CUDA compatibility.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuDriverDecision {
    /// GPU driver evaluation has not been performed.
    NotEvaluated,
    /// At least one NVIDIA GPU was discovered.
    EvaluateNvidiaDriver,
    /// No NVIDIA GPU was discovered.
    NoNvidiaDriverRequired,
}

/// Classifies discovered GPUs for later driver planning.
#[must_use]
pub fn gpu_driver_decision(gpus: &[facts::GpuFacts]) -> GpuDriverDecision {
    if gpus.iter().any(facts::GpuFacts::is_nvidia) {
        GpuDriverDecision::EvaluateNvidiaDriver
    } else {
        GpuDriverDecision::NoNvidiaDriverRequired
    }
}

/// Identifies the package metadata environment to inspect.
///
/// This is descriptive only. It does not execute APT commands, refresh
/// package indexes, or authorize package installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PackageQueryEnvironment {
    /// Inspect package metadata from the running system.
    LiveSystem,
    /// Inspect package metadata from an explicitly selected root filesystem.
    RootFilesystem(std::path::PathBuf),
}

/// Queries local APT package availability without installing packages.
///
/// An explicit rootfs uses isolated APT metadata. Live-system querying
/// remains unsupported until separately validated.
///
/// This advisory result never changes installation operations.
#[must_use]
pub fn query_package_availability(
    environment: &PackageQueryEnvironment,
    package: &str,
) -> PackageAvailability {
    match environment {
        PackageQueryEnvironment::LiveSystem => PackageAvailability::Indeterminate,
        PackageQueryEnvironment::RootFilesystem(rootfs) => {
            apt_query::query_rootfs_package_availability(rootfs, package)
        }
    }
}

/// Checks for minimal local APT metadata in a selected root filesystem.
///
/// This is a prerequisite only. It does not establish index freshness,
/// package availability, or isolation from host APT configuration.
/// No APT commands are executed.
pub fn rootfs_has_apt_metadata(rootfs: &std::path::Path) -> bool {
    if !rootfs.is_absolute() || !rootfs.is_dir() {
        return false;
    }

    let mut ancestor = std::path::PathBuf::new();

    for component in rootfs.components() {
        match component {
            std::path::Component::RootDir | std::path::Component::Normal(_) => {
                ancestor.push(component.as_os_str());
            }
            _ => return false,
        }

        let Ok(metadata) = std::fs::symlink_metadata(&ancestor) else {
            return false;
        };

        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return false;
        }
    }

    for relative in [
        "var",
        "var/lib",
        "var/lib/apt",
        "var/lib/apt/lists",
        "var/lib/dpkg",
    ] {
        if rootfs.join(relative).is_symlink() {
            return false;
        }
    }

    let status = rootfs.join("var/lib/dpkg/status");
    let lists = rootfs.join("var/lib/apt/lists");

    if !status.is_file() || status.is_symlink() {
        return false;
    }

    if !lists.is_dir() || lists.is_symlink() {
        return false;
    }

    let Ok(entries) = std::fs::read_dir(lists) else {
        return false;
    };

    entries.filter_map(Result::ok).any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = entry.path();

        let package_index = [
            "_Packages",
            "_Packages.lz4",
            "_Packages.gz",
            "_Packages.xz",
            "_Packages.bz2",
            "_Packages.zst",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix));

        package_index && path.is_file() && !path.is_symlink()
    })
}

/// Read-only assessment of a package candidate in a specified package environment.
///
/// This result does not authorize package installation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageAvailability {
    /// A package candidate was confirmed in the evaluated environment.
    Available,
    /// No installable candidate was found in the evaluated environment.
    Unavailable,
    /// The candidate could not be determined reliably.
    Indeterminate,
}

/// Conservatively checks the shape of a Debian package version.
///
/// This is not a complete implementation of Debian version comparison.
fn is_plausible_debian_version(version: &str) -> bool {
    let upstream = if let Some((epoch, remainder)) = version.split_once(':') {
        if epoch.is_empty() || !epoch.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        remainder
    } else {
        version
    };

    let mut characters = upstream.chars();

    if !characters
        .next()
        .is_some_and(|character| character.is_ascii_digit())
    {
        return false;
    }

    upstream.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '+' | '-' | '~' | ':')
    })
}

/// Interprets captured `apt-cache policy` output without executing APT.
///
/// The caller must independently establish the package-query environment,
/// command success, and trustworthiness of its package metadata.
/// This classification does not authorize installation.
pub fn parse_apt_candidate_availability(package: &str, output: &str) -> PackageAvailability {
    if package.is_empty()
        || package.chars().any(char::is_whitespace)
        || output.lines().next().map(str::trim) != Some(&format!("{package}:")[..])
    {
        return PackageAvailability::Indeterminate;
    }

    let candidates: Vec<&str> = output
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Candidate:"))
        .map(str::trim)
        .collect();

    if candidates.len() != 1 {
        return PackageAvailability::Indeterminate;
    }

    match candidates[0] {
        "(none)" => PackageAvailability::Unavailable,
        "" => PackageAvailability::Indeterminate,
        version if is_plausible_debian_version(version) => PackageAvailability::Available,
        _ => PackageAvailability::Indeterminate,
    }
}

/// Debian NVIDIA driver-family compatibility classification.
///
/// This does not guarantee that a package is available, installable,
/// or suitable for the running kernel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NvidiaDriverCompatibility {
    /// Compatibility has not been evaluated.
    NotEvaluated,
    /// GPU is listed for Debian's standard NVIDIA driver family.
    StandardDriver,
    /// GPU is listed for the Tesla 535 driver family.
    Tesla535Driver,
    /// GPU is known only to an unsupported legacy driver family.
    UnsupportedLegacy,
    /// No supported driver-family match has been established.
    Unknown,
}

/// Driver-family compatibility for one discovered GPU.
///
/// The PCI identifier preserves which GPU was evaluated.
/// This record does not authorize driver installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpuCompatibilityRecord {
    identifier: String,
    compatibility: NvidiaDriverCompatibility,
}

impl GpuCompatibilityRecord {
    /// Creates a GPU compatibility record.
    #[must_use]
    pub fn new(identifier: impl Into<String>, compatibility: NvidiaDriverCompatibility) -> Self {
        Self {
            identifier: identifier.into(),
            compatibility,
        }
    }

    /// Returns the discovered GPU identifier.
    #[must_use]
    pub fn identifier(&self) -> &str {
        &self.identifier
    }

    /// Returns the evaluated driver-family compatibility.
    #[must_use]
    pub const fn compatibility(&self) -> NvidiaDriverCompatibility {
        self.compatibility
    }
}

/// Evaluates NVIDIA driver-family database membership for one GPU.
///
/// The databases are supplied by the caller and are expected to use
/// Debian's eight-hex-digit PCI ID format.
///
/// This does not verify package availability, kernel compatibility,
/// Secure Boot support, or CUDA capability.
#[must_use]
pub fn evaluate_nvidia_driver_compatibility(
    gpu: &facts::GpuFacts,
    standard_ids: &str,
    tesla_535_ids: &str,
    legacy_ids: &str,
) -> NvidiaDriverCompatibility {
    if !gpu.is_nvidia() {
        return NvidiaDriverCompatibility::Unknown;
    }

    if gpu.matches_nvidia_pci_id_database(standard_ids) {
        NvidiaDriverCompatibility::StandardDriver
    } else if gpu.matches_nvidia_pci_id_database(tesla_535_ids) {
        NvidiaDriverCompatibility::Tesla535Driver
    } else if gpu.matches_nvidia_pci_id_database(legacy_ids) {
        NvidiaDriverCompatibility::UnsupportedLegacy
    } else {
        NvidiaDriverCompatibility::Unknown
    }
}

/// High-level orchestration entry point.

#[derive(Clone, Debug)]
pub struct Engine {
    planner: Planner,
}

impl Engine {
    /// Creates an engine from a provider registry.
    #[must_use]
    pub const fn from_registry(registry: Registry) -> Self {
        let resolver = Resolver::new(registry);
        let planner = Planner::new(resolver);

        Self { planner }
    }

    /// Builds an execution plan for a capability.
    ///
    /// # Errors
    ///
    /// Returns a [`PlanError`] if no provider can satisfy the
    /// requested capability.
    pub fn plan(&self, capability: &Capability) -> Result<Plan, PlanError> {
        self.planner.build(capability)
    }

    /// Builds and executes an appliance plan using the supplied backend.
    ///
    /// # Errors
    ///
    /// Returns a [`BuildError`] if planning or backend execution fails.
    pub fn build_with_backend<B>(
        &self,
        capability: &Capability,
        mut backend: B,
    ) -> Result<Plan, BuildError>
    where
        B: BuildBackend,
        BuildError: From<ExecuteError<B::Error>>,
    {
        let plan = self.plan(capability)?;

        backend.build(&plan).map_err(BuildError::from)?;

        Ok(plan)
    }
    /// Builds execution plans for an appliance profile.
    ///
    /// # Errors
    ///
    /// Returns a [`PlanError`] if any capability in the profile cannot
    /// be satisfied by a provider.
    pub fn plan_profile(&self, profile: &ApplianceProfile) -> Result<Vec<Plan>, PlanError> {
        self.planner.build_profile(profile)
    }

    /// Plans an installation intent against the supplied appliance profile.
    ///
    /// # Errors
    ///
    /// Returns a [`PlanError`] if the selected appliance profile cannot be planned.
    pub fn plan_installation(
        &self,
        intent: &InstallationIntent,
        profile: &ApplianceProfile,
    ) -> Result<Vec<Plan>, PlanError> {
        debug_assert_eq!(intent.profile_name(), profile.name());

        self.plan_profile(profile)
    }

    /// Discovers external content using the supplied content inspector.
    ///
    /// # Errors
    ///
    /// Returns a [`ContentInspectError`] if content discovery fails.
    pub fn discover_content<I>(
        &self,
        source: &ContentSource,
        inspector: &I,
    ) -> Result<Vec<DiscoveredContent>, ContentInspectError>
    where
        I: ContentInspector,
    {
        inspector.inspect(source)
    }
    /// Enumerates importable items from discovered external content.
    ///
    /// # Errors
    ///
    /// Returns a [`ContentInspectError`] if content enumeration fails.
    pub fn external_content_items<I>(
        &self,
        content: &DiscoveredContent,
        inspector: &I,
    ) -> Result<Vec<ExternalContentItem>, ContentInspectError>
    where
        I: ContentInspector,
    {
        inspector.items(content)
    }
    /// Discovers all importable items from a content repository.
    ///
    /// # Errors
    ///
    /// Returns a [`ContentInspectError`] if content discovery or enumeration fails.
    pub fn repository_content_items<I>(
        &self,
        repository: &ContentRepository,
        inspector: &I,
    ) -> Result<Vec<ExternalContentItem>, ContentInspectError>
    where
        I: ContentInspector,
    {
        let mut items = Vec::new();

        for source in repository.sources() {
            for content in self.discover_content(source, inspector)? {
                items.extend(self.external_content_items(&content, inspector)?);
            }
        }

        Ok(items)
    }
    /// Inspects an external content item when it is a recognized AI model artifact.
    ///
    /// # Errors
    ///
    /// Returns a [`ModelInspectError`] when the item cannot be read or a recognized
    /// model artifact is malformed.
    pub fn inspect_external_model(
        &self,
        item: &ExternalContentItem,
    ) -> Result<Option<GgufMetadata>, ModelInspectError> {
        inspect_model_artifact(item.path())
    }

    /// Returns DAIA's known architecture support for the inference engine.
    #[must_use]
    pub fn inference_engine_supports_architecture(
        &self,
        architecture: &str,
        engine_id: &InferenceEngineId,
    ) -> InferenceEngineArchitectureSupport {
        if engine_id == &InferenceEngineId::llama_cpp() && architecture == "llama" {
            InferenceEngineArchitectureSupport::Supported
        } else {
            InferenceEngineArchitectureSupport::Unknown
        }
    }

    /// Prepares confirmed external content for later import.
    #[must_use]
    pub fn prepare_content_import(
        &self,
        intent: ContentImportIntent,
        items: Vec<ExternalContentItem>,
        destination: ContentImportDestination,
    ) -> Result<PreparedContentImport, PrepareContentImportError> {
        for item_id in intent.items() {
            if !items.iter().any(|item| item.id() == item_id) {
                return Err(PrepareContentImportError::UnknownItem(item_id.clone()));
            }
        }

        Ok(PreparedContentImport::new(intent, items, destination))
    }
    /// Applies a prepared content import to an existing installed appliance.
    ///
    /// Successfully imported content is recorded in the appliance's persisted
    /// desired state together with matching model realization intents.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if content import or appliance-state persistence fails.
    pub fn apply_post_install_content_import(
        &self,
        prepared: &PreparedContentImport,
        model_realization_intents: &[model::ModelRealizationIntent],
        root: impl AsRef<std::path::Path>,
    ) -> Result<(), std::io::Error> {
        self.apply_post_install_content_import_with_progress(
            prepared,
            model_realization_intents,
            root,
            &mut |_| {},
        )
    }

    /// Applies a prepared content import while reporting cumulative copied bytes.
    ///
    /// The callback reports progress for each imported item.
    /// Appliance state is persisted only after all imports succeed.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if content import or state persistence fails.
    pub fn apply_post_install_content_import_with_progress(
        &self,
        prepared: &PreparedContentImport,
        model_realization_intents: &[model::ModelRealizationIntent],
        root: impl AsRef<std::path::Path>,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), std::io::Error> {
        let root = root.as_ref();

        let mut executor = SystemContentImportOperationExecutor::new(
            SystemContentImportFileSystem::with_root(root),
        );

        let mut imported_content = Vec::new();

        for operation in prepared.operations() {
            imported_content.push(executor.execute_operation_with_progress(&operation, progress)?);
        }

        let mut appliance_state = state::ApplianceState::read_from_root(root)?;
        appliance_state.apply_content_imports(imported_content, model_realization_intents);
        appliance_state.write_to_root(root)
    }

    /// Discovers hardware facts for the current system.
    ///
    /// # Errors
    ///
    /// Returns an error when system hardware facts cannot be discovered.
    pub fn discover_hardware(&self) -> std::io::Result<facts::HardwareFacts> {
        facts::discover_hardware()
    }

    /// Returns whether desired service state differs from accepted Current State.
    #[must_use]
    pub fn service_state_differs(
        &self,
        desired: &ServiceDesiredState,
        current: &ServiceCurrentState,
    ) -> bool {
        reconciliation::service_state_differs(desired, current)
    }

    /// Reconciles a service against accepted Current State.
    ///
    /// # Errors
    ///
    /// Returns an error if a required service transition cannot be executed.
    pub fn reconcile_service(
        &self,
        service: &str,
        desired: &ServiceDesiredState,
        current: &CurrentResource<ServiceCurrentState>,
    ) -> std::io::Result<()> {
        reconciliation::reconcile_service_system(service, desired, current)
    }

    /// Accepts a verified Current State proposal at the caller-supplied revision.
    #[must_use]
    pub fn accept_current_state_proposal<T>(
        &self,
        proposal: CurrentStateProposal<T>,
        verification: &VerificationResult,
        revision: CurrentRevision,
    ) -> Option<CurrentResource<T>> {
        verification::accept_current_state_proposal(proposal, verification, revision)
    }

    /// Proposes service Current State from a stable service observation.
    #[must_use]
    pub fn propose_service_current_state(
        &self,
        observation: &Observation<facts::ServiceFacts>,
    ) -> Option<CurrentStateProposal<ServiceCurrentState>> {
        verification::propose_service_current_state(observation)
    }

    /// Aggregates evaluated condition results for a verification request.
    pub fn aggregate_verification(
        &self,
        request: &VerificationRequest,
        condition_results: &[VerificationConditionResult],
    ) -> VerificationOverallResult {
        verification::aggregate_verification_result(request, condition_results)
    }

    /// Builds a verification result from a request and caller-supplied verification metadata.
    #[allow(clippy::too_many_arguments)]
    pub fn build_verification_result(
        &self,
        request: &VerificationRequest,
        result_id: VerificationResultId,
        rules: Vec<VerificationRuleReference>,
        evidence: Vec<VerificationEvidenceReference>,
        verified_at: VerificationTimestamp,
        condition_results: Vec<VerificationConditionResult>,
        reasons: Vec<String>,
        warnings: Vec<String>,
        provider_id: VerificationProviderId,
        provider_version: VerificationProviderVersion,
    ) -> VerificationResult {
        verification::build_verification_result(
            request,
            result_id,
            rules,
            evidence,
            verified_at,
            condition_results,
            reasons,
            warnings,
            provider_id,
            provider_version,
        )
    }

    /// Evaluates desired service state against observed service facts.
    pub fn evaluate_service_verification(
        &self,
        desired: &ServiceDesiredState,
        observed: &facts::ServiceFacts,
    ) -> Vec<VerificationConditionResult> {
        verification::evaluate_service(desired, observed)
    }

    /// Observes hardware facts for the current system.
    ///
    /// # Errors
    ///
    /// Returns an error when system hardware facts cannot be discovered.
    pub fn observe_hardware(
        &self,
        collected_at: ObservationTimestamp,
    ) -> std::io::Result<Observation<facts::HardwareFacts>> {
        let hardware = self.discover_hardware()?;

        Ok(Observation::new(
            ResourceId::new("system/hardware"),
            ObservationSourceId::new("system-hardware-observer"),
            collected_at,
            SchemaVersion::new(1),
            hardware,
        ))
    }

    /// Observes service facts for the current system.
    ///
    /// # Errors
    ///
    /// Returns an error when the service facts cannot be discovered.
    pub fn observe_service(
        &self,
        service: &str,
        collected_at: ObservationTimestamp,
    ) -> std::io::Result<Observation<facts::ServiceFacts>> {
        let service_facts = self.discover_service(service)?;

        Ok(Observation::new(
            ResourceId::new(format!("service/{service}")),
            ObservationSourceId::new("system-service-observer"),
            collected_at,
            SchemaVersion::new(1),
            service_facts,
        ))
    }

    /// Discovers service facts for the current system.
    ///
    /// # Errors
    ///
    /// Returns an error when the service facts cannot be discovered.
    pub fn discover_service(&self, service: &str) -> std::io::Result<facts::ServiceFacts> {
        facts::discover_service(&format!("{service}.service"))
    }

    /// Discovers CPU facts for the current system.
    ///
    /// # Errors
    ///
    /// Returns an error when system CPU facts cannot be discovered.
    pub fn discover_cpu(&self) -> std::io::Result<facts::CpuFacts> {
        facts::discover_cpu()
    }

    /// Discovers memory facts for the current system.
    ///
    /// # Errors
    ///
    /// Returns an error when system memory facts cannot be discovered.
    pub fn discover_memory(&self) -> std::io::Result<facts::MemoryFacts> {
        facts::discover_memory()
    }

    /// Discovers storage devices using the supplied storage inspector.
    ///
    /// # Errors
    ///
    /// Returns a [`StorageInspectError`] if storage discovery fails.
    pub fn discover_storage<I>(
        &self,
        inspector: &I,
    ) -> Result<Vec<DiscoveredStorage>, StorageInspectError>
    where
        I: StorageInspector,
    {
        inspector.inspect()
    }

    /// Validates and resolves storage selected for an installation.
    ///
    /// # Errors
    ///
    /// Returns an error if the selected storage is unavailable or is the
    /// currently running system disk.
    pub fn validate_installation_storage<'a>(
        &self,
        intent: &InstallationIntent,
        storage: &'a [DiscoveredStorage],
    ) -> Result<&'a DiscoveredStorage, String> {
        let selected = storage
            .iter()
            .find(|storage| storage.id() == intent.storage_id())
            .ok_or_else(|| {
                format!(
                    "selected storage {} is no longer available",
                    intent.storage_id()
                )
            })?;

        if selected.kind() == StorageKind::System {
            return Err(format!(
                "selected storage {} is the system disk",
                selected.id()
            ));
        }

        Ok(selected)
    }

    /// Validates and prepares an installation for later execution.
    ///
    /// # Errors
    ///
    /// Returns a [`PlanError`] if the appliance profile cannot be planned.
    /// Returns a storage-validation error if the selected storage is unavailable
    /// or is the currently running system disk.
    pub fn prepare_installation(
        &self,
        intent: InstallationIntent,
        profile: &ApplianceProfile,
        storage: &[DiscoveredStorage],
    ) -> Result<PreparedInstallation, String> {
        if intent.profile_name() != profile.name() {
            return Err(format!(
                "selected installation profile \"{}\" does not match resolved profile \"{}\"",
                intent.profile_name(),
                profile.name()
            ));
        }

        let selected = self
            .validate_installation_storage(&intent, storage)?
            .clone();

        let plans = self
            .plan_installation(&intent, profile)
            .map_err(|error| error.to_string())?;

        Ok(PreparedInstallation::new(
            intent,
            selected,
            plans,
            PathBuf::from("/run/live/medium/live/filesystem.squashfs"),
        ))
    }

    /// Prepares a confirmed appliance configuration from resolved environment inputs.
    ///
    /// # Errors
    ///
    /// Returns an error if content discovery, content preparation, or installation
    /// preparation fails.
    pub fn prepare_appliance_configuration<I>(
        &self,
        configuration: &model::ApplianceConfiguration,
        profile: &ApplianceProfile,
        content_repository: &ContentRepository,
        content_inspector: &I,
        storage: &[DiscoveredStorage],
        content_destination: ContentImportDestination,
    ) -> Result<PreparedApplianceInstallation, String>
    where
        I: ContentInspector,
    {
        if configuration.profile_name() != profile.name() {
            return Err(format!(
                "Error: selected appliance profile \"{}\" does not match resolved profile \"{}\"",
                configuration.profile_name(),
                profile.name()
            ));
        }

        if configuration.content_repository_id() != content_repository.id() {
            return Err(format!(
                "Error: selected content repository \"{}\" does not match resolved repository \"{}\"",
                configuration.content_repository_id(),
                content_repository.id()
            ));
        }

        let items = self
            .repository_content_items(content_repository, content_inspector)
            .map_err(|error| format!("Error discovering content: {error}"))?;

        let content = self
            .prepare_content_import(
                configuration.content_import().clone(),
                items,
                content_destination,
            )
            .map_err(|error| format!("Error preparing content import: {error:?}"))?;

        let installation =
            self.prepare_installation(configuration.installation().clone(), profile, storage)?;

        Ok(self
            .prepare_appliance_installation(
                installation,
                content,
                configuration.model_realization_intents().to_vec(),
            )
            .with_localization(configuration.localization().cloned())
            .with_appliance_identity(Some(configuration.appliance_identity().clone())))
    }

    /// Combines prepared installation and content into a prepared appliance installation.
    #[must_use]
    pub const fn prepare_appliance_installation(
        &self,
        installation: PreparedInstallation,
        content: PreparedContentImport,
        model_realization_intents: Vec<model::ModelRealizationIntent>,
    ) -> PreparedApplianceInstallation {
        PreparedApplianceInstallation::new(installation, content, model_realization_intents)
    }

    /// Executes a prepared installation using the supplied executor.
    ///
    /// # Errors
    ///
    /// Returns the executor error if installation execution fails.
    pub fn execute_installation<E>(
        &self,
        installation: &PreparedInstallation,
        executor: &mut E,
    ) -> Result<(), E::Error>
    where
        E: InstallationExecutor,
    {
        executor.execute(installation)
    }
    /// Executes a prepared appliance installation using the supplied operation executor.
    ///
    /// # Errors
    ///
    /// Returns the first operation error after attempting any remaining cleanup operations.
    pub fn execute_appliance_installation<E>(
        &self,
        installation: &PreparedApplianceInstallation,
        executor: &mut E,
    ) -> Result<(), E::Error>
    where
        E: InstallationOperationExecutor,
    {
        self.execute_appliance_installation_for_firmware(
            installation,
            installation::detect_installation_firmware_mode(),
            executor,
        )
    }

    /// Executes the appliance installation for the explicitly selected firmware mode.
    ///
    /// # Errors
    ///
    /// Returns the first operation error after attempting remaining cleanup operations.
    pub fn execute_appliance_installation_for_firmware<E>(
        &self,
        installation: &PreparedApplianceInstallation,
        firmware: InstallationFirmwareMode,
        executor: &mut E,
    ) -> Result<(), E::Error>
    where
        E: InstallationOperationExecutor,
    {
        installation
            .installation_plan_for_firmware(firmware)
            .execute_with_cleanup(executor)
    }

    /// Builds and executes an appliance plan as a bootable ISO image.
    ///
    /// # Errors
    ///
    /// Returns a [`BuildError`] if planning, bootstrapping, root filesystem
    /// execution, or ISO generation fails.
    pub fn build_iso(
        &self,
        capability: &Capability,
        context: &BuildContext,
        package_repository: &PackageRepository,
    ) -> Result<Plan, BuildError> {
        let plan = self.plan(capability)?;

        IsoWorkflow::run(context, package_repository, plan)
    }
    /// Builds and executes an appliance plan inside a root filesystem.
    ///
    /// # Errors
    ///
    /// Returns a [`BuildError`] if planning or execution fails.
    pub fn build(
        &self,
        capability: &Capability,
        rootfs: PathBuf,
        asset_directory: PathBuf,
        package_repository: PackageRepository,
    ) -> Result<Plan, BuildError> {
        let backend = RootfsBackend::new(rootfs, asset_directory, package_repository);

        self.build_with_backend(capability, backend)
    }
}
#[cfg(test)]
mod tests {

    use inspector::{ContentInspectError, ContentInspector, StorageInspectError, StorageInspector};
    use model::{
        Action, ApplianceConfiguration, ApplianceProfile, Capability, CapabilityId,
        ContentImportDestination, ContentImportIntent, ContentRepository, ContentRepositoryId,
        ContentSourceId, DiscoveredStorage, DiscoveredStorageId, ExternalContentItem,
        ExternalContentItemId, InferenceEngineArchitectureSupport, InferenceEngineId,
        InstallationIntent, PlanStep, Provider, ProviderId, StorageKind,
    };
    use registry::{PackageRepository, Registry};

    use super::{
        BootstrapConfig, BuildContext, BuildError, ContentImportFileSystem, ContentImportOperation,
        ContentImportOperationExecutor, ContentSource, DiscoveredContent,
        DryRunContentImportOperationExecutor, DryRunInstallationExecutor, Engine,
        ImportedContentItem, InstallationExecutor, InstallationFirmwareMode, InstallationOperation,
        InstallationOperationExecutor, InstallationPlan, PrepareContentImportError,
        PreparedApplianceInstallation, PreparedContentImport, PreparedInstallation, RootfsRunError,
        SystemContentImportFileSystem, SystemContentImportOperationExecutor,
        SystemInstallationOperationExecutor, default_installation_mounts,
        default_installation_partitions,
    };
    struct TestContentInspector;

    impl ContentInspector for TestContentInspector {
        fn inspect(
            &self,
            source: &ContentSource,
        ) -> Result<Vec<DiscoveredContent>, ContentInspectError> {
            Ok(vec![DiscoveredContent::new(
                source.id().clone(),
                "/media/daia/models",
            )])
        }

        fn items(
            &self,
            content: &DiscoveredContent,
        ) -> Result<Vec<model::ExternalContentItem>, ContentInspectError> {
            Ok(vec![model::ExternalContentItem::new(
                content.source_id().clone(),
                "/media/daia/models/model.gguf",
            )])
        }
    }
    #[test]
    fn inspects_external_model_artifact() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");
        let path = directory.path().join("model.bin");

        let gguf_with_architecture = |architecture: &[u8]| {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"GGUF");
            bytes.extend_from_slice(&3_u32.to_le_bytes());
            bytes.extend_from_slice(&0_u64.to_le_bytes());
            bytes.extend_from_slice(&1_u64.to_le_bytes());

            let key = b"general.architecture";
            bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
            bytes.extend_from_slice(key);
            bytes.extend_from_slice(&8_u32.to_le_bytes());
            bytes.extend_from_slice(&(architecture.len() as u64).to_le_bytes());
            bytes.extend_from_slice(architecture);
            bytes
        };

        std::fs::write(&path, gguf_with_architecture(b"llama"))
            .expect("GGUF test artifact should be written");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), &path);

        let engine = Engine::from_registry(desktop_registry());
        let metadata = engine
            .inspect_external_model(&item)
            .expect("external model inspection should succeed")
            .expect("GGUF should be recognized");

        assert_eq!(metadata.architecture(), "llama");
    }

    #[test]
    fn reports_known_inference_engine_architecture_support() {
        let engine = Engine::from_registry(desktop_registry());

        assert_eq!(
            engine
                .inference_engine_supports_architecture("llama", &InferenceEngineId::llama_cpp(),),
            InferenceEngineArchitectureSupport::Supported
        );
        assert_eq!(
            engine
                .inference_engine_supports_architecture("llama", &InferenceEngineId::new("vllm"),),
            InferenceEngineArchitectureSupport::Unknown
        );
        assert_eq!(
            engine.inference_engine_supports_architecture(
                "unknown",
                &InferenceEngineId::llama_cpp(),
            ),
            InferenceEngineArchitectureSupport::Unknown
        );
    }

    struct TestStorageInspector;

    impl StorageInspector for TestStorageInspector {
        fn inspect(&self) -> Result<Vec<DiscoveredStorage>, StorageInspectError> {
            Ok(vec![
                DiscoveredStorage::new("wwn:system-disk", StorageKind::System, "/dev/sda"),
                DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb"),
            ])
        }
    }

    fn desktop_registry() -> Registry {
        Registry::from_providers(vec![Provider {
            id: ProviderId::new("desktop"),
            capability: CapabilityId::new("desktop"),
            steps: vec![
                PlanStep::new(Action::InstallPackageManifest("desktop".to_owned())),
                PlanStep::new(Action::EnableService("display-manager".to_owned())),
            ],
        }])
        .expect("desktop test registry should be valid")
    }

    struct RecordingInstallationExecutor {
        executed: bool,
    }

    impl InstallationExecutor for RecordingInstallationExecutor {
        type Error = std::convert::Infallible;

        fn execute(&mut self, _installation: &PreparedInstallation) -> Result<(), Self::Error> {
            self.executed = true;
            Ok(())
        }
    }

    struct RecordingOperationExecutor {
        operations: Vec<InstallationOperation>,
    }

    impl InstallationOperationExecutor for RecordingOperationExecutor {
        type Error = std::convert::Infallible;

        fn execute_operation(
            &mut self,
            operation: &InstallationOperation,
        ) -> Result<(), Self::Error> {
            self.operations.push(operation.clone());
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum RecordingOperationError {
        Failed,
    }

    struct FailingOperationExecutor {
        operations: Vec<InstallationOperation>,
        fail_at: usize,
        failed: bool,
    }
    impl InstallationOperationExecutor for FailingOperationExecutor {
        type Error = RecordingOperationError;

        fn execute_operation(
            &mut self,
            operation: &InstallationOperation,
        ) -> Result<(), Self::Error> {
            if !self.failed && self.operations.len() == self.fail_at {
                self.failed = true;
                return Err(RecordingOperationError::Failed);
            }

            self.operations.push(operation.clone());
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingContentImportOperationExecutor {
        operations: Vec<ContentImportOperation>,
    }

    impl ContentImportOperationExecutor for RecordingContentImportOperationExecutor {
        type Error = std::convert::Infallible;

        fn execute_operation(
            &mut self,
            operation: &ContentImportOperation,
        ) -> Result<ImportedContentItem, Self::Error> {
            self.operations.push(operation.clone());

            match operation {
                ContentImportOperation::ImportItem { item, destination } => {
                    let file_name = item
                        .path()
                        .file_name()
                        .expect("recording content item should have a file name");

                    Ok(ImportedContentItem::new(
                        item.id().clone(),
                        std::path::Path::new(destination.path()).join(file_name),
                    ))
                }
            }
        }
    }
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum RecordingContentImportOperationError {
        Failed,
    }

    struct FailingContentImportOperationExecutor {
        operations: Vec<ContentImportOperation>,
        fail_at: usize,
    }

    impl ContentImportOperationExecutor for FailingContentImportOperationExecutor {
        type Error = RecordingContentImportOperationError;

        fn execute_operation(
            &mut self,
            operation: &ContentImportOperation,
        ) -> Result<ImportedContentItem, Self::Error> {
            if self.operations.len() == self.fail_at {
                return Err(RecordingContentImportOperationError::Failed);
            }

            self.operations.push(operation.clone());

            match operation {
                ContentImportOperation::ImportItem { item, destination } => {
                    let file_name = item
                        .path()
                        .file_name()
                        .expect("recording content item should have a file name");

                    Ok(ImportedContentItem::new(
                        item.id().clone(),
                        std::path::Path::new(destination.path()).join(file_name),
                    ))
                }
            }
        }
    }
    #[derive(Default)]
    struct RecordingContentImportFileSystem {
        copies: Vec<(ExternalContentItem, ContentImportDestination)>,
    }

    impl ContentImportFileSystem for RecordingContentImportFileSystem {
        type Error = std::convert::Infallible;

        fn copy_item(
            &mut self,
            item: &ExternalContentItem,
            destination: &ContentImportDestination,
        ) -> Result<ImportedContentItem, Self::Error> {
            self.copies.push((item.clone(), destination.clone()));

            let file_name = item
                .path()
                .file_name()
                .expect("recording content item should have a file name");

            Ok(ImportedContentItem::new(
                item.id().clone(),
                std::path::Path::new(destination.path()).join(file_name),
            ))
        }
    }

    #[test]
    fn discovers_repository_content_items() {
        let repository = ContentRepository::with_sources(
            "local-models",
            "Models available on local storage",
            vec![ContentSource::new(
                "local-models-directory",
                ContentRepositoryId::new("local-models"),
                "/media/daia/models",
            )],
        );

        let engine = Engine::from_registry(desktop_registry());
        let inspector = TestContentInspector;

        let items = engine
            .repository_content_items(&repository, &inspector)
            .expect("repository content items should be discovered");

        assert_eq!(
            items,
            vec![ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/model.gguf",
            )]
        );
    }
    #[test]
    fn applies_post_install_content_import_to_existing_appliance_state() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");

        let source = directory.path().join("model.gguf");
        let root = directory.path().join("root");

        std::fs::write(&source, "model").expect("source model should be written");

        let item =
            ExternalContentItem::new(ContentSourceId::new("local-models-directory"), &source);

        let intent = ContentImportIntent::new(vec![item.id().clone()]);

        let engine = Engine::from_registry(desktop_registry());

        let prepared = engine
            .prepare_content_import(
                intent,
                vec![item.clone()],
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("content import should prepare");

        let realization_intent = model::ModelRealizationIntent::new(
            model::ModelRealizationId::new("post-install-model"),
            InferenceEngineId::ollama(),
            item.id().clone(),
        );

        let existing_source_item_id =
            ExternalContentItemId::new("existing-repository:/models/existing.gguf");
        let existing_content = ImportedContentItem::new(
            existing_source_item_id.clone(),
            "/var/lib/daia/content/existing.gguf",
        );

        let mut appliance_state = state::ApplianceState::new("desktop");
        appliance_state.record_imported_content(existing_content);
        appliance_state
            .write_to_root(&root)
            .expect("initial appliance state should be written");

        engine
            .apply_post_install_content_import(&prepared, &[realization_intent], &root)
            .expect("post-install content import should succeed");

        let appliance_state = state::ApplianceState::read_from_root(&root)
            .expect("updated appliance state should be readable");

        assert_eq!(appliance_state.imported_content().len(), 2);
        assert!(
            appliance_state
                .imported_content()
                .iter()
                .any(|content| content.source_item_id() == &existing_source_item_id),
            "existing managed content should be preserved"
        );
        assert_eq!(appliance_state.model_realizations().len(), 1);

        let realization = &appliance_state.model_realizations()[0];

        assert_eq!(
            realization.id(),
            &model::ModelRealizationId::new("post-install-model")
        );
        assert_eq!(realization.engine(), &InferenceEngineId::ollama());
        assert_eq!(realization.content().source_item_id(), item.id());
        assert_eq!(
            realization.content().path(),
            root.join("var/lib/daia/content/model.gguf")
        );
    }

    #[test]
    fn post_install_content_import_reports_progress_and_persists_state() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("progress-model.gguf");
        let root = directory.path().join("root");

        let bytes = vec![0x5a; 150_000];
        std::fs::write(&source, &bytes).expect("source model should be written");

        let item =
            ExternalContentItem::new(ContentSourceId::new("local-models-directory"), &source);

        let engine = Engine::from_registry(desktop_registry());

        let prepared = engine
            .prepare_content_import(
                ContentImportIntent::new(vec![item.id().clone()]),
                vec![item.clone()],
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("content import should prepare");

        let realization_intent = model::ModelRealizationIntent::new(
            model::ModelRealizationId::new("progress-model"),
            InferenceEngineId::ollama(),
            item.id().clone(),
        );

        let existing_id = ExternalContentItemId::new("existing-repository:/models/existing.gguf");

        let mut appliance_state = state::ApplianceState::new("desktop");
        appliance_state.record_imported_content(ImportedContentItem::new(
            existing_id.clone(),
            "/var/lib/daia/content/existing.gguf",
        ));
        appliance_state
            .write_to_root(&root)
            .expect("initial appliance state should be written");

        let mut updates = Vec::new();

        engine
            .apply_post_install_content_import_with_progress(
                &prepared,
                &[realization_intent],
                &root,
                &mut |copied| updates.push(copied),
            )
            .expect("progress-aware import should succeed");

        assert_eq!(updates, vec![65_536, 131_072, 150_000]);

        let imported_path = root.join("var/lib/daia/content/progress-model.gguf");
        assert_eq!(
            std::fs::read(&imported_path).expect("imported content should be readable"),
            bytes
        );

        let appliance_state = state::ApplianceState::read_from_root(&root)
            .expect("updated appliance state should be readable");

        assert_eq!(appliance_state.imported_content().len(), 2);
        assert!(
            appliance_state
                .imported_content()
                .iter()
                .any(|content| content.source_item_id() == &existing_id),
            "existing imported content must be preserved"
        );

        assert_eq!(appliance_state.model_realizations().len(), 1);

        let realization = &appliance_state.model_realizations()[0];
        assert_eq!(
            realization.id(),
            &model::ModelRealizationId::new("progress-model")
        );
        assert_eq!(realization.engine(), &InferenceEngineId::ollama());
        assert_eq!(realization.content().source_item_id(), item.id());
        assert_eq!(realization.content().path(), imported_path);
    }

    #[test]
    fn system_content_import_file_system_copies_item() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");

        let source = directory.path().join("model.gguf");
        let destination = directory.path().join("content");

        std::fs::write(&source, "model").expect("source content should be written");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let imported = file_system
            .copy_item(
                &item,
                &ContentImportDestination::new(destination.to_string_lossy()),
            )
            .expect("content item should be copied");

        assert_eq!(imported.source_item_id(), item.id());
        assert_eq!(imported.path(), destination.join("model.gguf"));
        assert_eq!(
            std::fs::read_to_string(destination.join("model.gguf"))
                .expect("copied content should be readable"),
            "model"
        );
    }
    #[test]
    fn system_content_import_file_system_roots_destination() {
        let file_system = SystemContentImportFileSystem::with_root("/target");

        assert_eq!(
            file_system.destination_path(&ContentImportDestination::new("/var/lib/daia/content")),
            std::path::PathBuf::from("/target/var/lib/daia/content")
        );
    }
    #[test]
    fn system_content_import_file_system_copies_item_under_root() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");

        let source = directory.path().join("model.gguf");
        let root = directory.path().join("target");

        std::fs::write(&source, "model").expect("source content should be written");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::with_root(&root);

        let imported = file_system
            .copy_item(
                &item,
                &ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("content item should be copied beneath root");

        let expected = root.join("var/lib/daia/content/model.gguf");

        assert_eq!(imported.source_item_id(), item.id());
        assert_eq!(imported.path(), expected);
        assert_eq!(
            std::fs::read_to_string(&expected).expect("rooted content should be readable"),
            "model"
        );
    }
    #[cfg(unix)]
    #[test]
    fn system_content_import_file_system_makes_imported_content_readable() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary directory should be created");

        let source = directory.path().join("model.gguf");
        let root = directory.path().join("target");

        std::fs::write(&source, "model").expect("source content should be written");
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600))
            .expect("source permissions should be restricted");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::with_root(&root);

        let imported = file_system
            .copy_item(
                &item,
                &ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("content item should be copied beneath root");

        let mode = std::fs::metadata(imported.path())
            .expect("imported content metadata should be readable")
            .permissions()
            .mode()
            & 0o777;

        assert_eq!(mode, 0o644);
    }

    #[test]
    fn system_content_import_file_system_rejects_existing_item() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");

        let source = directory.path().join("model.gguf");
        let destination = directory.path().join("content");

        std::fs::write(&source, "new model").expect("source content should be written");
        std::fs::create_dir(&destination).expect("destination directory should be created");
        std::fs::write(destination.join("model.gguf"), "existing model")
            .expect("existing content should be written");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let error = file_system
            .copy_item(
                &item,
                &ContentImportDestination::new(destination.to_string_lossy()),
            )
            .expect_err("existing content item should not be overwritten");

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);

        assert_eq!(
            std::fs::read_to_string(destination.join("model.gguf"))
                .expect("existing content should remain readable"),
            "existing model"
        );
    }
    #[cfg(unix)]
    #[test]
    fn system_content_import_file_system_rejects_dangling_destination_symlink() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("source.gguf");
        let destination = directory.path().join("content");
        let outside = directory.path().join("outside.gguf");

        std::fs::write(&source, "model").expect("write source");
        std::fs::create_dir(&destination).expect("create destination");
        symlink(&outside, destination.join("source.gguf"))
            .expect("create dangling destination symlink");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy()),
        );

        assert!(result.is_err(), "destination symlink must be rejected");
        assert!(
            !outside.exists(),
            "import must not write outside destination"
        );
        assert!(
            std::fs::symlink_metadata(destination.join("source.gguf"))
                .expect("original symlink must remain")
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_content_import_file_system_rejects_symlinked_destination_directory() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("model.gguf");
        let outside = directory.path().join("outside");
        let destination = directory.path().join("content");

        std::fs::write(&source, "model").expect("write source");
        std::fs::create_dir(&outside).expect("create outside directory");
        symlink(&outside, &destination).expect("create directory symlink");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy()),
        );

        assert!(
            result.is_err(),
            "symlinked destination directory must be rejected"
        );
        assert!(
            !outside.join("model.gguf").exists(),
            "import must not write through a directory symlink"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_content_import_file_system_rejects_intermediate_directory_symlink() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("model.gguf");
        let root = directory.path().join("target");
        let outside = directory.path().join("outside");

        std::fs::write(&source, "model").expect("write source");
        std::fs::create_dir_all(&root).expect("create root");
        std::fs::create_dir_all(&outside).expect("create outside directory");

        symlink(&outside, root.join("var")).expect("create intermediate directory symlink");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::with_root(&root);

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new("/var/lib/daia/content"),
        );

        assert!(
            result.is_err(),
            "intermediate directory symlink must be rejected"
        );
        assert!(
            !outside.join("lib/daia/content/model.gguf").exists(),
            "import must not escape through intermediate symlink"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_content_import_file_system_cleans_up_after_source_read_failure() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("source.gguf");
        let destination = directory.path().join("content");

        std::fs::create_dir(&source).expect("create directory as unreadable source");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy()),
        );

        assert!(result.is_err(), "reading a directory as content must fail");
        assert!(
            !destination.join("source.gguf").exists(),
            "failed copy must not leave a destination file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_content_import_file_system_rejects_source_symlink() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let actual_source = directory.path().join("actual.gguf");
        let source = directory.path().join("source.gguf");
        let destination = directory.path().join("content");

        std::fs::write(&actual_source, "model").expect("write actual source");
        symlink(&actual_source, &source).expect("create source symlink");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy()),
        );

        assert!(result.is_err(), "source symlink must be rejected");
        assert!(
            !destination.join("source.gguf").exists(),
            "rejected source must not create imported content"
        );
        assert_eq!(
            std::fs::read_to_string(&actual_source).expect("read actual source"),
            "model"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_content_import_file_system_rejects_symlinked_source_parent() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let actual_directory = directory.path().join("actual");
        let linked_directory = directory.path().join("linked");
        let destination = directory.path().join("content");

        std::fs::create_dir(&actual_directory).expect("create actual directory");
        std::fs::write(actual_directory.join("model.gguf"), "model").expect("write actual source");
        symlink(&actual_directory, &linked_directory).expect("create source parent symlink");

        let item = ExternalContentItem::new(
            ContentSourceId::new("local-models-directory"),
            linked_directory.join("model.gguf"),
        );

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy()),
        );

        assert!(
            result.is_err(),
            "symlinked source parent directory must be rejected"
        );
        assert!(
            !destination.join("model.gguf").exists(),
            "rejected source must not create imported content"
        );
    }

    #[test]
    fn system_content_import_file_system_rejects_destination_parent_traversal() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("model.gguf");
        let root = directory.path().join("target");
        let escaped = directory.path().join("escaped");

        std::fs::write(&source, "model").expect("write source");
        std::fs::create_dir(&root).expect("create target root");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::with_root(&root);

        let result = file_system.copy_item(&item, &ContentImportDestination::new("/../escaped"));

        assert!(
            result.is_err(),
            "destination parent traversal must be rejected"
        );
        assert!(
            !escaped.join("model.gguf").exists(),
            "import must not write outside its configured root"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn content_import_directory_helper_creates_missing_directories() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let destination = directory.path().join("var/lib/daia/content");

        let _directory_fd =
            super::open_content_import_directory(&destination).expect("open destination directory");

        assert!(destination.is_dir());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn content_import_directory_helper_rejects_symlinked_component() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let outside = directory.path().join("outside");
        let linked = directory.path().join("linked");

        std::fs::create_dir(&outside).expect("create outside directory");
        symlink(&outside, &linked).expect("create directory symlink");

        let result = super::open_content_import_directory(&linked.join("content"));

        assert!(result.is_err(), "directory symlink must be rejected");
        assert!(
            !outside.join("content").exists(),
            "helper must not create directories through a symlink"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_content_import_file_system_leaves_no_partial_model_on_copy_failure() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("source.gguf");
        let destination = directory.path().join("imported");

        std::fs::create_dir(&source).expect("create unreadable source directory");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy().into_owned()),
        );

        assert!(result.is_err(), "directory source must be rejected");
        assert!(
            !destination.join("source.gguf").exists(),
            "failed import must not publish a model"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn content_import_temporary_file_is_created_inside_destination_directory() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let destination = directory.path().join("imported");

        let directory_fd =
            super::open_content_import_directory(&destination).expect("open destination directory");

        let (temporary_name, temporary_file) =
            super::create_content_import_temporary_file(&directory_fd)
                .expect("create temporary file");

        assert!(temporary_name.starts_with(".daia-import-"));
        assert!(destination.join(&temporary_name).is_file());
        assert!(!destination.join("model.gguf").exists());

        let permissions = temporary_file
            .metadata()
            .expect("temporary file metadata")
            .permissions()
            .mode()
            & 0o777;

        assert_eq!(permissions, 0o600);

        rustix::fs::unlinkat(
            &directory_fd,
            temporary_name.as_str(),
            rustix::fs::AtFlags::empty(),
        )
        .expect("remove temporary file");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_content_import_atomic_publication_cleans_up_on_existing_destination() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("model.gguf");
        let destination = directory.path().join("imported");

        std::fs::write(&source, b"new model").expect("write source");
        std::fs::create_dir(&destination).expect("create destination");
        std::fs::write(destination.join("model.gguf"), b"existing model")
            .expect("write existing model");

        let item = ExternalContentItem::new(ContentSourceId::new("local-models-directory"), source);

        let mut file_system = SystemContentImportFileSystem::new();

        let result = file_system.copy_item(
            &item,
            &ContentImportDestination::new(destination.to_string_lossy().into_owned()),
        );

        assert!(result.is_err(), "existing model must not be replaced");

        assert_eq!(
            std::fs::read(destination.join("model.gguf")).expect("read existing model"),
            b"existing model"
        );

        let remaining: Vec<_> = std::fs::read_dir(&destination)
            .expect("read destination directory")
            .map(|entry| {
                entry
                    .expect("directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        assert_eq!(remaining, vec!["model.gguf"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn content_import_directory_helper_rejects_unsafe_parent_before_creation() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let parent = directory.path().join("unsafe-parent");
        let destination = parent.join("content");

        std::fs::create_dir(&parent).expect("create parent");
        std::fs::set_permissions(
            &parent,
            std::fs::Permissions::from_mode(0o775),
        )
        .expect("set unsafe parent permissions");

        let error = super::open_content_import_directory(&destination)
            .expect_err("unsafe parent must be rejected");

        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            !destination.exists(),
            "unsafe parent must not receive a new directory"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn content_import_directory_helper_rejects_world_writable_directory() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let destination = directory.path().join("unsafe");

        std::fs::create_dir(&destination).expect("create destination");
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o777))
            .expect("set unsafe directory permissions");

        let result = super::open_content_import_directory(&destination);

        assert!(
            result.is_err(),
            "world-writable import destination must be rejected"
        );
    }

    #[test]
    fn creates_system_content_import_operation_executor() {
        let mut executor =
            SystemContentImportOperationExecutor::new(RecordingContentImportFileSystem::default());
        let operation = ContentImportOperation::ImportItem {
            item: ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/model.gguf",
            ),
            destination: ContentImportDestination::new("/var/lib/daia/content"),
        };
        executor
            .execute_operation(&operation)
            .expect("system content import executor should accept import operation");
        assert_eq!(
            executor.file_system.copies,
            vec![(
                ExternalContentItem::new(
                    ContentSourceId::new("local-models-directory"),
                    "/media/daia/models/model.gguf",
                ),
                ContentImportDestination::new("/var/lib/daia/content"),
            )]
        );
    }

    #[test]
    fn prepare_content_import_rejects_unknown_selected_item() {
        let engine = Engine::from_registry(desktop_registry());

        let missing_id =
            ExternalContentItemId::new("local-models-directory:/media/daia/models/missing.gguf");

        let intent = ContentImportIntent::new(vec![missing_id.clone()]);

        let items = vec![ExternalContentItem::new(
            ContentSourceId::new("local-models-directory"),
            "/media/daia/models/model.gguf",
        )];

        let error = engine
            .prepare_content_import(
                intent,
                items,
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect_err("unknown selected content should be rejected");

        assert_eq!(error, PrepareContentImportError::UnknownItem(missing_id));
    }

    #[test]
    fn prepare_content_import_error_describes_unknown_item() {
        let item_id =
            ExternalContentItemId::new("local-models-directory:/media/daia/models/missing.gguf");

        let error = PrepareContentImportError::UnknownItem(item_id);

        assert_eq!(
            error.to_string(),
            "selected external content item not found: local-models-directory:/media/daia/models/missing.gguf"
        );
    }
    #[test]
    fn prepares_content_import_intent() {
        let engine = Engine::from_registry(desktop_registry());

        let intent = ContentImportIntent::new(vec![
            ExternalContentItemId::new("local-models-directory:/media/daia/models/model.gguf"),
            ExternalContentItemId::new("local-models-directory:/media/daia/models/tokenizer.json"),
        ]);

        let items = vec![
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/model.gguf",
            ),
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/tokenizer.json",
            ),
        ];

        let prepared = engine
            .prepare_content_import(
                intent.clone(),
                items.clone(),
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("selected content items should resolve");

        assert_eq!(prepared.intent(), &intent);
        assert_eq!(prepared.items(), items.as_slice());
        assert_eq!(prepared.destination().path(), "/var/lib/daia/content");
    }

    #[test]
    fn prepared_content_import_exposes_intent() {
        let intent = ContentImportIntent::new(vec![
            ExternalContentItemId::new("local-models-directory:/media/daia/models/model.gguf"),
            ExternalContentItemId::new("local-models-directory:/media/daia/models/tokenizer.json"),
        ]);

        let prepared = PreparedContentImport::new(
            intent.clone(),
            Vec::new(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );
        assert_eq!(prepared.intent(), &intent);
    }

    #[test]
    fn prepared_content_import_executes_operations_in_order() {
        let items = vec![
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/model.gguf",
            ),
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/tokenizer.json",
            ),
        ];

        let prepared = PreparedContentImport::new(
            ContentImportIntent::new(vec![items[0].id().clone(), items[1].id().clone()]),
            items.clone(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let mut executor = RecordingContentImportOperationExecutor::default();

        let imported_items = prepared
            .execute(&mut executor)
            .expect("content import operations should execute");
        assert_eq!(
            executor.operations,
            vec![
                ContentImportOperation::ImportItem {
                    item: items[0].clone(),
                    destination: ContentImportDestination::new("/var/lib/daia/content"),
                },
                ContentImportOperation::ImportItem {
                    item: items[1].clone(),
                    destination: ContentImportDestination::new("/var/lib/daia/content"),
                },
            ]
        );
        assert_eq!(
            imported_items,
            vec![
                ImportedContentItem::new(items[0].id().clone(), "/var/lib/daia/content/model.gguf",),
                ImportedContentItem::new(
                    items[1].id().clone(),
                    "/var/lib/daia/content/tokenizer.json",
                ),
            ]
        );
    }
    #[test]
    fn dry_run_content_import_records_operations_without_copying() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");
        let destination = directory.path().join("content");

        let item = ExternalContentItem::new(
            ContentSourceId::new("local-models-directory"),
            "/media/daia/models/model.gguf",
        );

        let prepared = PreparedContentImport::new(
            ContentImportIntent::new(vec![item.id().clone()]),
            vec![item.clone()],
            ContentImportDestination::new(destination.to_string_lossy()),
        );

        let mut executor = DryRunContentImportOperationExecutor::default();

        let imported_items = prepared
            .execute(&mut executor)
            .expect("dry-run content import should execute");

        assert_eq!(
            executor.executed_operations(),
            &[ContentImportOperation::ImportItem {
                item: item.clone(),
                destination: ContentImportDestination::new(destination.to_string_lossy()),
            }]
        );

        assert_eq!(
            imported_items,
            vec![ImportedContentItem::new(
                item.id().clone(),
                destination.join("model.gguf"),
            )]
        );

        assert!(!destination.exists());
    }
    #[test]
    fn prepared_content_import_stops_after_operation_failure() {
        let items = vec![
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/model.gguf",
            ),
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/tokenizer.json",
            ),
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/config.json",
            ),
        ];

        let prepared = PreparedContentImport::new(
            ContentImportIntent::new(vec![
                items[0].id().clone(),
                items[1].id().clone(),
                items[2].id().clone(),
            ]),
            items.clone(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let mut executor = FailingContentImportOperationExecutor {
            operations: Vec::new(),
            fail_at: 1,
        };

        let result = prepared.execute(&mut executor);

        assert_eq!(result, Err(RecordingContentImportOperationError::Failed));

        assert_eq!(
            executor.operations,
            vec![ContentImportOperation::ImportItem {
                item: items[0].clone(),
                destination: ContentImportDestination::new("/var/lib/daia/content"),
            }]
        );
    }
    #[test]
    fn prepared_content_import_builds_operations_for_selected_items() {
        let items = vec![
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/model.gguf",
            ),
            ExternalContentItem::new(
                ContentSourceId::new("local-models-directory"),
                "/media/daia/models/tokenizer.json",
            ),
        ];

        let prepared = PreparedContentImport::new(
            ContentImportIntent::new(vec![items[0].id().clone(), items[1].id().clone()]),
            items.clone(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        assert_eq!(
            prepared.operations(),
            vec![
                ContentImportOperation::ImportItem {
                    item: items[0].clone(),
                    destination: ContentImportDestination::new("/var/lib/daia/content"),
                },
                ContentImportOperation::ImportItem {
                    item: items[1].clone(),
                    destination: ContentImportDestination::new("/var/lib/daia/content"),
                },
            ]
        );
    }

    #[test]
    fn enumerates_external_content_items_through_inspector() {
        let engine = Engine::from_registry(desktop_registry());

        let content = DiscoveredContent::new(
            ContentSourceId::new("local-models-directory"),
            "/media/daia/models",
        );

        let items = engine
            .external_content_items(&content, &TestContentInspector)
            .expect("content item enumeration should succeed");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_id(), content.source_id());
        assert_eq!(
            items[0].path(),
            std::path::Path::new("/media/daia/models/model.gguf")
        );
    }

    #[test]
    fn installation_plan_runs_cleanup_operations_after_failure() {
        let plan = InstallationPlan::new(vec![
            InstallationOperation::PrepareDisk {
                storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                device_path: "/dev/sdb".into(),
            },
            InstallationOperation::InstallBootloader {
                root: "/target".into(),
                device_path: "/dev/sdb".into(),
                firmware: crate::installation::InstallationFirmwareMode::Uefi,
            },
            InstallationOperation::InstallSystemImage {
                root: "/target".into(),
                image: "/run/live/medium/live/filesystem.squashfs".into(),
            },
            InstallationOperation::CleanupTargetRuntime {
                root: "/target".into(),
            },
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            },
        ]);

        let mut executor = FailingOperationExecutor {
            operations: Vec::new(),
            fail_at: 2,
            failed: false,
        };

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("installation failure should still return an error");

        assert_eq!(error, RecordingOperationError::Failed);

        assert_eq!(
            executor.operations,
            vec![
                InstallationOperation::PrepareDisk {
                    storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                    device_path: "/dev/sdb".into(),
                },
                InstallationOperation::InstallBootloader {
                    root: "/target".into(),
                    device_path: "/dev/sdb".into(),
                    firmware: crate::installation::InstallationFirmwareMode::Uefi,
                },
                InstallationOperation::CleanupTargetRuntime {
                    root: "/target".into(),
                },
                InstallationOperation::UnmountFilesystems {
                    mounts: default_installation_mounts(),
                },
            ]
        );
    }

    #[test]
    fn installation_plan_continues_cleanup_after_cleanup_failure() {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum TestError {
            Installation,
            Cleanup,
        }

        struct CleanupFailingExecutor {
            operations: Vec<InstallationOperation>,
            call_index: usize,
        }

        impl InstallationOperationExecutor for CleanupFailingExecutor {
            type Error = TestError;

            fn execute_operation(
                &mut self,
                operation: &InstallationOperation,
            ) -> Result<(), Self::Error> {
                self.operations.push(operation.clone());

                let result = match self.call_index {
                    1 => Err(TestError::Installation),
                    2 => Err(TestError::Cleanup),
                    _ => Ok(()),
                };

                self.call_index += 1;
                result
            }
        }

        let plan = InstallationPlan::new(vec![
            InstallationOperation::PrepareDisk {
                storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                device_path: "/dev/sdb".into(),
            },
            InstallationOperation::InstallBootloader {
                root: "/target".into(),
                device_path: "/dev/sdb".into(),
                firmware: crate::installation::InstallationFirmwareMode::Uefi,
            },
            InstallationOperation::CleanupTargetRuntime {
                root: "/target".into(),
            },
            InstallationOperation::UnmountFilesystems {
                mounts: default_installation_mounts(),
            },
        ]);

        let mut executor = CleanupFailingExecutor {
            operations: Vec::new(),
            call_index: 0,
        };

        let error = plan
            .execute_with_cleanup(&mut executor)
            .expect_err("installation failure should still return an error");

        assert_eq!(error, TestError::Installation);
        assert_eq!(
            executor.operations,
            vec![
                InstallationOperation::PrepareDisk {
                    storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                    device_path: "/dev/sdb".into(),
                },
                InstallationOperation::InstallBootloader {
                    root: "/target".into(),
                    device_path: "/dev/sdb".into(),
                    firmware: crate::installation::InstallationFirmwareMode::Uefi,
                },
                InstallationOperation::CleanupTargetRuntime {
                    root: "/target".into(),
                },
                InstallationOperation::UnmountFilesystems {
                    mounts: default_installation_mounts(),
                },
            ]
        );
    }

    #[test]
    fn creates_system_executor_with_production_dependencies() {
        let _executor = SystemInstallationOperationExecutor::new(
            "root-test-password".to_owned(),
            "test-password".to_owned(),
        );
    }

    #[test]
    fn installation_plan_stops_after_operation_failure() {
        let plan = InstallationPlan::new(vec![
            InstallationOperation::PrepareDisk {
                storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                device_path: "/dev/sdb".into(),
            },
            InstallationOperation::CreateFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
            },
            InstallationOperation::MountFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
                mounts: default_installation_mounts(),
            },
            InstallationOperation::InstallSystemImage {
                root: "/target".into(),
                image: "/run/live/medium/live/filesystem.squashfs".into(),
            },
        ]);

        let mut executor = FailingOperationExecutor {
            operations: Vec::new(),
            fail_at: 2,
            failed: false,
        };

        let error = plan
            .execute(&mut executor)
            .expect_err("installation plan should stop on operation failure");

        assert_eq!(error, RecordingOperationError::Failed);
        assert_eq!(
            executor.operations,
            vec![
                InstallationOperation::PrepareDisk {
                    storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                    device_path: "/dev/sdb".into(),
                },
                InstallationOperation::CreateFilesystems {
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                },
            ]
        );
    }
    #[test]
    fn dry_run_executor_records_executed_operations_in_order() {
        let engine = Engine::from_registry(desktop_registry());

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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let mut executor = DryRunInstallationExecutor::default();

        engine
            .execute_installation(&prepared, &mut executor)
            .expect("dry-run installation should execute");

        let expected = prepared.installation_plan();

        assert_eq!(executor.executed_operations(), expected.operations());
    }

    #[test]
    fn prepares_appliance_configuration_from_resolved_inputs() {
        let engine = Engine::from_registry(desktop_registry());

        let profile = ApplianceProfile::new(
            "desktop",
            "Desktop appliance",
            vec![Capability::new("desktop")],
        );

        let content_repository = ContentRepository::new("local-models", "Local models");

        let configuration = ApplianceConfiguration::from_selections(
            "desktop",
            ContentRepositoryId::new("local-models"),
            Vec::new(),
            model::ApplianceIdentity::new("daia", "example.test"),
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        )
        .with_localization(Some(model::LocalizationConfiguration::new(
            "hi",
            "IN",
            "hi_IN.UTF-8",
            "in",
        )));

        let storage = vec![DiscoveredStorage::new(
            "serial:usb-disk",
            StorageKind::Removable,
            "/dev/sdb",
        )];

        let inspector = TestContentInspector;

        let prepared = engine
            .prepare_appliance_configuration(
                &configuration,
                &profile,
                &content_repository,
                &inspector,
                &storage,
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("appliance configuration should prepare");

        assert_eq!(
            prepared.installation().intent(),
            configuration.installation()
        );
        assert_eq!(prepared.content().intent(), configuration.content_import());
        assert_eq!(prepared.localization(), configuration.localization());
        assert_eq!(
            prepared.installation().storage().id(),
            configuration.installation().storage_id()
        );
    }

    #[test]
    fn prepare_appliance_configuration_rejects_mismatched_profile() {
        let engine = Engine::from_registry(desktop_registry());

        let configuration = ApplianceConfiguration::new(
            "desktop",
            ContentRepositoryId::new("local-models"),
            ContentImportIntent::new(Vec::new()),
            model::ApplianceIdentity::new("daia", "example.test"),
            InstallationIntent::new(
                "desktop",
                DiscoveredStorageId::new("serial:usb-disk"),
                model::UserConfiguration::new("admin", "DAIA Administrator"),
            ),
        );

        let profile = ApplianceProfile::new(
            "different-profile",
            "Different appliance",
            vec![Capability::new("desktop")],
        );

        let repository =
            ContentRepository::new("local-models", "Models available on local storage");

        let storage = vec![DiscoveredStorage::new(
            "serial:usb-disk",
            StorageKind::Removable,
            "/dev/sdb",
        )];

        let error = engine
            .prepare_appliance_configuration(
                &configuration,
                &profile,
                &repository,
                &TestContentInspector,
                &storage,
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect_err("mismatched appliance profile should fail");

        assert!(error.contains("does not match resolved profile"));
    }

    #[test]
    fn prepare_appliance_configuration_rejects_mismatched_content_repository() {
        let engine = Engine::from_registry(desktop_registry());

        let configuration = ApplianceConfiguration::from_selections(
            "desktop",
            ContentRepositoryId::new("local-models"),
            Vec::new(),
            model::ApplianceIdentity::new("daia", "example.test"),
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let profile = ApplianceProfile::new(
            "desktop",
            "Desktop appliance",
            vec![Capability::new("desktop")],
        );

        let repository =
            ContentRepository::new("different-repository", "Different content repository");

        let storage = vec![DiscoveredStorage::new(
            "serial:usb-disk",
            StorageKind::Removable,
            "/dev/sdb",
        )];

        let error = engine
            .prepare_appliance_configuration(
                &configuration,
                &profile,
                &repository,
                &TestContentInspector,
                &storage,
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect_err("mismatched content repository should fail");

        assert!(error.contains("does not match resolved repository"));
    }

    #[test]
    fn prepares_appliance_installation_from_prepared_components() {
        let engine = Engine::from_registry(desktop_registry());

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb");

        let installation = engine
            .prepare_installation(
                intent,
                &ApplianceProfile::new(
                    "desktop",
                    "Desktop appliance",
                    vec![Capability::new("desktop")],
                ),
                &[storage],
            )
            .expect("installation should prepare");

        let content = engine
            .prepare_content_import(
                ContentImportIntent::new(Vec::new()),
                Vec::new(),
                ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("content import should prepare");

        let prepared = engine.prepare_appliance_installation(
            installation.clone(),
            content.clone(),
            Vec::new(),
        );

        assert_eq!(prepared.installation(), &installation);
        assert_eq!(prepared.content(), &content);
    }

    #[test]
    fn installation_plan_executes_operations_in_order() {
        let plan = InstallationPlan::new(vec![
            InstallationOperation::PrepareDisk {
                storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                device_path: "/dev/sdb".into(),
            },
            InstallationOperation::CreateFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
            },
            InstallationOperation::MountFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
                mounts: default_installation_mounts(),
            },
            InstallationOperation::InstallSystemImage {
                root: "/target".into(),
                image: "/run/live/medium/live/filesystem.squashfs".into(),
            },
        ]);

        let expected = plan.operations().to_vec();

        let mut executor = RecordingOperationExecutor {
            operations: Vec::new(),
        };

        plan.execute(&mut executor)
            .expect("installation plan should execute");

        assert_eq!(executor.operations, expected);
    }

    #[test]
    fn records_installation_operations_through_executor() {
        let mut executor = RecordingOperationExecutor {
            operations: Vec::new(),
        };

        let operation = InstallationOperation::PrepareDisk {
            storage_id: DiscoveredStorageId::new("serial:usb-disk"),
            device_path: "/dev/sdb".into(),
        };
        executor
            .execute_operation(&operation)
            .expect("recording executor should accept operation");

        assert_eq!(executor.operations, vec![operation]);
    }

    #[test]
    fn dry_run_executor_records_installation_operations() {
        let engine = Engine::from_registry(desktop_registry());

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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let mut executor = DryRunInstallationExecutor::default();

        engine
            .execute_installation(&prepared, &mut executor)
            .expect("dry-run installation should execute");

        let plan = executor
            .plan()
            .expect("dry-run executor should record installation plan");

        assert_eq!(
            plan.operations(),
            &[
                InstallationOperation::PrepareDisk {
                    storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                    device_path: "/dev/sdb".into(),
                },
                InstallationOperation::PartitionDisk {
                    storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                },
                InstallationOperation::CreateFilesystems {
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                },
                InstallationOperation::MountFilesystems {
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                    mounts: default_installation_mounts(),
                },
                InstallationOperation::InstallSystemImage {
                    root: "/target".into(),
                    image: "/run/live/medium/live/filesystem.squashfs".into(),
                },
                InstallationOperation::NormalizeInstalledSystem {
                    root: "/target".into(),
                },
                InstallationOperation::CreateAdministrator {
                    root: "/target".into(),
                    user: model::UserConfiguration::new("admin", "DAIA Administrator"),
                },
                InstallationOperation::ConfigureFstab {
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                    mounts: default_installation_mounts(),
                },
                InstallationOperation::DeployRuntime {
                    root: "/target".into(),
                },
                InstallationOperation::EnableFirstBoot {
                    root: "/target".into(),
                },
                InstallationOperation::PrepareTargetRuntime {
                    root: "/target".into(),
                    firmware: crate::installation::InstallationFirmwareMode::Uefi,
                },
                InstallationOperation::InstallBootloader {
                    root: "/target".into(),
                    device_path: "/dev/sdb".into(),
                    firmware: crate::installation::InstallationFirmwareMode::Uefi,
                },
                InstallationOperation::CleanupTargetRuntime {
                    root: "/target".into(),
                },
                InstallationOperation::UnmountFilesystems {
                    mounts: default_installation_mounts(),
                },
            ]
        );
    }

    #[test]
    fn installation_plan_preserves_operation_order() {
        let plan = InstallationPlan::new(vec![
            InstallationOperation::PrepareDisk {
                storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                device_path: "/dev/sdb".into(),
            },
            InstallationOperation::CreateFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
            },
            InstallationOperation::MountFilesystems {
                device_path: "/dev/sdb".into(),
                partitions: default_installation_partitions(),
                mounts: default_installation_mounts(),
            },
            InstallationOperation::InstallSystemImage {
                root: "/target".into(),
                image: "/run/live/medium/live/filesystem.squashfs".into(),
            },
        ]);

        assert_eq!(
            plan.operations(),
            &[
                InstallationOperation::PrepareDisk {
                    storage_id: DiscoveredStorageId::new("serial:usb-disk"),
                    device_path: "/dev/sdb".into(),
                },
                InstallationOperation::CreateFilesystems {
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                },
                InstallationOperation::MountFilesystems {
                    device_path: "/dev/sdb".into(),
                    partitions: default_installation_partitions(),
                    mounts: default_installation_mounts(),
                },
                InstallationOperation::InstallSystemImage {
                    root: "/target".into(),
                    image: "/run/live/medium/live/filesystem.squashfs".into(),
                }
            ]
        );
    }

    #[test]
    fn dry_run_executor_records_installation_summary() {
        let engine = Engine::from_registry(desktop_registry());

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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let mut executor = DryRunInstallationExecutor::default();

        engine
            .execute_installation(&prepared, &mut executor)
            .expect("dry-run installation should execute");

        assert_eq!(
            executor.summary(),
            Some(
                "Profile: desktop\nStorage: serial:usb-disk (removable)\nDevice: /dev/sdb\nPlans: 0"
            )
        );
    }

    #[test]
    fn executes_prepared_installation_through_executor() {
        let engine = Engine::from_registry(desktop_registry());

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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let mut executor = RecordingInstallationExecutor { executed: false };

        engine
            .execute_installation(&prepared, &mut executor)
            .expect("prepared installation should execute");

        assert!(executor.executed);
    }

    #[test]
    fn prepared_installation_exposes_dry_run_summary() {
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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        assert_eq!(
            prepared.summary(),
            "Profile: desktop\nStorage: serial:usb-disk (removable)\nDevice: /dev/sdb\nPlans: 0"
        );
    }
    #[test]
    fn prepared_appliance_installation_exposes_prepared_components() {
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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let content = PreparedContentImport::new(
            ContentImportIntent::new(Vec::new()),
            Vec::new(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let prepared =
            PreparedApplianceInstallation::new(installation.clone(), content.clone(), Vec::new());

        assert_eq!(prepared.installation(), &installation);
        assert_eq!(prepared.content(), &content);
    }
    #[test]
    fn prepared_appliance_installation_preserves_gpu_driver_decision() {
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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let content = PreparedContentImport::new(
            ContentImportIntent::new(Vec::new()),
            Vec::new(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let prepared = PreparedApplianceInstallation::new(installation, content, Vec::new())
            .with_gpu_driver_decision(crate::GpuDriverDecision::EvaluateNvidiaDriver);

        assert_eq!(
            prepared.installation().gpu_driver_decision(),
            crate::GpuDriverDecision::EvaluateNvidiaDriver
        );
    }

    #[test]
    fn prepared_appliance_installation_preserves_gpu_compatibility_records() {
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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let content = PreparedContentImport::new(
            ContentImportIntent::new(Vec::new()),
            Vec::new(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let records = vec![
            crate::GpuCompatibilityRecord::new(
                "0000:01:00.0",
                crate::NvidiaDriverCompatibility::StandardDriver,
            ),
            crate::GpuCompatibilityRecord::new(
                "0000:02:00.0",
                crate::NvidiaDriverCompatibility::Tesla535Driver,
            ),
        ];

        let prepared = PreparedApplianceInstallation::new(installation, content, Vec::new())
            .with_gpu_driver_decision(crate::GpuDriverDecision::EvaluateNvidiaDriver)
            .with_gpu_compatibility_records(records.clone());

        assert_eq!(
            prepared.installation().gpu_compatibility_records(),
            records.as_slice(),
        );

        assert_eq!(
            prepared.installation().gpu_driver_decision(),
            crate::GpuDriverDecision::EvaluateNvidiaDriver,
        );
    }

    #[test]
    fn prepared_appliance_installation_omits_empty_content_import() {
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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let content = PreparedContentImport::new(
            ContentImportIntent::new(Vec::new()),
            Vec::new(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let prepared = PreparedApplianceInstallation::new(installation, content, Vec::new());
        let plan = prepared.installation_plan();

        assert!(
            !plan
                .operations()
                .iter()
                .any(|operation| matches!(operation, InstallationOperation::ImportContent { .. }))
        );
    }
    #[test]
    fn executes_appliance_installation_with_selected_firmware_mode() {
        let engine = Engine::from_registry(desktop_registry());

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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let content = PreparedContentImport::new(
            ContentImportIntent::new(Vec::new()),
            Vec::new(),
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let prepared = PreparedApplianceInstallation::new(installation, content, Vec::new());

        for firmware in [
            InstallationFirmwareMode::Bios,
            InstallationFirmwareMode::Uefi,
        ] {
            let mut executor = RecordingOperationExecutor {
                operations: Vec::new(),
            };

            engine
                .execute_appliance_installation_for_firmware(&prepared, firmware, &mut executor)
                .expect("firmware-aware appliance installation should execute");

            let expected_partition_role = match firmware {
                InstallationFirmwareMode::Bios => {
                    crate::installation::InstallationPartitionRole::BiosBoot
                }
                InstallationFirmwareMode::Uefi => {
                    crate::installation::InstallationPartitionRole::EfiSystem
                }
            };

            assert!(executor.operations.iter().any(|operation| matches!(
                operation,
                InstallationOperation::PartitionDisk { partitions, .. }
                    if partitions.iter().any(
                        |partition| partition.role() == expected_partition_role
                    )
            )));

            assert!(executor.operations.iter().any(|operation| matches!(
                operation,
                InstallationOperation::PrepareTargetRuntime {
                    firmware: actual,
                    ..
                } if *actual == firmware
            )));

            assert!(executor.operations.iter().any(|operation| matches!(
                operation,
                InstallationOperation::InstallBootloader {
                    firmware: actual,
                    device_path,
                    ..
                } if *actual == firmware
                    && device_path == &std::path::PathBuf::from("/dev/sdb")
            )));

            assert!(executor.operations.iter().any(|operation| matches!(
                operation,
                InstallationOperation::UnmountFilesystems { mounts }
                    if mounts.iter().any(|mount| {
                        mount.role()
                            == crate::installation::InstallationPartitionRole::Root
                    })
            )));
        }
    }

    #[test]
    fn executes_prepared_appliance_installation_through_operation_executor() {
        let engine = Engine::from_registry(desktop_registry());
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
            "/run/live/medium/live/filesystem.squashfs".into(),
        );

        let item = ExternalContentItem::new(
            ContentSourceId::new("local-models-directory"),
            "/media/daia/models/model.gguf",
        );

        let content = PreparedContentImport::new(
            ContentImportIntent::new(vec![item.id().clone()]),
            vec![item],
            ContentImportDestination::new("/var/lib/daia/content"),
        );

        let prepared =
            PreparedApplianceInstallation::new(installation, content.clone(), Vec::new());

        let mut executor = RecordingOperationExecutor {
            operations: Vec::new(),
        };

        engine
            .execute_appliance_installation(&prepared, &mut executor)
            .expect("prepared appliance installation should execute");

        assert!(executor.operations.iter().any(|operation| {
            operation
                == &InstallationOperation::ImportContent {
                    content: content.clone(),
                }
        }));
    }

    #[test]
    fn prepare_installation_rejects_mismatched_profile() {
        let engine = Engine::from_registry(desktop_registry());

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let profile = ApplianceProfile::new(
            "different-profile",
            "Different appliance",
            vec![Capability::new("desktop")],
        );

        let storage = vec![DiscoveredStorage::new(
            "serial:usb-disk",
            StorageKind::Removable,
            "/dev/sdb",
        )];

        let error = engine
            .prepare_installation(intent, &profile, &storage)
            .expect_err("mismatched installation profile should fail");

        assert!(error.contains("does not match resolved profile"));
    }

    #[test]
    fn prepare_installation_rejects_missing_storage() {
        let engine = Engine::from_registry(desktop_registry());

        let profile = ApplianceProfile::new(
            "desktop",
            "Graphical desktop appliance",
            vec![Capability::new("desktop")],
        );

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:missing-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let error = engine
            .prepare_installation(intent, &profile, &[])
            .expect_err("missing installation storage should fail");

        assert!(error.contains("no longer available"));
    }

    #[test]
    fn prepare_installation_rejects_system_disk() {
        let engine = Engine::from_registry(desktop_registry());

        let profile = ApplianceProfile::new(
            "desktop",
            "Graphical desktop appliance",
            vec![Capability::new("desktop")],
        );

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("wwn:system-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = vec![DiscoveredStorage::new(
            "wwn:system-disk",
            StorageKind::System,
            "/dev/sda",
        )];

        let error = engine
            .prepare_installation(intent, &profile, &storage)
            .expect_err("system disk installation should fail");

        assert!(error.contains("system disk"));
    }

    #[test]
    fn prepares_valid_installation() {
        let engine = Engine::from_registry(desktop_registry());

        let profile = ApplianceProfile::new(
            "desktop",
            "Graphical desktop appliance",
            vec![Capability::new("desktop")],
        );

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = vec![
            DiscoveredStorage::new("wwn:system-disk", StorageKind::System, "/dev/sda"),
            DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb"),
        ];

        let prepared = engine
            .prepare_installation(intent, &profile, &storage)
            .expect("installation should prepare");

        assert_eq!(prepared.intent().profile_name(), "desktop");
        assert_eq!(prepared.storage().kind(), StorageKind::Removable);
        assert_eq!(
            prepared.storage().device_path(),
            std::path::Path::new("/dev/sdb")
        );
        assert_eq!(prepared.plans().len(), 1);
    }

    #[test]
    fn rejects_system_disk_as_installation_storage() {
        let engine = Engine::from_registry(desktop_registry());

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("wwn:system-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = vec![DiscoveredStorage::new(
            "wwn:system-disk",
            StorageKind::System,
            "/dev/sda",
        )];

        let error = engine
            .validate_installation_storage(&intent, &storage)
            .expect_err("system disk should not be a valid installation target");

        assert!(error.contains("system disk"));
    }

    #[test]
    fn validates_removable_installation_storage() {
        let engine = Engine::from_registry(desktop_registry());

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let storage = vec![
            DiscoveredStorage::new("wwn:system-disk", StorageKind::System, "/dev/sda"),
            DiscoveredStorage::new("serial:usb-disk", StorageKind::Removable, "/dev/sdb"),
        ];

        let selected = engine
            .validate_installation_storage(&intent, &storage)
            .expect("removable installation storage should be valid");

        assert_eq!(selected.id(), intent.storage_id());
        assert_eq!(selected.kind(), StorageKind::Removable);
    }

    #[test]
    fn plans_installation_intent() {
        let engine = Engine::from_registry(desktop_registry());

        let profile = ApplianceProfile::new(
            "desktop",
            "Graphical desktop appliance",
            vec![Capability::new("desktop")],
        );

        let intent = InstallationIntent::new(
            "desktop",
            DiscoveredStorageId::new("serial:usb-disk"),
            model::UserConfiguration::new("admin", "DAIA Administrator"),
        );

        let plans = engine
            .plan_installation(&intent, &profile)
            .expect("installation intent should plan");

        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].capability, Capability::new("desktop"));
    }

    #[test]
    fn discovers_content_through_inspector() {
        let engine = Engine::from_registry(desktop_registry());

        let source = ContentSource::new(
            "local-models-directory",
            ContentRepositoryId::new("local-models"),
            "/media/daia/models",
        );

        let discovered = engine
            .discover_content(&source, &TestContentInspector)
            .expect("content discovery should succeed");

        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].source_id(), source.id());
        assert_eq!(
            discovered[0].path(),
            std::path::Path::new("/media/daia/models")
        );
    }

    #[test]
    fn detects_service_state_difference_through_engine() {
        let engine = Engine::from_registry(desktop_registry());
        let desired = model::ServiceDesiredState::new(true, true, true);

        assert!(
            !engine.service_state_differs(
                &desired,
                &model::ServiceCurrentState::new(true, true, true),
            )
        );

        assert!(engine.service_state_differs(
            &desired,
            &model::ServiceCurrentState::new(true, false, true),
        ));
    }

    #[test]
    fn accepts_current_state_proposal_through_engine() {
        let engine = Engine::from_registry(desktop_registry());
        let proposal = model::CurrentStateProposal::new(
            model::ResourceId::new("service/ollama"),
            model::ResourceType::new("service"),
            model::SchemaVersion::new(3),
            model::ServiceCurrentState::new(true, true, false),
        );

        let verification = model::VerificationResult::new(
            model::VerificationResultId::new("verification/service/ollama/1"),
            model::ResourceId::new("service/ollama"),
            model::ResourceType::new("service"),
            model::VerificationPurpose::CurrentStateEstablishment,
            model::StateBasis::new(
                model::DesiredGeneration::new(1),
                model::CurrentRevision::new(4),
            ),
            Some(model::DesiredGeneration::new(1)),
            model::VerificationPolicyRevision::new("default-v1"),
            Vec::new(),
            Vec::new(),
            model::VerificationTimestamp::new("2026-09-18T00:01:00Z"),
            Vec::new(),
            model::VerificationOverallResult::Satisfied,
            Vec::new(),
            Vec::new(),
            model::VerificationProviderId::new("system-service-verifier"),
            model::VerificationProviderVersion::new("system-service-verifier-v1"),
            model::SchemaVersion::new(1),
        );

        let accepted = engine
            .accept_current_state_proposal(proposal, &verification, model::CurrentRevision::new(5))
            .expect("verified Current State proposal should be accepted");

        assert_eq!(accepted.resource_id().as_str(), "service/ollama");
        assert_eq!(accepted.resource_type().as_str(), "service");
        assert_eq!(accepted.schema_version(), model::SchemaVersion::new(3));
        assert_eq!(accepted.revision(), model::CurrentRevision::new(5));
        assert_eq!(
            accepted.current(),
            &model::ServiceCurrentState::new(true, true, false)
        );
    }

    #[test]
    fn proposes_service_current_state_through_engine() {
        let engine = Engine::from_registry(desktop_registry());
        let observation = model::Observation::new(
            model::ResourceId::new("service/ollama"),
            model::ObservationSourceId::new("system-service-observer"),
            model::ObservationTimestamp::new("2026-09-18T00:00:00Z"),
            model::SchemaVersion::new(1),
            facts::ServiceFacts::new(true, true, "inactive"),
        );

        let proposal = engine
            .propose_service_current_state(&observation)
            .expect("stable service observation should produce Current State proposal");

        assert_eq!(proposal.resource_id(), observation.resource_id());
        assert_eq!(proposal.resource_type().as_str(), "service");
        assert_eq!(proposal.schema_version(), observation.schema_version());
        assert_eq!(
            proposal.proposed(),
            &model::ServiceCurrentState::new(true, true, false)
        );

        let transitional = model::Observation::new(
            model::ResourceId::new("service/ollama"),
            model::ObservationSourceId::new("system-service-observer"),
            model::ObservationTimestamp::new("2026-09-18T00:00:01Z"),
            model::SchemaVersion::new(1),
            facts::ServiceFacts::new(true, true, "deactivating"),
        );

        assert!(
            engine
                .propose_service_current_state(&transitional)
                .is_none()
        );
    }

    #[test]
    fn evaluates_service_verification_through_engine() {
        let engine = Engine::from_registry(desktop_registry());
        let desired = model::ServiceDesiredState::new(true, false, false);
        let observed = facts::ServiceFacts::new(true, true, "inactive");

        assert_eq!(
            engine.evaluate_service_verification(&desired, &observed),
            vec![
                model::VerificationConditionResult::new(
                    model::VerificationConditionId::new("present"),
                    model::ConditionResult::Satisfied,
                ),
                model::VerificationConditionResult::new(
                    model::VerificationConditionId::new("enabled"),
                    model::ConditionResult::Unsatisfied,
                ),
                model::VerificationConditionResult::new(
                    model::VerificationConditionId::new("running"),
                    model::ConditionResult::Satisfied,
                ),
            ]
        );
    }

    #[test]
    fn builds_verification_result_through_engine() {
        let engine = Engine::from_registry(desktop_registry());
        let request = model::VerificationRequest::new(
            model::ResourceId::new("service/ollama"),
            model::ResourceType::new("service"),
            model::SchemaVersion::new(1),
            model::VerificationPurpose::CurrentStateEstablishment,
            model::StateBasis::new(
                model::DesiredGeneration::new(1),
                model::CurrentRevision::new(4),
            ),
            Some(model::DesiredGeneration::new(1)),
            vec![model::VerificationCondition::new(
                model::VerificationConditionId::new("present"),
                true,
            )],
            Vec::new(),
            vec![model::EvidenceSourceId::new("systemd")],
            model::VerificationPolicyRevision::new("default-v1"),
            model::VerificationTimestamp::new("2026-09-18T00:00:00Z"),
            model::ArchitecturalComponentId::new("runtime"),
        );
        let conditions = vec![model::VerificationConditionResult::new(
            model::VerificationConditionId::new("present"),
            model::ConditionResult::Satisfied,
        )];

        let verification = engine.build_verification_result(
            &request,
            model::VerificationResultId::new("verification/service/ollama/1"),
            Vec::new(),
            Vec::new(),
            model::VerificationTimestamp::new("2026-09-18T00:01:00Z"),
            conditions.clone(),
            Vec::new(),
            Vec::new(),
            model::VerificationProviderId::new("system-service-verifier"),
            model::VerificationProviderVersion::new("system-service-verifier-v1"),
        );

        assert_eq!(verification.resource_id(), request.resource_id());
        assert_eq!(verification.resource_type(), request.resource_type());
        assert_eq!(verification.purpose(), request.purpose());
        assert_eq!(verification.state_basis(), request.state_basis());
        assert_eq!(verification.conditions(), conditions);
        assert_eq!(
            verification.overall_result(),
            model::VerificationOverallResult::Satisfied
        );
    }

    #[test]
    fn aggregates_verification_through_engine() {
        let engine = Engine::from_registry(desktop_registry());
        let request = model::VerificationRequest::new(
            model::ResourceId::new("service/ollama"),
            model::ResourceType::new("service"),
            model::SchemaVersion::new(1),
            model::VerificationPurpose::DesiredStateSatisfaction,
            model::StateBasis::new(
                model::DesiredGeneration::new(1),
                model::CurrentRevision::new(1),
            ),
            Some(model::DesiredGeneration::new(1)),
            vec![
                model::VerificationCondition::new(
                    model::VerificationConditionId::new("present"),
                    true,
                ),
                model::VerificationCondition::new(
                    model::VerificationConditionId::new("running"),
                    true,
                ),
            ],
            Vec::new(),
            vec![model::EvidenceSourceId::new("systemd")],
            model::VerificationPolicyRevision::new("default-v1"),
            model::VerificationTimestamp::new("2026-09-17T00:00:00Z"),
            model::ArchitecturalComponentId::new("test"),
        );

        let condition_results = vec![model::VerificationConditionResult::new(
            model::VerificationConditionId::new("present"),
            model::ConditionResult::Satisfied,
        )];

        assert_eq!(
            engine.aggregate_verification(&request, &condition_results),
            model::VerificationOverallResult::Unknown
        );
    }

    #[test]
    fn observes_hardware_facts_with_collection_metadata() {
        let engine = Engine::from_registry(desktop_registry());
        let collected_at = model::ObservationTimestamp::new("2026-07-23T09:00:00Z");

        let observation = engine
            .observe_hardware(collected_at)
            .expect("observe hardware facts");

        assert_eq!(observation.resource_id().as_str(), "system/hardware");
        assert_eq!(observation.source_id().as_str(), "system-hardware-observer");
        assert_eq!(observation.collected_at().as_str(), "2026-07-23T09:00:00Z");
        assert_eq!(observation.schema_version(), model::SchemaVersion::new(1));
        assert!(observation.observed().cpu().logical_processor_count() > 0);
        assert!(observation.observed().memory().total_bytes() > 0);
    }

    #[test]
    fn discovers_hardware_facts() {
        let engine = Engine::from_registry(desktop_registry());

        let hardware = engine.discover_hardware().expect("discover hardware facts");

        assert!(hardware.cpu().logical_processor_count() > 0);
        assert!(hardware.memory().total_bytes() > 0);
    }

    #[test]
    fn discovers_cpu_facts() {
        let engine = Engine::from_registry(desktop_registry());

        let cpu = engine.discover_cpu().expect("discover CPU facts");

        assert!(cpu.logical_processor_count() > 0);
    }

    #[test]
    fn discovers_memory_facts() {
        let engine = Engine::from_registry(desktop_registry());

        let memory = engine.discover_memory().expect("discover memory facts");

        assert!(memory.total_bytes() > 0);
    }

    #[test]
    fn discovers_storage_through_inspector() {
        let engine = Engine::from_registry(desktop_registry());

        let storage = engine
            .discover_storage(&TestStorageInspector)
            .expect("storage discovery should succeed");

        assert_eq!(storage.len(), 2);
        assert_eq!(storage[0].kind(), StorageKind::System);
        assert_eq!(storage[1].kind(), StorageKind::Removable);
    }
    #[test]
    fn builds_plans_for_appliance_profile() {
        let engine = Engine::from_registry(desktop_registry());

        let profile = ApplianceProfile::new(
            "desktop",
            "Graphical desktop appliance",
            vec![Capability::new("desktop")],
        );

        let plans = engine
            .plan_profile(&profile)
            .expect("desktop profile plans should build");

        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].capability, Capability::new("desktop"));
        assert_eq!(plans[0].provider, ProviderId::new("desktop"));
    }
    #[test]
    fn builds_desktop_plan() {
        let engine = Engine::from_registry(desktop_registry());

        let plan = engine
            .plan(&Capability::new("desktop"))
            .expect("desktop plan should build");

        assert_eq!(plan.capability, Capability::new("desktop"));
        assert_eq!(plan.provider, ProviderId::new("desktop"));

        assert_eq!(
            plan.steps,
            vec![
                PlanStep::new(Action::InstallPackageManifest("desktop".to_owned())),
                PlanStep::new(Action::EnableService("display-manager".to_owned())),
            ]
        );
    }

    #[test]
    fn builds_plan_from_custom_registry() {
        let provider = Provider {
            id: ProviderId::new("custom"),
            capability: CapabilityId::new("custom"),
            steps: vec![PlanStep::new(Action::EnableService("customd".to_owned()))],
        };

        let registry =
            Registry::from_providers(vec![provider]).expect("test registry should be valid");
        let engine = Engine::from_registry(registry);

        let plan = engine
            .plan(&Capability::new("custom"))
            .expect("custom plan should build");

        assert_eq!(plan.provider, ProviderId::new("custom"));
        assert_eq!(
            plan.steps,
            vec![PlanStep::new(Action::EnableService("customd".to_owned()))]
        );
    }

    #[test]
    fn returns_error_for_unknown_capability() {
        let engine = Engine::from_registry(desktop_registry());

        assert!(engine.plan(&Capability::new("does-not-exist")).is_err());
    }
    #[test]
    fn converts_plan_error_into_build_error() {
        let engine = Engine::from_registry(desktop_registry());

        let plan_error = engine
            .plan(&Capability::new("does-not-exist"))
            .expect_err("unknown capability should fail");

        let build_error = BuildError::from(plan_error);

        assert!(matches!(build_error, BuildError::Plan(_)));
    }

    #[test]
    fn converts_rootfs_execution_error_into_build_error() {
        let execution_error: executor::ExecuteError<RootfsRunError> =
            executor::ExecuteError::Environment(std::io::Error::other("prepare failed"));

        let build_error = BuildError::from(execution_error);

        assert!(matches!(build_error, BuildError::Rootfs(_)));
    }

    #[test]
    fn build_iso_returns_plan_error_before_workflow_execution() {
        let engine = Engine::from_registry(desktop_registry());
        let build_context = BuildContext::new(
            "build/rootfs",
            "images/source.iso",
            "build/work",
            "build/output.iso",
            "registry/assets",
            BootstrapConfig::new(
                "bookworm",
                "amd64",
                "https://deb.debian.org/debian",
                vec!["main".to_owned()],
                "minbase",
            ),
        );
        let package_repository = PackageRepository::new();

        let result = engine.build_iso(
            &Capability::new("does-not-exist"),
            &build_context,
            &package_repository,
        );

        assert!(matches!(result, Err(BuildError::Plan(_))));
    }
}

#[cfg(test)]
mod gpu_driver_policy_tests {
    use super::{GpuDriverDecision, gpu_driver_decision};
    use facts::GpuFacts;

    #[test]
    fn nvidia_gpu_requires_driver_evaluation() {
        let gpus = [GpuFacts::new("0000:01:00.0", "0x10de", "0x2684")];

        assert_eq!(
            gpu_driver_decision(&gpus),
            GpuDriverDecision::EvaluateNvidiaDriver
        );
    }

    #[test]
    fn non_nvidia_gpu_does_not_require_nvidia_driver() {
        let gpus = [GpuFacts::new("0000:00:02.0", "0x8086", "0x1234")];

        assert_eq!(
            gpu_driver_decision(&gpus),
            GpuDriverDecision::NoNvidiaDriverRequired
        );
    }

    #[test]
    fn empty_gpu_list_does_not_require_nvidia_driver() {
        assert_eq!(
            gpu_driver_decision(&[]),
            GpuDriverDecision::NoNvidiaDriverRequired
        );
    }

    #[test]
    fn mixed_gpu_list_requires_driver_evaluation() {
        let gpus = [
            GpuFacts::new("0000:00:02.0", "0x8086", "0x1234"),
            GpuFacts::new("0000:01:00.0", "0x10de", "0x2684"),
        ];

        assert_eq!(
            gpu_driver_decision(&gpus),
            GpuDriverDecision::EvaluateNvidiaDriver
        );
    }
}

#[cfg(test)]
mod nvidia_driver_compatibility_tests {
    use super::{NvidiaDriverCompatibility, evaluate_nvidia_driver_compatibility};
    use facts::GpuFacts;

    fn gpu(vendor: &str, device: &str) -> GpuFacts {
        GpuFacts::new("gpu0", vendor, device)
    }

    #[test]
    fn standard_driver_match() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(&gpu("0x10de", "0x1340"), "10DE1340\n", "", "",),
            NvidiaDriverCompatibility::StandardDriver
        );
    }

    #[test]
    fn standard_driver_takes_priority_over_tesla() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(
                &gpu("0x10de", "0x1340"),
                "10DE1340\n",
                "10DE1340\n",
                "10DE1340\n",
            ),
            NvidiaDriverCompatibility::StandardDriver
        );
    }

    #[test]
    fn tesla_535_driver_match() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(&gpu("0x10de", "0x1340"), "", "10DE1340\n", "",),
            NvidiaDriverCompatibility::Tesla535Driver
        );
    }

    #[test]
    fn tesla_takes_priority_over_legacy() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(
                &gpu("0x10de", "0x1340"),
                "",
                "10DE1340\n",
                "10DE1340\n",
            ),
            NvidiaDriverCompatibility::Tesla535Driver
        );
    }

    #[test]
    fn unsupported_legacy_driver_match() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(&gpu("0x10de", "0x1340"), "", "", "10DE1340\n",),
            NvidiaDriverCompatibility::UnsupportedLegacy
        );
    }

    #[test]
    fn unknown_nvidia_device() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(&gpu("0x10de", "0x1340"), "", "", "",),
            NvidiaDriverCompatibility::Unknown
        );
    }

    #[test]
    fn non_nvidia_device_is_unknown_even_with_matching_database() {
        assert_eq!(
            evaluate_nvidia_driver_compatibility(&gpu("0x8086", "0x1340"), "80861340\n", "", "",),
            NvidiaDriverCompatibility::Unknown
        );
    }
}

#[cfg(test)]
mod gpu_compatibility_record_tests {
    use super::{GpuCompatibilityRecord, NvidiaDriverCompatibility};

    #[test]
    fn preserves_discovered_gpu_identifier() {
        let record =
            GpuCompatibilityRecord::new("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver);

        assert_eq!(record.identifier(), "0000:01:00.0");
    }

    #[test]
    fn preserves_driver_family_classification() {
        let record =
            GpuCompatibilityRecord::new("0000:02:00.0", NvidiaDriverCompatibility::Tesla535Driver);

        assert_eq!(
            record.compatibility(),
            NvidiaDriverCompatibility::Tesla535Driver,
        );
    }

    #[test]
    fn multiple_gpu_records_remain_independent() {
        let records = [
            GpuCompatibilityRecord::new("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver),
            GpuCompatibilityRecord::new(
                "0000:02:00.0",
                NvidiaDriverCompatibility::UnsupportedLegacy,
            ),
        ];

        assert_eq!(records[0].identifier(), "0000:01:00.0");
        assert_eq!(
            records[0].compatibility(),
            NvidiaDriverCompatibility::StandardDriver,
        );

        assert_eq!(records[1].identifier(), "0000:02:00.0");
        assert_eq!(
            records[1].compatibility(),
            NvidiaDriverCompatibility::UnsupportedLegacy,
        );
    }
}

#[cfg(test)]
mod apt_candidate_parser_tests {
    use super::{PackageAvailability, parse_apt_candidate_availability};

    #[test]
    fn mismatched_package_identity_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability(
                "nvidia-driver",
                "unrelated-package:\n  Candidate: 1.0\n"
            ),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn missing_package_header_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("nvidia-driver", "  Candidate: 550.163.01-2\n"),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn malformed_package_header_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability(
                "nvidia-driver",
                "nvidia-driver: unexpected\n  Candidate: 550.163.01-2\n"
            ),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn empty_requested_package_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("", "nvidia-driver:\n  Candidate: 550.163.01-2\n"),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn whitespace_in_requested_package_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability(
                "nvidia driver",
                "nvidia driver:\n  Candidate: 550.163.01-2\n"
            ),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn malformed_candidate_version_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability(
                "nvidia-driver",
                "nvidia-driver:\n  Candidate: garbage\n"
            ),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn punctuation_only_candidate_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("nvidia-driver", "nvidia-driver:\n  Candidate: ???\n"),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn epoch_prefixed_candidate_is_available() {
        assert_eq!(
            parse_apt_candidate_availability(
                "nvidia-driver",
                "nvidia-driver:\n  Candidate: 1:2.3-4\n"
            ),
            PackageAvailability::Available
        );
    }

    #[test]
    fn debian_version_edge_cases() {
        let cases = [
            ("550.163.01-2", PackageAvailability::Available),
            ("535.274.02-1~deb13u1", PackageAvailability::Available),
            ("1:2.3-4", PackageAvailability::Available),
            ("2:1.0~rc1+dfsg-3", PackageAvailability::Available),
            ("1.0+really2.0-1", PackageAvailability::Available),
            ("0", PackageAvailability::Available),
            ("garbage", PackageAvailability::Indeterminate),
            ("???", PackageAvailability::Indeterminate),
            ("", PackageAvailability::Indeterminate),
            ("1:", PackageAvailability::Indeterminate),
            (":1.0", PackageAvailability::Indeterminate),
            ("abc:1.0", PackageAvailability::Indeterminate),
            ("1.0:extra", PackageAvailability::Indeterminate),
            ("1.0_1", PackageAvailability::Indeterminate),
            ("1.0/1", PackageAvailability::Indeterminate),
            ("1.0 2.0", PackageAvailability::Indeterminate),
        ];

        for (version, expected) in cases {
            let output = format!("nvidia-driver:\n  Candidate: {version}\n");

            assert_eq!(
                parse_apt_candidate_availability("nvidia-driver", &output),
                expected,
                "candidate version: {version:?}"
            );
        }
    }

    #[test]
    fn standard_nvidia_candidate_is_available() {
        let output =
            "nvidia-driver:\n  Installed: (none)\n  Candidate: 550.163.01-2\n  Version table:\n";
        assert_eq!(
            parse_apt_candidate_availability("nvidia-driver", output),
            PackageAvailability::Available
        );
    }

    #[test]
    fn tesla_candidate_is_available() {
        let output =
            "nvidia-tesla-535-driver:\n  Installed: (none)\n  Candidate: 535.274.02-1~deb13u1\n";
        assert_eq!(
            parse_apt_candidate_availability("nvidia-tesla-535-driver", output),
            PackageAvailability::Available
        );
    }

    #[test]
    fn explicit_missing_candidate_is_unavailable() {
        assert_eq!(
            parse_apt_candidate_availability("package", "package:\n  Candidate: (none)\n"),
            PackageAvailability::Unavailable
        );
    }

    #[test]
    fn empty_output_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("package", ""),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn missing_candidate_field_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("package", "package:\n  Installed: (none)\n"),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn empty_candidate_value_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("package", "package:\n  Candidate: \n"),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn duplicate_candidate_fields_are_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability(
                "package",
                "package:\n  Candidate: 550.163.01-2\n  Candidate: (none)\n"
            ),
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn candidate_with_multiple_tokens_is_indeterminate() {
        assert_eq!(
            parse_apt_candidate_availability("package", "package:\n  Candidate: invalid version\n"),
            PackageAvailability::Indeterminate
        );
    }
}

#[cfg(test)]
mod rootfs_apt_metadata_tests {
    use super::rootfs_has_apt_metadata;
    use std::fs;

    #[test]
    fn missing_metadata_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        assert!(!rootfs_has_apt_metadata(root.path()));
    }

    #[test]
    fn empty_package_lists_are_rejected() {
        let root = tempfile::tempdir().unwrap();

        let status = root.path().join("var/lib/dpkg/status");
        fs::create_dir_all(status.parent().unwrap()).unwrap();
        fs::write(status, "Package: example\n").unwrap();

        fs::create_dir_all(root.path().join("var/lib/apt/lists")).unwrap();

        assert!(!rootfs_has_apt_metadata(root.path()));
    }

    #[test]
    fn compressed_package_index_is_recognized() {
        let root = tempfile::tempdir().unwrap();

        let status = root.path().join("var/lib/dpkg/status");
        fs::create_dir_all(status.parent().unwrap()).unwrap();
        fs::write(status, "Package: example\n").unwrap();

        let lists = root.path().join("var/lib/apt/lists");
        fs::create_dir_all(&lists).unwrap();
        fs::write(
            lists.join("example_dists_trixie_main_binary-amd64_Packages.lz4"),
            b"index",
        )
        .unwrap();

        assert!(rootfs_has_apt_metadata(root.path()));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_rootfs_ancestor_is_rejected() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let actual_parent = directory.path().join("actual");
        let rootfs = actual_parent.join("rootfs");

        fs::create_dir_all(rootfs.join("var/lib/apt/lists")).unwrap();
        fs::create_dir_all(rootfs.join("var/lib/dpkg")).unwrap();

        fs::write(rootfs.join("var/lib/dpkg/status"), "").unwrap();
        fs::write(
            rootfs.join("var/lib/apt/lists/synthetic_Packages"),
            "Package: nvidia-driver\\nVersion: 999.0-1\\n",
        )
        .unwrap();

        let linked_parent = directory.path().join("linked");
        symlink(&actual_parent, &linked_parent).unwrap();

        let linked_rootfs = linked_parent.join("rootfs");

        assert!(
            !super::rootfs_has_apt_metadata(&linked_rootfs),
            "APT metadata must reject symlinked rootfs ancestors"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_apt_parent_directory_is_rejected() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let rootfs = directory.path();

        fs::create_dir_all(rootfs.join("var/lib/dpkg")).unwrap();
        fs::write(rootfs.join("var/lib/dpkg/status"), "").unwrap();

        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(outside.path().join("lists")).unwrap();
        fs::write(
            outside.path().join("lists/synthetic_Packages"),
            "Package: nvidia-driver\\nVersion: 999.0-1\\n",
        )
        .unwrap();

        symlink(outside.path(), rootfs.join("var/lib/apt")).unwrap();

        assert!(
            !super::rootfs_has_apt_metadata(rootfs),
            "APT metadata must reject symlinked intermediate directories"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_apt_lists_directory_is_rejected() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let rootfs = directory.path();

        fs::create_dir_all(rootfs.join("var/lib/apt")).unwrap();
        fs::create_dir_all(rootfs.join("var/lib/dpkg")).unwrap();
        fs::write(rootfs.join("var/lib/dpkg/status"), "").unwrap();

        let outside = tempfile::tempdir().unwrap();
        fs::write(
            outside.path().join("synthetic_Packages"),
            "Package: nvidia-driver\\nVersion: 999.0-1\\n",
        )
        .unwrap();

        symlink(outside.path(), rootfs.join("var/lib/apt/lists")).unwrap();

        assert!(!super::rootfs_has_apt_metadata(rootfs));
    }

    #[test]
    fn symlinked_package_index_is_rejected() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();

        let status = root.path().join("var/lib/dpkg/status");
        fs::create_dir_all(status.parent().unwrap()).unwrap();
        fs::write(status, "Package: example\n").unwrap();

        let lists = root.path().join("var/lib/apt/lists");
        fs::create_dir_all(&lists).unwrap();

        let outside = root.path().join("outside-index");
        fs::write(&outside, b"index").unwrap();

        symlink(
            &outside,
            lists.join("example_dists_trixie_main_binary-amd64_Packages"),
        )
        .unwrap();

        assert!(!rootfs_has_apt_metadata(root.path()));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_status_file_is_rejected() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();

        let status = root.path().join("var/lib/dpkg/status");
        fs::create_dir_all(status.parent().unwrap()).unwrap();

        let outside = root.path().join("outside-status");
        fs::write(&outside, "Package: example\n").unwrap();
        symlink(&outside, &status).unwrap();

        let lists = root.path().join("var/lib/apt/lists");
        fs::create_dir_all(&lists).unwrap();
        fs::write(
            lists.join("example_dists_trixie_main_binary-amd64_Packages"),
            b"index",
        )
        .unwrap();

        assert!(!rootfs_has_apt_metadata(root.path()));
    }
}

#[cfg(test)]
mod package_query_interface_tests {
    use super::{PackageAvailability, PackageQueryEnvironment, query_package_availability};
    use std::path::PathBuf;

    #[test]
    fn live_system_query_is_indeterminate() {
        assert_eq!(
            query_package_availability(&PackageQueryEnvironment::LiveSystem, "nvidia-driver",),
            PackageAvailability::Indeterminate,
        );
    }

    #[test]
    fn explicit_rootfs_query_finds_synthetic_candidate_without_writes() {
        use std::fs;

        let directory = tempfile::tempdir().unwrap();
        let rootfs = directory.path();

        for relative in [
            "etc/apt/apt.conf.d",
            "etc/apt/sources.list.d",
            "etc/apt/preferences.d",
            "var/lib/apt/lists",
            "var/lib/dpkg",
        ] {
            fs::create_dir_all(rootfs.join(relative)).unwrap();
        }

        fs::write(rootfs.join("var/lib/dpkg/status"), "").unwrap();
        fs::write(
            rootfs.join("etc/apt/sources.list"),
            "deb [trusted=yes] http://example.invalid/debian trixie main\n",
        )
        .unwrap();

        let index = rootfs.join(
            "var/lib/apt/lists/example.invalid_debian_dists_trixie_main_binary-amd64_Packages",
        );

        let contents = concat!(
            "Package: nvidia-driver\n",
            "Version: 999.0-1\n",
            "Architecture: amd64\n",
            "Maintainer: DAIA Test <test@example.invalid>\n",
            "Description: Synthetic package\n",
        );

        fs::write(&index, contents).unwrap();

        assert_eq!(
            query_package_availability(
                &PackageQueryEnvironment::RootFilesystem(rootfs.to_path_buf()),
                "nvidia-driver",
            ),
            PackageAvailability::Available,
        );

        assert_eq!(fs::read_to_string(&index).unwrap(), contents);
        assert!(!rootfs.join("var/cache/apt/pkgcache.bin").exists());
        assert!(!rootfs.join("var/cache/apt/srcpkgcache.bin").exists());
    }

    #[test]
    fn missing_rootfs_query_is_indeterminate() {
        assert_eq!(
            query_package_availability(
                &PackageQueryEnvironment::RootFilesystem(PathBuf::from(
                    "/nonexistent-daia-package-query-rootfs"
                ),),
                "nvidia-driver",
            ),
            PackageAvailability::Indeterminate,
        );
    }
}

#[cfg(test)]
mod package_query_environment_tests {
    use super::PackageQueryEnvironment;
    use std::path::PathBuf;

    #[test]
    fn live_system_is_distinct_from_explicit_rootfs() {
        assert_ne!(
            PackageQueryEnvironment::LiveSystem,
            PackageQueryEnvironment::RootFilesystem(PathBuf::from("/"))
        );
    }

    #[test]
    fn explicit_rootfs_path_is_preserved() {
        let path = PathBuf::from("/tmp/daia-test-rootfs");
        let environment = PackageQueryEnvironment::RootFilesystem(path.clone());

        assert_eq!(environment, PackageQueryEnvironment::RootFilesystem(path));
    }

    #[test]
    fn different_rootfs_paths_are_distinct() {
        assert_ne!(
            PackageQueryEnvironment::RootFilesystem(PathBuf::from("/tmp/rootfs-a")),
            PackageQueryEnvironment::RootFilesystem(PathBuf::from("/tmp/rootfs-b"))
        );
    }
}

#[cfg(test)]
mod package_availability_tests {
    use super::PackageAvailability;

    #[test]
    fn availability_states_are_distinct() {
        assert_ne!(
            PackageAvailability::Available,
            PackageAvailability::Unavailable
        );
        assert_ne!(
            PackageAvailability::Available,
            PackageAvailability::Indeterminate
        );
        assert_ne!(
            PackageAvailability::Unavailable,
            PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn indeterminate_is_not_available() {
        assert_ne!(
            PackageAvailability::Indeterminate,
            PackageAvailability::Available
        );
    }

    #[test]
    fn availability_can_be_preserved_as_metadata() {
        let states = [
            PackageAvailability::Available,
            PackageAvailability::Unavailable,
            PackageAvailability::Indeterminate,
        ];

        assert_eq!(states[0], PackageAvailability::Available);
        assert_eq!(states[1], PackageAvailability::Unavailable);
        assert_eq!(states[2], PackageAvailability::Indeterminate);
    }
}
