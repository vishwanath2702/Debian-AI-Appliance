//! Restricted DAIA model-import helper.
//!
//! Privileged imports require root authorization and restricted validation.

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();

    if is_model_list_request(&arguments) {
        let Some(device) = arguments[1].to_str() else {
            eprintln!("Invalid device path encoding");
            return ExitCode::FAILURE;
        };

        if let Err(message) = validate_device_path(device) {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }

        if !is_root() {
            eprintln!("DAIA model discovery requires administrator authorization");
            return ExitCode::FAILURE;
        }

        return run_restricted_model_list(device, arguments.len() == 3);
    }

    if is_model_recovery_status_request(&arguments) {
        let Some(model_name) = arguments[1].to_str() else {
            eprintln!("Invalid model name encoding");
            return ExitCode::FAILURE;
        };

        if let Err(message) = validate_model_name(model_name) {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }

        let Some(filename) = arguments[2].to_str() else {
            eprintln!("Invalid GGUF filename encoding");
            return ExitCode::FAILURE;
        };

        if let Err(message) = validate_gguf_filename(filename) {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }

        if !is_root() {
            eprintln!("DAIA model recovery status requires administrator authorization");
            return ExitCode::FAILURE;
        }

        return run_restricted_model_recovery_status(model_name, filename);
    }

    if is_model_resume_request(&arguments) {
        let Some(model_name) = arguments[1].to_str() else {
            eprintln!("Invalid model name encoding");
            return ExitCode::FAILURE;
        };

        if let Err(message) = validate_model_name(model_name) {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }

        if !is_root() {
            eprintln!("DAIA model recovery requires administrator authorization");
            return ExitCode::FAILURE;
        }

        return run_restricted_model_resume(model_name);
    }

    if let Err(message) = validate_argument_count(arguments.len()) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }

    let Some(device) = arguments[0].to_str() else {
        eprintln!("Invalid device path encoding");
        return ExitCode::FAILURE;
    };

    if let Err(message) = validate_device_path(device) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }

    let Some(filename) = arguments[1].to_str() else {
        eprintln!("Invalid GGUF filename encoding");
        return ExitCode::FAILURE;
    };

    if let Err(message) = validate_gguf_filename(filename) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }

    let Some(model_name) = arguments[2].to_str() else {
        eprintln!("Invalid model name encoding");
        return ExitCode::FAILURE;
    };

    if let Err(message) = validate_model_name(model_name) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }

    if !is_root() {
        eprintln!("DAIA model import requires administrator authorization");
        return ExitCode::FAILURE;
    }

    run_restricted_model_import(device, filename, model_name)
}

fn is_model_recovery_status_request(arguments: &[std::ffi::OsString]) -> bool {
    arguments.len() == 3 && arguments[0] == "recovery-status"
}

fn run_restricted_model_recovery_status(model_name: &str, filename: &str) -> ExitCode {
    match model_recovery_record_status(model_name, filename, std::path::Path::new("/")) {
        Ok(status) => {
            println!("{}", status.as_str());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Cannot inspect model recovery status: {error}");
            ExitCode::FAILURE
        }
    }
}

fn is_model_resume_request(arguments: &[std::ffi::OsString]) -> bool {
    arguments.len() == 2 && arguments[0] == "resume-model"
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ModelRecoveryRecordStatus {
    Recorded,
    NotRecorded,
}

impl ModelRecoveryRecordStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "RECORDED",
            Self::NotRecorded => "NOT_RECORDED",
        }
    }
}

fn model_recovery_record_status(
    model_name: &str,
    filename: &str,
    root: &std::path::Path,
) -> Result<ModelRecoveryRecordStatus, std::io::Error> {
    let appliance_state = state::ApplianceState::read_from_root(root)?;

    if appliance_state
        .model_realizations()
        .iter()
        .any(|realization| {
            realization.id().as_str() == model_name
                && realization.content().path().file_name() == Some(std::ffi::OsStr::new(filename))
        })
    {
        Ok(ModelRecoveryRecordStatus::Recorded)
    } else {
        Ok(ModelRecoveryRecordStatus::NotRecorded)
    }
}

fn run_restricted_model_resume(model_name: &str) -> ExitCode {
    use std::path::Path;

    let _import_lock = match lock_model_destination() {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("Model recovery security check failed: {error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = engine::RestrictedOllamaRunner::ensure_model_name_available(model_name) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let mut executor =
        engine::OllamaModelRealizationExecutor::new(engine::RestrictedOllamaRunner::default());

    match application::resume_model_realization_with(model_name, Path::new("/"), &mut executor) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Model recovery failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn is_model_list_request(arguments: &[std::ffi::OsString]) -> bool {
    (arguments.len() == 2 || (arguments.len() == 3 && arguments[2] == "--json"))
        && arguments[0] == "list-models"
}

fn run_restricted_model_list(device: &str, json: bool) -> ExitCode {
    use std::path::Path;

    let inspector = inspector::LinuxContentVolumeInspector::new()
        .with_command("/usr/bin/lsblk")
        .with_findmnt_command("/usr/bin/findmnt")
        .with_post_install_discovery()
        .with_restricted_environment();

    let mounter = inspector::LinuxContentVolumeMounter::new()
        .with_command("/usr/bin/mount")
        .with_umount_command("/usr/bin/umount")
        .with_lsblk_command("/usr/bin/lsblk")
        .with_restricted_environment();

    match application::discover_models_on_fresh_volume_with(&inspector, &mounter, Path::new(device))
    {
        Ok(report) => {
            if json {
                let mut entries = Vec::new();

                for discovered in report.models {
                    let Some(filename) = discovered
                        .item
                        .path()
                        .file_name()
                        .and_then(|filename| filename.to_str())
                    else {
                        eprintln!("Invalid GGUF filename encoding");
                        return ExitCode::FAILURE;
                    };

                    if validate_gguf_filename(filename).is_err() {
                        eprintln!("Invalid GGUF filename");
                        return ExitCode::FAILURE;
                    }

                    let model_name = discovered.metadata.name().filter(|name| name.len() <= 255);

                    entries.push(serde_json::json!({
                        "filename": filename,
                        "name": model_name,
                    }));
                }

                println!("{}", serde_json::Value::Array(entries));
            } else {
                for discovered in report.models {
                    if let Some(filename) = discovered.item.path().file_name() {
                        println!("{}", filename.to_string_lossy());
                    }
                }
            }

            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Error discovering GGUF models: {error}");
            ExitCode::FAILURE
        }
    }
}

fn format_model_import_total_bytes(total: u64) -> String {
    format!("DAIA_PROGRESS_TOTAL_BYTES={total}")
}

fn format_model_import_progress(copied: u64) -> String {
    format!("DAIA_PROGRESS_BYTES={copied}")
}

fn format_model_import_registration_phase() -> &'static str {
    "DAIA_PROGRESS_PHASE=registering"
}

#[allow(dead_code)]
fn run_restricted_model_import(
    requested_device: &str,
    filename: &str,
    model_name: &str,
) -> ExitCode {
    use std::path::Path;

    use inspector::ContentVolumeInspector;

    let _import_lock = match lock_model_destination() {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("Model import security check failed: {error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = engine::RestrictedOllamaRunner::ensure_model_name_available(model_name) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let volume_inspector = inspector::LinuxContentVolumeInspector::new()
        .with_command("/usr/bin/lsblk")
        .with_findmnt_command("/usr/bin/findmnt")
        .with_post_install_discovery()
        .with_restricted_environment();

    let volumes = match volume_inspector.inspect() {
        Ok(volumes) => volumes,
        Err(error) => {
            eprintln!("Error discovering model source volumes: {error}");
            return ExitCode::FAILURE;
        }
    };

    let volume = match application::select_post_install_model_volume(
        &volumes,
        Path::new(requested_device),
    ) {
        Ok(volume) => volume,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let mounter = inspector::LinuxContentVolumeMounter::new()
        .with_command("/usr/bin/mount")
        .with_umount_command("/usr/bin/umount")
        .with_lsblk_command("/usr/bin/lsblk")
        .with_restricted_environment();
    let mut executor =
        engine::OllamaModelRealizationExecutor::new(engine::RestrictedOllamaRunner::default());

    let mut progress = |copied: u64| {
        use std::io::Write;

        println!("{}", format_model_import_progress(copied));
        let _ = std::io::stdout().flush();
    };

    let mut total_size = |total: u64| {
        use std::io::Write;

        println!("{}", format_model_import_total_bytes(total));
        let _ = std::io::stdout().flush();
    };

    let mut registering = || {
        use std::io::Write;

        println!("{}", format_model_import_registration_phase());
        let _ = std::io::stdout().flush();
    };

    match application::import_and_realize_selected_model_on_volume_with_full_status(
        &mounter,
        &volume,
        Path::new(filename),
        model_name,
        Path::new("/"),
        &mut executor,
        &mut progress,
        &mut total_size,
        &mut registering,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[allow(dead_code)]
fn lock_model_destination() -> Result<std::os::fd::OwnedFd, String> {
    let directory = open_privileged_directory(
        std::path::Path::new("/var/lib/daia/content"),
    )?;

    lock_import_directory(directory)
}

fn lock_import_directory(
    directory: std::os::fd::OwnedFd,
) -> Result<std::os::fd::OwnedFd, String> {
    use rustix::fs::{FlockOperation, flock};

    flock(&directory, FlockOperation::NonBlockingLockExclusive)
        .map_err(|error| {
            format!("Cannot acquire exclusive model import/recovery lock: {error}")
        })?;

    Ok(directory)
}

#[cfg(test)]
fn validate_privileged_directory(path: &std::path::Path) -> Result<(), String> {
    open_privileged_directory(path).map(|_| ())
}

fn open_privileged_directory(
    path: &std::path::Path,
) -> Result<std::os::fd::OwnedFd, String> {
    use rustix::fs::{Mode, OFlags};
    use std::path::Component;

    if !path.is_absolute() {
        return Err("Model destination must be absolute".to_owned());
    }

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

    let mut directory = rustix::fs::open("/", flags, Mode::empty())
        .map_err(|error| format!("Cannot open model destination root: {error}"))?;

    let root_metadata = rustix::fs::fstat(&directory)
        .map_err(|error| format!("Cannot inspect model destination root: {error}"))?;

    if root_metadata.st_uid != 0 || root_metadata.st_mode & 0o022 != 0 {
        return Err("Unsafe model destination directory: /".to_owned());
    }

    let mut current = String::new();

    for component in path.components() {
        let Component::Normal(name) = component else {
            if matches!(component, Component::RootDir) {
                continue;
            }
            return Err("Invalid model destination path component".to_owned());
        };

        current.push('/');
        current.push_str(&name.to_string_lossy());

        directory = rustix::fs::openat(&directory, component, flags, Mode::empty())
            .map_err(|error| format!("Cannot open model destination {current}: {error}"))?;

        let metadata = rustix::fs::fstat(&directory)
            .map_err(|error| format!("Cannot inspect model destination {current}: {error}"))?;

        if metadata.st_uid != 0 || metadata.st_mode & 0o022 != 0 {
            return Err(format!("Unsafe model destination directory: {current}"));
        }
    }

    Ok(directory)
}

fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find(|line| line.starts_with("Uid:"))
                .and_then(|line| line.split_whitespace().nth(2))
                .and_then(|value| value.parse::<u32>().ok())
        })
        == Some(0)
}

fn validate_argument_count(count: usize) -> Result<(), &'static str> {
    if count != 3 {
        return Err("Usage: daia-model-import <device> <filename> <model-name>");
    }

    Ok(())
}

fn validate_model_name(name: &str) -> Result<(), &'static str> {
    let mut characters = name.chars();

    if !characters
        .next()
        .is_some_and(|character| character.is_ascii_alphanumeric())
        || !characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
    {
        return Err("Invalid model name");
    }

    Ok(())
}

fn validate_gguf_filename(filename: &str) -> Result<(), &'static str> {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.contains('/')
        || filename.contains('\\')
        || filename.chars().any(char::is_control)
        || !filename.to_ascii_lowercase().ends_with(".gguf")
    {
        return Err("Invalid GGUF filename");
    }

    Ok(())
}

fn validate_device_path(device: &str) -> Result<(), &'static str> {
    let Some(name) = device.strip_prefix("/dev/") else {
        return Err("Invalid device path");
    };

    if name.is_empty()
        || !name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
        || name == "."
        || name == ".."
    {
        return Err("Invalid device path");
    }

    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn import_directory_lock_excludes_concurrent_operations() {
        use rustix::fs::{Mode, OFlags, open};

        let temporary = tempfile::tempdir()
            .expect("private directory");

        let flags = OFlags::RDONLY
            | OFlags::DIRECTORY
            | OFlags::NOFOLLOW
            | OFlags::CLOEXEC;

        let acquire = || {
            let directory = open(
                temporary.path(),
                flags,
                Mode::empty(),
            ).expect("open private directory");

            super::lock_import_directory(directory)
        };

        let first = acquire().expect("first import lock");

        assert!(acquire().is_err(), "concurrent import must be blocked");

        drop(first);

        assert!(acquire().is_ok(), "lock must be released after operation");
    }

    use super::{
        validate_argument_count, validate_device_path, validate_gguf_filename, validate_model_name,
    };

    #[test]
    fn structured_discovery_requires_exact_json_option() {
        use std::ffi::OsString;

        let args = |items: &[&str]| {
            items
                .iter()
                .map(|item| OsString::from(*item))
                .collect::<Vec<_>>()
        };

        assert!(super::is_model_list_request(&args(&[
            "list-models",
            "/dev/sdb1",
            "--json"
        ])));

        assert!(super::is_model_list_request(&args(&[
            "list-models",
            "/dev/sdb1"
        ])));

        assert!(!super::is_model_list_request(&args(&[
            "list-models",
            "/dev/sdb1",
            "--invalid"
        ])));

        assert!(!super::is_model_list_request(&args(&[
            "list-models",
            "/dev/sdb1",
            "--json",
            "extra"
        ])));
    }

    #[test]
    fn model_import_registration_protocol_reports_phase() {
        assert_eq!(
            super::format_model_import_registration_phase(),
            "DAIA_PROGRESS_PHASE=registering"
        );
    }

    #[test]
    fn model_import_total_size_protocol_reports_exact_bytes() {
        assert_eq!(
            super::format_model_import_total_bytes(0),
            "DAIA_PROGRESS_TOTAL_BYTES=0"
        );
        assert_eq!(
            super::format_model_import_total_bytes(150_000),
            "DAIA_PROGRESS_TOTAL_BYTES=150000"
        );
    }

    #[test]
    fn model_import_progress_protocol_reports_exact_bytes() {
        assert_eq!(
            super::format_model_import_progress(0),
            "DAIA_PROGRESS_BYTES=0"
        );
        assert_eq!(
            super::format_model_import_progress(65_536),
            "DAIA_PROGRESS_BYTES=65536"
        );
        assert_eq!(
            super::format_model_import_progress(150_000),
            "DAIA_PROGRESS_BYTES=150000"
        );
    }

    #[test]
    fn privileged_directory_rejects_world_writable_destination() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = tempfile::tempdir().expect("create temporary directory");
        let destination = temporary.path().join("unsafe");

        std::fs::create_dir(&destination).expect("create destination");
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o777))
            .expect("set unsafe permissions");

        let result = super::validate_privileged_directory(&destination);

        assert!(
            result.is_err(),
            "privileged import must reject an unsafe destination"
        );
    }

    #[test]
    fn rejects_unsafe_model_names() {
        for name in [
            "",
            "../model",
            "model name",
            "model;rm",
            "-model",
            "model/tag",
        ] {
            assert!(validate_model_name(name).is_err(), "{name:?}");
        }

        for name in ["qwen2.5-local", "llama3", "model_v2"] {
            assert!(validate_model_name(name).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn rejects_unsafe_gguf_filenames() {
        for filename in [
            "",
            ".",
            "..",
            "../model.gguf",
            "/tmp/model.gguf",
            "folder/model.gguf",
            "folder\\\\model.gguf",
            "model.txt",
            "model.gguf\\n",
        ] {
            assert!(validate_gguf_filename(filename).is_err(), "{filename:?}");
        }

        for filename in ["model.gguf", "qwen2.5-q4_0.gguf", "MODEL.GGUF"] {
            assert!(validate_gguf_filename(filename).is_ok(), "{filename:?}");
        }
    }

    #[test]
    fn validates_device_paths() {
        for device in [
            "",
            "sdb1",
            "/tmp/sdb1",
            "/dev/",
            "/dev/../sda",
            "/dev/disk/by-id/example",
            "/dev/.",
            "/dev/..",
        ] {
            assert!(validate_device_path(device).is_err(), "{device:?}");
        }

        for device in ["/dev/sdb1", "/dev/nvme0n1p2", "/dev/mmcblk0p1"] {
            assert!(validate_device_path(device).is_ok(), "{device:?}");
        }
    }

    #[test]
    fn recognizes_only_explicit_model_listing_requests() {
        use std::ffi::OsString;

        let args =
            |values: &[&str]| -> Vec<OsString> { values.iter().map(OsString::from).collect() };

        assert!(super::is_model_list_request(&args(&[
            "list-models",
            "/dev/sda1",
        ])));

        assert!(!super::is_model_list_request(&args(&[])));
        assert!(!super::is_model_list_request(&args(&["list-models"])));
        assert!(!super::is_model_list_request(&args(&[
            "list-models",
            "/dev/sda1",
            "extra",
        ])));
        assert!(!super::is_model_list_request(&args(&[
            "/dev/sda1",
            "model.gguf",
            "model-name",
        ])));
    }

    #[test]
    fn recovery_record_status_reports_recorded_model() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("appliance");

        let mut appliance_state = state::ApplianceState::new("desktop");
        appliance_state.record_model_realization(model::ModelRealization::new(
            model::ModelRealizationId::new("recorded-model"),
            model::InferenceEngineId::ollama(),
            model::ImportedContentItem::new(
                model::ExternalContentItemId::new("source"),
                "/var/lib/daia/content/model.gguf",
            ),
        ));
        appliance_state.write_to_root(&root).expect("persist state");

        let result = super::model_recovery_record_status("recorded-model", "model.gguf", &root)
            .expect("read recovery status");

        assert_eq!(result.as_str(), "RECORDED");
    }

    #[test]
    fn recovery_record_status_rejects_different_gguf_filename() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("appliance");

        let mut appliance_state = state::ApplianceState::new("desktop");
        appliance_state.record_model_realization(model::ModelRealization::new(
            model::ModelRealizationId::new("recorded-model"),
            model::InferenceEngineId::ollama(),
            model::ImportedContentItem::new(
                model::ExternalContentItemId::new("source"),
                "/var/lib/daia/content/model.gguf",
            ),
        ));
        appliance_state.write_to_root(&root).expect("persist state");

        let result = super::model_recovery_record_status("recorded-model", "different.gguf", &root)
            .expect("read recovery status");

        assert_eq!(result.as_str(), "NOT_RECORDED");
    }

    #[test]
    fn recovery_record_status_reports_missing_model() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("appliance");

        state::ApplianceState::new("desktop")
            .write_to_root(&root)
            .expect("persist state");

        let result = super::model_recovery_record_status("absent-model", "model.gguf", &root)
            .expect("read recovery status");

        assert_eq!(result.as_str(), "NOT_RECORDED");
    }

    #[test]
    fn recovery_record_status_does_not_hide_state_read_failure() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let root = temporary.path().join("appliance");

        let result = super::model_recovery_record_status("any-model", "model.gguf", &root);

        assert!(
            result.is_err(),
            "missing state must not be treated as absent model"
        );
    }

    #[test]
    fn recognizes_only_explicit_recovery_status_requests() {
        use std::ffi::OsString;

        let args =
            |values: &[&str]| -> Vec<OsString> { values.iter().map(OsString::from).collect() };

        assert!(super::is_model_recovery_status_request(&args(&[
            "recovery-status",
            "recorded-model",
            "model.gguf",
        ])));

        for values in [
            vec![],
            vec!["recovery-status"],
            vec!["recovery-status", "model"],
            vec!["recovery-status", "model", "model.gguf", "extra"],
            vec!["resume-model", "model"],
            vec!["list-models", "/dev/sdb1"],
            vec!["/dev/sdb1", "model.gguf", "model"],
        ] {
            assert!(
                !super::is_model_recovery_status_request(&args(&values)),
                "{values:?}"
            );
        }
    }

    #[test]
    fn recognizes_only_explicit_model_recovery_requests() {
        use std::ffi::OsString;

        let args =
            |values: &[&str]| -> Vec<OsString> { values.iter().map(OsString::from).collect() };

        assert!(super::is_model_resume_request(&args(&[
            "resume-model",
            "recovery-model",
        ])));

        assert!(!super::is_model_resume_request(&args(&[])));
        assert!(!super::is_model_resume_request(&args(&["resume-model"])));
        assert!(!super::is_model_resume_request(&args(&[
            "resume-model",
            "recovery-model",
            "extra",
        ])));
        assert!(!super::is_model_resume_request(&args(&[
            "list-models",
            "/dev/sda1",
        ])));
        assert!(!super::is_model_resume_request(&args(&[
            "/dev/sda1",
            "model.gguf",
            "recovery-model",
        ])));
    }

    #[test]
    fn requires_exactly_three_arguments() {
        for count in [0, 1, 2, 4, 5] {
            assert!(validate_argument_count(count).is_err());
        }

        assert!(validate_argument_count(3).is_ok());
    }
}
