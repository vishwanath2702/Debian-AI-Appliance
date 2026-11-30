//! DAIA command-line interface.

use application::{WizardState, load_appliance_profiles, load_content_repositories};
use engine::{
    BootstrapConfig, BuildContext, DryRunContentImportOperationExecutor,
    DryRunInstallationExecutor, Engine, InstallationOperation, SystemInstallationOperationExecutor,
};
use inspector::{
    ContentInspector, ContentVolumeInspector, ContentVolumeMounter, DebianIsoInspector,
    IsoInspector, LinuxContentVolumeInspector, LinuxStorageInspector,
    LocalFilesystemContentInspector, StorageInspector,
};
use model::{
    Capability, InferenceEngineArchitectureSupport, InferenceEngineId, Plan, UserConfiguration,
};
use registry::{ContentRepositoryRepository, PackageRepository};
use std::env;
use std::io::{self, Write};
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
mod appliance_profile_repository;
mod benchmark_events;
mod model_benchmark;
mod model_installed;
mod provider_registry;

struct BuildOptions {
    rootfs: PathBuf,
    source_iso: PathBuf,
    work_directory: PathBuf,
    output_iso: PathBuf,
    daia_payload_directory: PathBuf,
    ollama_offline_approved: bool,
}

fn daia_data_directory() -> PathBuf {
    let installed = PathBuf::from("/usr/share/daia");

    if installed.is_dir() {
        installed
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../registry")
    }
}

fn package_manifest_directory() -> PathBuf {
    daia_data_directory().join("package-manifests")
}
fn content_repository_directory() -> PathBuf {
    daia_data_directory().join("content-repositories")
}
fn asset_directory() -> PathBuf {
    daia_data_directory().join("assets")
}

fn main() -> ExitCode {
    let arguments = env::args().skip(1).collect::<Vec<_>>();

    run(&arguments)
}

fn realize_models_with<E>(
    realizations: &[model::ModelRealization],
    executor: &mut E,
) -> Result<(), E::Error>
where
    E: engine::ModelRealizationExecutor,
{
    for realization in realizations {
        executor.execute(realization)?;
    }

    Ok(())
}

fn run_realize_models_from_root_with<E>(
    root: impl AsRef<std::path::Path>,
    executor: &mut E,
) -> ExitCode
where
    E: engine::ModelRealizationExecutor,
    E::Error: std::fmt::Display,
{
    let appliance_state = match state::ApplianceState::read_from_root(root) {
        Ok(appliance_state) => appliance_state,
        Err(error) => {
            eprintln!("Error loading appliance state: {error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = realize_models_with(appliance_state.model_realizations(), executor) {
        eprintln!("Error realizing models: {error}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

fn run_realize_models_from_root(root: impl AsRef<std::path::Path>) -> ExitCode {
    let mut executor =
        engine::OllamaModelRealizationExecutor::new(engine::RestrictedOllamaRunner::default());

    run_realize_models_from_root_with(root, &mut executor)
}

fn run_realize_models() -> ExitCode {
    run_realize_models_from_root("/")
}

fn apply_post_install_model_add_with<E>(
    engine: &engine::Engine,
    prepared: &engine::PreparedContentImport,
    model_realization_intents: &[model::ModelRealizationIntent],
    root: impl AsRef<std::path::Path>,
    executor: &mut E,
) -> ExitCode
where
    E: engine::ModelRealizationExecutor,
    E::Error: std::fmt::Display,
{
    match application::apply_post_install_model_import_with(
        engine,
        prepared,
        model_realization_intents,
        root,
        executor,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

// Owns a DAIA content mount until explicit cleanup or scope exit.
struct MountedContentGuard<'a, M: ContentVolumeMounter> {
    mounter: &'a M,
    mountpoint: PathBuf,
    cleanup_attempted: bool,
}

impl<M: ContentVolumeMounter> MountedContentGuard<'_, M> {
    fn cleanup(&mut self) -> Result<(), inspector::StorageInspectError> {
        self.cleanup_attempted = true;
        self.mounter.unmount(&self.mountpoint)
    }
}

impl<M: ContentVolumeMounter> Drop for MountedContentGuard<'_, M> {
    fn drop(&mut self) {
        if !self.cleanup_attempted {
            if let Err(error) = self.cleanup() {
                eprintln!("Error unmounting content volume during cleanup: {error}");
            }
        }
    }
}

// Runs an operation while a DAIA-owned content volume is mounted.
// Explicit cleanup preserves errors; the guard also handles panic unwinding.
fn with_mounted_content_volume<M, F, T>(
    mounter: &M,
    volume: &model::DiscoveredContentVolume,
    operation: F,
) -> Result<T, String>
where
    M: ContentVolumeMounter,
    F: FnOnce(&Path) -> Result<T, String>,
{
    let mountpoint = mounter
        .mount_read_only(volume)
        .map_err(|error| format!("Error mounting content volume: {error}"))?;

    let mut guard = MountedContentGuard {
        mounter,
        mountpoint,
        cleanup_attempted: false,
    };

    let operation_result = operation(&guard.mountpoint);
    let cleanup_result = guard.cleanup();

    match (operation_result, cleanup_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(format!("Error unmounting content volume: {error}")),
        (Err(operation_error), Err(cleanup_error)) => Err(format!(
            "{operation_error}; also failed to unmount content volume: {cleanup_error}"
        )),
    }
}

fn discover_post_install_content_volumes<I>(
    inspector: &I,
) -> Result<Vec<model::DiscoveredContentVolume>, inspector::StorageInspectError>
where
    I: ContentVolumeInspector,
{
    inspector.inspect()
}

fn select_discovered_content_volume(
    volumes: &[model::DiscoveredContentVolume],
    requested_device: &Path,
) -> Result<model::DiscoveredContentVolume, String> {
    let mut matches = volumes
        .iter()
        .filter(|volume| volume.device_path() == requested_device);

    let selected = matches.next().ok_or_else(|| {
        format!(
            "Content volume was not discovered: {}",
            requested_device.display()
        )
    })?;

    if matches.next().is_some() {
        return Err(format!(
            "Ambiguous content volume device: {}",
            requested_device.display()
        ));
    }

    Ok(selected.clone())
}

fn format_model_volume_paths(paths: &[&str]) -> String {
    paths.iter().map(|path| format!("{path}\n")).collect()
}

fn run_model_volume_list() -> ExitCode {
    let volumes = match application::discover_post_install_model_volumes() {
        Ok(volumes) => volumes,
        Err(error) => {
            eprintln!("Error discovering model source volumes: {error}");
            return ExitCode::FAILURE;
        }
    };

    let paths: Vec<_> = volumes
        .iter()
        .map(|volume| volume.device_path().to_string_lossy())
        .collect();
    let references: Vec<_> = paths.iter().map(|path| path.as_ref()).collect();

    print!("{}", format_model_volume_paths(&references));

    ExitCode::SUCCESS
}

fn format_model_filenames(report: &application::ModelDiscoveryReport) -> String {
    let mut output = String::new();

    for discovered in &report.models {
        if let Some(filename) = discovered.item.path().file_name() {
            output.push_str(&filename.to_string_lossy());
            output.push('\n');
        }
    }

    output
}

fn validate_model_import_arguments(
    requested_device: &str,
    filename: &str,
    model_name: &str,
) -> Result<(), String> {
    if requested_device.trim().is_empty() {
        return Err("Model source device cannot be empty".to_owned());
    }

    application::validate_selected_model_filename(Path::new(filename))?;

    if model_name.trim().is_empty() {
        return Err("DAIA model name cannot be empty".to_owned());
    }

    Ok(())
}

fn run_model_import_volume(requested_device: &str, filename: &str, model_name: &str) -> ExitCode {
    if let Err(error) = validate_model_import_arguments(requested_device, filename, model_name) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let volumes = match application::discover_post_install_model_volumes() {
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

    let mounter = inspector::LinuxContentVolumeMounter::new();
    let mut executor =
        engine::OllamaModelRealizationExecutor::new(engine::RestrictedOllamaRunner::default());

    match application::import_and_realize_selected_model_on_volume_with(
        &mounter,
        &volume,
        Path::new(filename),
        model_name,
        Path::new("/"),
        &mut executor,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_model_file_list(requested_device: &str) -> ExitCode {
    let report =
        match application::discover_models_on_post_install_volume(Path::new(requested_device)) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("Error discovering GGUF models: {error}");
                return ExitCode::FAILURE;
            }
        };

    for issue in &report.issues {
        eprintln!(
            "Warning: could not inspect {}: {}",
            issue.path.display(),
            issue.message
        );
    }

    print!("{}", format_model_filenames(&report));

    ExitCode::SUCCESS
}

fn run_model_volume_discovery() -> ExitCode {
    let inspector = LinuxContentVolumeInspector::new().with_post_install_discovery();

    let volumes = match discover_post_install_content_volumes(&inspector) {
        Ok(volumes) => volumes,
        Err(error) => {
            eprintln!("Error discovering model source volumes: {error}");
            return ExitCode::FAILURE;
        }
    };

    println!("Discovered model source volumes:");

    for volume in &volumes {
        println!("  {}", volume.device_path().display());
    }

    ExitCode::SUCCESS
}

fn run_model_add_volume(requested_device: &str) -> ExitCode {
    let inspector = LinuxContentVolumeInspector::new().with_post_install_discovery();

    let volumes = match discover_post_install_content_volumes(&inspector) {
        Ok(volumes) => volumes,
        Err(error) => {
            eprintln!("Error discovering model source volumes: {error}");
            return ExitCode::FAILURE;
        }
    };

    let volume = match select_discovered_content_volume(&volumes, Path::new(requested_device)) {
        Ok(volume) => volume,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let mounter = inspector::LinuxContentVolumeMounter::new();

    match with_mounted_content_volume(&mounter, &volume, |mountpoint| {
        let directory = mountpoint
            .to_str()
            .ok_or_else(|| "Mounted content path is not valid UTF-8".to_owned())?;

        if run_model_add(Some(directory)) == ExitCode::SUCCESS {
            Ok(())
        } else {
            Err("Model import workflow failed".to_owned())
        }
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_model_add(selected_directory: Option<&str>) -> ExitCode {
    if let Some(directory) = selected_directory {
        let path = Path::new(directory);

        if !path.is_dir() {
            eprintln!("Model source is not a directory: {}", path.display());
            return ExitCode::FAILURE;
        }
    }

    let repositories = match selected_directory {
        Some(directory) => {
            let repository_id = model::ContentRepositoryId::new("selected-model-folder");
            vec![model::ContentRepository::with_sources(
                "selected-model-folder",
                "User-selected model directory",
                vec![model::ContentSource::new(
                    "selected-model-folder-source",
                    repository_id,
                    directory,
                )],
            )]
        }
        None => match load_content_repositories() {
            Ok(repositories) => repositories,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        },
    };

    if repositories.is_empty() {
        eprintln!("No content repositories found.");
        return ExitCode::FAILURE;
    }

    println!();
    println!("Content repositories:");

    for (index, repository) in repositories.iter().enumerate() {
        println!(
            "  {}. {}  {}",
            index + 1,
            repository.id(),
            repository.description()
        );
    }

    print!("Select content repository [1-{}]: ", repositories.len());

    if let Err(error) = io::stdout().flush() {
        eprintln!("Error writing prompt: {error}");
        return ExitCode::FAILURE;
    }

    let mut input = String::new();

    if let Err(error) = io::stdin().read_line(&mut input) {
        eprintln!("Error reading selection: {error}");
        return ExitCode::FAILURE;
    }

    let selection = match parse_content_repository_selection(&input, repositories.len()) {
        Ok(selection) => selection,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let repository = &repositories[selection - 1];
    let engine = Engine::from_registry(registry::Registry::default());
    let inspector = inspector::LocalFilesystemContentInspector::new();

    let items = match engine.repository_content_items(repository, &inspector) {
        Ok(items) => items,
        Err(error) => {
            eprintln!("Error discovering external content: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut models = Vec::new();

    for item in items {
        match engine.inspect_external_model(&item) {
            Ok(Some(metadata)) => models.push((item, metadata)),
            Ok(None) => {}
            Err(error) => {
                eprintln!(
                    "Error inspecting external content {}: {error}",
                    item.path().display()
                );
                return ExitCode::FAILURE;
            }
        }
    }

    if models.is_empty() {
        eprintln!("No GGUF models found in the selected content repository.");
        return ExitCode::FAILURE;
    }

    println!();
    println!("GGUF models:");

    for (index, (item, metadata)) in models.iter().enumerate() {
        match metadata.name() {
            Some(name) => println!("  {}. {}  ({name})", index + 1, item.path().display()),
            None => println!("  {}. {}", index + 1, item.path().display()),
        }
    }

    print!("Select model [1-{}]: ", models.len());

    if let Err(error) = io::stdout().flush() {
        eprintln!("Error writing prompt: {error}");
        return ExitCode::FAILURE;
    }

    input.clear();

    if let Err(error) = io::stdin().read_line(&mut input) {
        eprintln!("Error reading selection: {error}");
        return ExitCode::FAILURE;
    }

    let selections = match parse_external_content_selection(&input, models.len()) {
        Ok(selections) => selections,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    if selections.len() != 1 {
        eprintln!("Select exactly one model.");
        return ExitCode::FAILURE;
    }

    let item = models[selections[0] - 1].0.clone();

    print!("DAIA model name: ");

    if let Err(error) = io::stdout().flush() {
        eprintln!("Error writing prompt: {error}");
        return ExitCode::FAILURE;
    }

    input.clear();

    if let Err(error) = io::stdin().read_line(&mut input) {
        eprintln!("Error reading model name: {error}");
        return ExitCode::FAILURE;
    }

    let model_name = input.trim();

    if model_name.is_empty() {
        eprintln!("DAIA model name cannot be empty.");
        return ExitCode::FAILURE;
    }

    let prepared = match engine.prepare_content_import(
        model::ContentImportIntent::new(vec![item.id().clone()]),
        vec![item.clone()],
        model::ContentImportDestination::new("/var/lib/daia/content"),
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            eprintln!("Error preparing model import: {error}");
            return ExitCode::FAILURE;
        }
    };

    let realization_intent = model::ModelRealizationIntent::new(
        model::ModelRealizationId::new(model_name),
        model::InferenceEngineId::ollama(),
        item.id().clone(),
    );

    let mut executor =
        engine::OllamaModelRealizationExecutor::new(engine::RestrictedOllamaRunner::default());

    apply_post_install_model_add_with(
        &engine,
        &prepared,
        &[realization_intent],
        "/",
        &mut executor,
    )
}

fn run_query_package(rootfs: &str, package: &str) -> ExitCode {
    let environment = engine::PackageQueryEnvironment::RootFilesystem(PathBuf::from(rootfs));

    let availability = engine::query_package_availability(&environment, package);

    println!("{availability:?}");

    match availability {
        engine::PackageAvailability::Available | engine::PackageAvailability::Unavailable => {
            ExitCode::SUCCESS
        }
        engine::PackageAvailability::Indeterminate => ExitCode::FAILURE,
    }
}

fn run_verify_rootfs(capability: &str, rootfs: &str) -> ExitCode {
    if capability != "desktop" {
        eprintln!("Unsupported rootfs verification capability: {capability}");
        return ExitCode::FAILURE;
    }

    let repository = match PackageRepository::from_directory(package_manifest_directory()) {
        Ok(repository) => repository,
        Err(error) => {
            eprintln!("Error loading package manifests: {error}");
            return ExitCode::FAILURE;
        }
    };

    match engine::verify_desktop_rootfs(Path::new(rootfs), &repository) {
        Ok(()) => {
            println!("Desktop rootfs verification passed: {rootfs}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Desktop rootfs verification failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String]) -> ExitCode {
    match arguments {
        [command, operation, rootfs, payload, workspace, output_iso]
            if command == "iso-refresh" && operation == "stage" =>
        {
            run_iso_refresh_stage(rootfs, payload, workspace, output_iso)
        }
        [
            command,
            operation,
            rootfs,
            payload,
            workspace,
            output_iso,
            cli_binary,
            tui_binary,
            model_import_helper,
            firstboot_service,
        ] if command == "iso-refresh" && operation == "deploy" => run_iso_refresh_deploy(
            rootfs,
            payload,
            workspace,
            output_iso,
            cli_binary,
            tui_binary,
            model_import_helper,
            firstboot_service,
        ),
        [
            command,
            operation,
            rootfs,
            payload,
            workspace,
            output_iso,
            source_iso,
        ] if command == "iso-refresh" && operation == "package" => {
            run_iso_refresh_package(rootfs, payload, workspace, output_iso, source_iso, false)
        }
        [
            command,
            operation,
            rootfs,
            payload,
            workspace,
            output_iso,
            source_iso,
            approval,
        ] if command == "iso-refresh"
            && operation == "package"
            && approval == "--ollama-approved-offline" =>
        {
            run_iso_refresh_package(rootfs, payload, workspace, output_iso, source_iso, true)
        }
        [command, rootfs, package] if command == "query-package" => {
            run_query_package(rootfs, package)
        }
        [command, capability, rootfs] if command == "verify-rootfs" => {
            run_verify_rootfs(capability, rootfs)
        }
        [command] if command == "wizard" => run_wizard(),
        [command] if command == "install" => run_install(),
        [command] if command == "realize-models" => run_realize_models(),
        [command, subcommand] if command == "model" && subcommand == "installed" => {
            model_installed::run(false)
        }
        [command, subcommand, option]
            if command == "model" && subcommand == "installed" && option == "--json" =>
        {
            model_installed::run(true)
        }
        [command, subcommand, model_name] if command == "model" && subcommand == "benchmark" => {
            model_benchmark::run(model_name)
        }
        [command, subcommand, model_name, option]
            if command == "model" && subcommand == "benchmark" && option == "--events-jsonl" =>
        {
            model_benchmark::run_events_jsonl(model_name)
        }
        [command, subcommand] if command == "model" && subcommand == "discover" => {
            run_model_volume_discovery()
        }
        [command, subcommand] if command == "model" && subcommand == "list-volumes" => {
            run_model_volume_list()
        }
        [command, subcommand, device] if command == "model" && subcommand == "list-models" => {
            run_model_file_list(device)
        }
        [command, subcommand, device, filename, model_name]
            if command == "model" && subcommand == "import-volume" =>
        {
            run_model_import_volume(device, filename, model_name)
        }
        [command, subcommand, device] if command == "model" && subcommand == "add-volume" => {
            run_model_add_volume(device)
        }
        [command, subcommand] if command == "model" && subcommand == "add" => run_model_add(None),
        [command, subcommand, directory] if command == "model" && subcommand == "add" => {
            run_model_add(Some(directory))
        }
        [capability_name] => run_plan(capability_name),
        [command, capability_name] if command == "plan" => run_plan(capability_name),
        [command, profile_name] if command == "plan-profile" => run_profile_plan(profile_name),
        [
            command,
            capability_name,
            rootfs,
            source_iso,
            work_directory,
            output_iso,
            daia_payload_directory,
        ] if command == "build-iso" => run_iso_build(
            capability_name,
            &BuildOptions {
                rootfs: PathBuf::from(rootfs),
                source_iso: PathBuf::from(source_iso),
                work_directory: PathBuf::from(work_directory),
                output_iso: PathBuf::from(output_iso),
                daia_payload_directory: PathBuf::from(daia_payload_directory),
                ollama_offline_approved: false,
            },
        ),
        [
            command,
            capability_name,
            rootfs,
            source_iso,
            work_directory,
            output_iso,
            daia_payload_directory,
            approval,
        ] if command == "build-iso" && approval == "--ollama-approved-offline" => run_iso_build(
            capability_name,
            &BuildOptions {
                rootfs: PathBuf::from(rootfs),
                source_iso: PathBuf::from(source_iso),
                work_directory: PathBuf::from(work_directory),
                output_iso: PathBuf::from(output_iso),
                daia_payload_directory: PathBuf::from(daia_payload_directory),
                ollama_offline_approved: true,
            },
        ),
        _ => {
            print_usage();
            ExitCode::FAILURE
        }
    }
}
fn run_iso_refresh_stage(
    rootfs: &str,
    payload: &str,
    workspace: &str,
    output_iso: &str,
) -> ExitCode {
    let inputs = engine::IsoRefreshInputs {
        rootfs: PathBuf::from(rootfs),
        payload: PathBuf::from(payload),
        workspace: PathBuf::from(workspace),
        output_iso: PathBuf::from(output_iso),
    };

    if let Err(error) = inputs.stage() {
        eprintln!("ISO refresh staging failed: {error}");
        return ExitCode::FAILURE;
    }

    println!(
        "ISO refresh candidate staged at {}",
        inputs.workspace.display()
    );
    ExitCode::SUCCESS
}

fn run_iso_refresh_deploy(
    rootfs: &str,
    payload: &str,
    workspace: &str,
    output_iso: &str,
    cli_binary: &str,
    tui_binary: &str,
    model_import_helper: &str,
    firstboot_service: &str,
) -> ExitCode {
    let inputs = engine::IsoRefreshInputs {
        rootfs: PathBuf::from(rootfs),
        payload: PathBuf::from(payload),
        workspace: PathBuf::from(workspace),
        output_iso: PathBuf::from(output_iso),
    };

    if let Err(error) = inputs.deploy_artifacts(
        Path::new(cli_binary),
        Path::new(tui_binary),
        Path::new(model_import_helper),
        Path::new(firstboot_service),
    ) {
        eprintln!("ISO refresh deployment failed: {error}");
        return ExitCode::FAILURE;
    }

    println!(
        "ISO refresh artifacts deployed to {}",
        inputs.workspace.display()
    );
    ExitCode::SUCCESS
}

fn run_iso_refresh_package(
    rootfs: &str,
    payload: &str,
    workspace: &str,
    output_iso: &str,
    source_iso: &str,
    approved_offline: bool,
) -> ExitCode {
    let inputs = engine::IsoRefreshInputs {
        rootfs: PathBuf::from(rootfs),
        payload: PathBuf::from(payload),
        workspace: PathBuf::from(workspace),
        output_iso: PathBuf::from(output_iso),
    };

    if let Err(error) =
        inputs.package_candidate_with_ollama_approval(Path::new(source_iso), approved_offline)
    {
        eprintln!("ISO refresh packaging failed: {error}");
        return ExitCode::FAILURE;
    }

    println!(
        "ISO refresh candidate packaged at {}",
        inputs.output_iso.display()
    );
    ExitCode::SUCCESS
}

fn run_profile_plan(profile_name: &str) -> ExitCode {
    let Some(engine) = load_engine() else {
        return ExitCode::FAILURE;
    };

    let repository = match appliance_profile_repository::load() {
        Ok(repository) => repository,
        Err(error) => {
            eprintln!("Error loading appliance profile repository: {error}");
            return ExitCode::FAILURE;
        }
    };

    let Some(profile) = repository.profile(profile_name) else {
        eprintln!("Error: appliance profile \"{profile_name}\" not found");
        return ExitCode::FAILURE;
    };

    match engine.plan_profile(profile) {
        Ok(plans) => {
            for (index, plan) in plans.iter().enumerate() {
                if index > 0 {
                    println!();
                }

                print_plan(plan);
            }

            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_plan(capability_name: &str) -> ExitCode {
    let Some(engine) = load_engine() else {
        return ExitCode::FAILURE;
    };

    match engine.plan(&Capability::new(capability_name)) {
        Ok(plan) => {
            print_plan(&plan);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_iso_build(capability_name: &str, options: &BuildOptions) -> ExitCode {
    let Some(engine) = load_engine() else {
        return ExitCode::FAILURE;
    };

    let package_repository = match PackageRepository::from_directory(package_manifest_directory()) {
        Ok(repository) => repository,
        Err(error) => {
            eprintln!("Error loading package repository: {error}");
            return ExitCode::FAILURE;
        }
    };

    let context = match create_build_context(options) {
        Ok(context) => context,
        Err(error) => {
            eprintln!("Error preparing build context: {error}");
            return ExitCode::FAILURE;
        }
    };
    match engine.build_iso(
        &Capability::new(capability_name),
        &context,
        &package_repository,
    ) {
        Ok(plan) => {
            print_plan(&plan);
            println!();
            println!("ISO image  : {}", options.output_iso.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Error building ISO: {error:?}");
            ExitCode::FAILURE
        }
    }
}

// Model Exporter remains an explicitly selected build capability.
// Stale release binaries must never silently enable it.
fn model_exporter_release_binaries(
    release_directory: &Path,
    mode: &str,
) -> Result<Option<(PathBuf, PathBuf)>, Box<dyn std::error::Error>> {
    match mode {
        "disabled" => Ok(None),
        "enabled" => {
            let broker = release_directory.join("daia-model-export-broker");
            let worker = release_directory.join("daia-model-export-worker");

            for binary in [&broker, &worker] {
                let metadata = std::fs::symlink_metadata(binary)
                    .map_err(|error| format!(
                        "Model Exporter binary unavailable at {}: {error}",
                        binary.display()
                    ))?;

                if !metadata.is_file() || metadata.file_type().is_symlink() {
                    return Err(format!(
                        "Unsafe Model Exporter release binary: {}",
                        binary.display()
                    ).into());
                }
            }

            Ok(Some((broker, worker)))
        }
        _ => Err(
            "DAIA_BUILD_MODEL_EXPORTER must be enabled or disabled".into()
        ),
    }
}

#[cfg(test)]
mod model_exporter_build_selection_tests {
    use super::*;

    #[test]
    fn disabled_ignores_existing_exporter_binaries() {
        let directory = tempfile::tempdir().unwrap();

        for name in [
            "daia-model-export-broker",
            "daia-model-export-worker",
        ] {
            std::fs::write(directory.path().join(name), b"fixture").unwrap();
        }

        assert!(
            model_exporter_release_binaries(directory.path(), "disabled")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn disabled_does_not_require_exporter_binaries() {
        let directory = tempfile::tempdir().unwrap();

        assert!(
            model_exporter_release_binaries(directory.path(), "disabled")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn enabled_requires_complete_binary_pair() {
        let directory = tempfile::tempdir().unwrap();

        std::fs::write(
            directory.path().join("daia-model-export-broker"),
            b"fixture",
        ).unwrap();

        assert!(
            model_exporter_release_binaries(directory.path(), "enabled")
                .is_err()
        );

        std::fs::write(
            directory.path().join("daia-model-export-worker"),
            b"fixture",
        ).unwrap();

        assert!(
            model_exporter_release_binaries(directory.path(), "enabled")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn invalid_mode_is_rejected() {
        let directory = tempfile::tempdir().unwrap();

        assert!(
            model_exporter_release_binaries(directory.path(), "automatic")
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn enabled_rejects_symlinked_binary() {
        let directory = tempfile::tempdir().unwrap();

        let outside = directory.path().join("outside");
        std::fs::write(&outside, b"fixture").unwrap();

        std::os::unix::fs::symlink(
            &outside,
            directory.path().join("daia-model-export-broker"),
        ).unwrap();

        std::fs::write(
            directory.path().join("daia-model-export-worker"),
            b"fixture",
        ).unwrap();

        assert!(
            model_exporter_release_binaries(directory.path(), "enabled")
                .is_err()
        );
    }
}

fn create_build_context(
    options: &BuildOptions,
) -> Result<BuildContext, Box<dyn std::error::Error>> {
    let inspector = DebianIsoInspector::new();

    let metadata = inspector.inspect(&options.source_iso)?;

    let bootstrap = BootstrapConfig::from_iso_metadata(&metadata);

    let daia_binary = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/daia");
    if !daia_binary.is_file() {
        return Err(format!(
        "DAIA release binary not found at {}. Build it first with: cargo build --release --manifest-path crates/cli/Cargo.toml",
        daia_binary.display()
    )
    .into());
    }

    let daia_tui_binary =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/daia-tui");
    if !daia_tui_binary.is_file() {
        return Err(format!(
            "DAIA terminal installer release binary not found at {}. Build it first with: cargo build --release -p tui",
            daia_tui_binary.display()
        )
        .into());
    }

    let model_import_binary =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/daia-model-import");
    if !model_import_binary.is_file() {
        return Err(format!(
            "DAIA model-import helper not found at {}. Build it first with: cargo build --release -p cli --bin daia-model-import",
            model_import_binary.display()
        )
        .into());
    }

    if !options.daia_payload_directory.is_dir() {
        return Err(format!(
            "DAIA payload directory not found at {}",
            options.daia_payload_directory.display()
        )
        .into());
    }

    let release_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release");

    let exporter_mode = match std::env::var("DAIA_BUILD_MODEL_EXPORTER") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => "disabled".to_owned(),
        Err(error) => return Err(error.into()),
    };

    let exporter_binaries =
        model_exporter_release_binaries(&release_directory, &exporter_mode)?;

    let context = BuildContext::new(
        options.rootfs.clone(),
        options.source_iso.clone(),
        options.work_directory.clone(),
        options.output_iso.clone(),
        asset_directory(),
        bootstrap,
    )
    .with_daia_binary(daia_binary)
    .with_daia_tui_binary(daia_tui_binary)
    .with_daia_model_import_binary(model_import_binary)
    .with_daia_payload_directory(options.daia_payload_directory.clone())
    .with_ollama_offline_approval(options.ollama_offline_approved);

    match exporter_binaries {
        None => Ok(context),
        Some((broker, worker)) => Ok(
            context
                .with_daia_model_export_broker_binary(broker)
                .with_daia_model_export_worker_binary(worker)
        ),
    }
}

fn print_plan(plan: &Plan) {
    println!("Capability : {}", plan.capability);
    println!("Provider   : {}", plan.provider);
    println!();
    println!("Plan:");

    for (index, step) in plan.steps.iter().enumerate() {
        println!("  {}. {}", index + 1, step);
    }
}

fn print_usage() {
    eprintln!("Usage:");
    eprintln!(
        "    daia iso-refresh stage <rootfs> <payload> <candidate-workspace> <candidate-iso>"
    );
    eprintln!(
        "    daia iso-refresh deploy <rootfs> <payload> <candidate-workspace> <candidate-iso> <cli-binary> <tui-binary> <model-import-helper> <firstboot-service>"
    );
    eprintln!(
        "    daia iso-refresh package <rootfs> <payload> <candidate-workspace> <candidate-iso> <source-iso>"
    );
    eprintln!("    daia query-package <rootfs> <package>");
    eprintln!("    daia verify-rootfs desktop <rootfs>");
    eprintln!("    daia install");
    eprintln!("    daia realize-models");
    eprintln!("    daia model discover");
    eprintln!("    daia model benchmark <model-name>");
    eprintln!("    daia model installed");
    eprintln!("    daia model installed --json");
    eprintln!("    daia model list-volumes");
    eprintln!("    daia model list-models <device>");
    eprintln!("    daia model import-volume <device> <filename> <model-name>");
    eprintln!("    daia model add");
    eprintln!("    daia model add <directory>");
    eprintln!("    daia model add-volume <device>");
    eprintln!("    daia <capability>");
    eprintln!("    daia plan <capability>");
    eprintln!(
        "    daia build-iso <capability> <rootfs> <source-iso> <work-directory> <output-iso> <daia-payload-directory>"
    );
    eprintln!();
    eprintln!("Examples:");
    eprintln!("    daia desktop");
    eprintln!("    daia plan desktop");
    eprintln!(
        "    daia build-iso desktop /rootfs source.iso /tmp/daia-work output.iso /tmp/daia-payload"
    );
    eprintln!("    daia plan-profile <profile>");
    eprintln!("    daia plan-profile desktop");
}
fn load_engine() -> Option<Engine> {
    match provider_registry::load() {
        Ok(registry) => Some(Engine::from_registry(registry)),
        Err(error) => {
            eprintln!("Error loading provider registry: {error}");
            None
        }
    }
}

fn parse_appliance_profile_selection(input: &str, item_count: usize) -> Result<usize, String> {
    input
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|selection| (1..=item_count).contains(selection))
        .ok_or_else(|| "Error: invalid appliance profile selection".to_owned())
}

fn load_wizard_appliance_profiles() -> Result<registry::ApplianceProfileRepository, String> {
    load_appliance_profiles().map_err(|error| format!("Error loading appliance profiles: {error}"))
}

fn format_appliance_profile(profile: &model::ApplianceProfile) -> String {
    let capabilities = profile
        .capabilities()
        .iter()
        .map(model::Capability::as_str)
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        "{} - {} [{}]",
        profile.name(),
        profile.description(),
        capabilities
    )
}

fn format_selected_appliance_profile(state: &WizardState) -> Result<String, String> {
    let profile_name = state
        .profile_name()
        .expect("profile should be selected before review");

    let repository = load_wizard_appliance_profiles()?;
    let profile = repository.profile(profile_name).ok_or_else(|| {
        format!("Error: selected appliance profile \"{profile_name}\" no longer exists")
    })?;

    Ok(format_appliance_profile(profile))
}

fn validate_appliance_profile(
    engine: &Engine,
    profile: &model::ApplianceProfile,
) -> Result<(), String> {
    engine
        .plan_profile(profile)
        .map(|_| ())
        .map_err(|error| format!("Error: selected appliance profile cannot be planned: {error}"))
}

fn select_appliance_profile(
    engine: &Engine,
    state: &mut WizardState,
    repository: &registry::ApplianceProfileRepository,
) -> Result<(), String> {
    if repository.profiles().is_empty() {
        return Err("No appliance profiles found.".to_owned());
    }

    println!("Appliance profiles:");

    for (index, profile) in repository.profiles().iter().enumerate() {
        println!("  {}. {}", index + 1, format_appliance_profile(profile));
    }

    print!(
        "Select appliance profile [1-{}]: ",
        repository.profiles().len()
    );

    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut input = String::new();

    io::stdin()
        .read_line(&mut input)
        .map_err(|error| format!("Error reading selection: {error}"))?;

    let selection = parse_appliance_profile_selection(&input, repository.profiles().len())?;
    let selected_profile = &repository.profiles()[selection - 1];

    validate_appliance_profile(engine, selected_profile)?;

    state.set_profile_name(selected_profile.name());

    println!(
        "Selected profile: {}",
        state
            .profile_name()
            .expect("validated profile selection should exist")
    );
    println!();

    Ok(())
}

fn configure_wizard_appliance_profile(
    engine: &Engine,
    state: &mut WizardState,
) -> Result<(), String> {
    let repository = load_wizard_appliance_profiles()?;

    select_appliance_profile(engine, state, &repository)
}

fn parse_content_repository_selection(input: &str, item_count: usize) -> Result<usize, String> {
    input
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|selection| (1..=item_count).contains(selection))
        .ok_or_else(|| "Error: invalid content repository selection".to_owned())
}

fn format_selected_content_repository(state: &WizardState) -> String {
    let selected_id = state
        .selected_content_repository()
        .expect("content repository should be selected before review");

    let repository = state
        .content_repositories()
        .iter()
        .find(|repository| repository.id() == selected_id)
        .expect("selected content repository should exist");

    format!("{} - {}", repository.id(), repository.description())
}

fn select_content_repository(state: &mut WizardState) -> Result<(), String> {
    let repositories = state.content_repositories();

    if repositories.is_empty() {
        return Err("No content repositories found.".to_owned());
    }

    println!();
    println!("Content repositories:");

    for (index, repository) in repositories.iter().enumerate() {
        println!(
            "  {}. {}  {}",
            index + 1,
            repository.id(),
            repository.description()
        );
    }

    print!("Select content repository [1-{}]: ", repositories.len());

    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut input = String::new();

    io::stdin()
        .read_line(&mut input)
        .map_err(|error| format!("Error reading selection: {error}"))?;

    let selection = parse_content_repository_selection(&input, repositories.len())?;
    let selected_id = repositories[selection - 1].id().clone();

    state.select_content_repository(selected_id);

    println!(
        "Selected content repository: {}",
        state
            .selected_content_repository()
            .expect("validated content repository selection should exist")
    );

    Ok(())
}

fn configure_wizard_content_repository(state: &mut WizardState) -> Result<(), String> {
    load_wizard_content_repositories(state)?;

    select_content_repository(state)
}

fn parse_external_content_selection(input: &str, item_count: usize) -> Result<Vec<usize>, String> {
    let selections: Vec<usize> = input
        .split_whitespace()
        .map(|value| {
            value
                .parse::<usize>()
                .ok()
                .filter(|selection| (1..=item_count).contains(selection))
                .ok_or_else(|| "Error: invalid external content selection".to_owned())
        })
        .collect::<Result<_, _>>()?;

    let mut unique_selections = selections.clone();
    unique_selections.sort_unstable();
    unique_selections.dedup();

    if unique_selections.len() != selections.len() {
        return Err("Error: duplicate external content selection".to_owned());
    }

    Ok(selections)
}

fn format_external_content_item(
    engine: &Engine,
    item: &model::ExternalContentItem,
) -> Result<String, String> {
    let model = engine.inspect_external_model(item).map_err(|error| {
        format!(
            "Error inspecting external content {}: {error}",
            item.path().display()
        )
    })?;

    match model {
        Some(metadata) => {
            let engine = match engine.inference_engine_supports_architecture(
                metadata.architecture(),
                &InferenceEngineId::llama_cpp(),
            ) {
                InferenceEngineArchitectureSupport::Supported => " engine=llama.cpp",
                InferenceEngineArchitectureSupport::Unknown => "",
            };

            match metadata.name() {
                Some(name) => Ok(format!(
                    "{}  {}  model name={} architecture={}{}",
                    item.id(),
                    item.path().display(),
                    name,
                    metadata.architecture(),
                    engine
                )),
                None => Ok(format!(
                    "{}  {}  model architecture={}{}",
                    item.id(),
                    item.path().display(),
                    metadata.architecture(),
                    engine
                )),
            }
        }
        None => Ok(format!("{}  {}", item.id(), item.path().display())),
    }
}

fn prompt_model_realization_id(
    item: &model::ExternalContentItem,
    metadata: &inspector::GgufMetadata,
) -> Result<model::ModelRealizationId, String> {
    println!();
    println!("Selected GGUF model: {}", item.path().display());

    if let Some(name) = metadata.name() {
        println!("Model metadata name: {name}");
    }

    print!("DAIA model name: ");
    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|error| format!("Error reading model name: {error}"))?;

    let name = input.trim();

    if name.is_empty() {
        return Err("Error: DAIA model name cannot be empty".to_owned());
    }

    Ok(model::ModelRealizationId::new(name))
}

fn select_external_content(engine: &Engine, state: &mut WizardState) -> Result<(), String> {
    let items = state.external_content_items();

    if items.is_empty() {
        println!("No external content discovered.");
        return Ok(());
    }

    println!();
    println!("External content:");

    for (index, item) in items.iter().enumerate() {
        println!(
            "  {}. {}",
            index + 1,
            format_external_content_item(engine, item)?
        );
    }

    print!(
        "Select external content [1-{}, space-separated; Enter for none]: ",
        items.len()
    );
    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut input = String::new();

    io::stdin()
        .read_line(&mut input)
        .map_err(|error| format!("Error reading selection: {error}"))?;

    let selections = parse_external_content_selection(&input, items.len())?;

    let selected_items = selections
        .into_iter()
        .map(|selection| items[selection - 1].clone())
        .collect::<Vec<_>>();

    let selected_ids = selected_items
        .iter()
        .map(|item| item.id().clone())
        .collect::<Vec<_>>();

    state.select_external_content(selected_ids);

    let mut realization_intents = Vec::new();

    for item in &selected_items {
        if let Some(metadata) = engine
            .inspect_external_model(item)
            .map_err(|error| format!("Error inspecting external model: {error}"))?
        {
            let realization_id = prompt_model_realization_id(item, &metadata)?;

            realization_intents.push(model::ModelRealizationIntent::new(
                realization_id,
                InferenceEngineId::ollama(),
                item.id().clone(),
            ));
        }
    }

    state.set_model_realization_intents(realization_intents);

    println!(
        "Selected external content: {}",
        state
            .selected_external_content()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

fn discover_external_content<I>(
    engine: &Engine,
    state: &mut WizardState,
    inspector: &I,
) -> Result<(), String>
where
    I: ContentInspector,
{
    let selected_repository_id = state
        .selected_content_repository()
        .expect("content repository should be selected");

    let repository = state
        .content_repositories()
        .iter()
        .find(|repository| repository.id() == selected_repository_id)
        .expect("selected content repository should exist");

    let items = engine
        .repository_content_items(repository, inspector)
        .map_err(|error| format!("Error discovering repository content: {error}"))?;

    state.set_external_content_items(items);

    Ok(())
}

fn configure_wizard_external_content<I>(
    engine: &Engine,
    state: &mut WizardState,
    inspector: &I,
) -> Result<(), String>
where
    I: ContentInspector,
{
    discover_external_content(engine, state, inspector)?;

    select_external_content(engine, state)
}
fn format_storage_size(size_bytes: Option<u64>) -> String {
    match size_bytes {
        Some(size_bytes) => {
            let gib = size_bytes as f64 / 1024.0 / 1024.0 / 1024.0;
            format!("{gib:.1} GiB")
        }
        None => "unknown size".to_owned(),
    }
}

fn format_selected_storage(storage: &model::DiscoveredStorage) -> String {
    format!(
        "{}  {}  {}  {}",
        storage.kind(),
        format_storage_size(storage.size_bytes()),
        storage.id(),
        storage.device_path().display()
    )
}

fn parse_storage_selection(input: &str, item_count: usize) -> Result<usize, String> {
    input
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|selection| (1..=item_count).contains(selection))
        .ok_or_else(|| "Error: invalid storage selection".to_owned())
}

fn select_storage(state: &mut WizardState) -> Result<(), String> {
    let selectable = state.selectable_storage().collect::<Vec<_>>();

    println!("Storage devices:");

    if selectable.is_empty() {
        return Err("No selectable storage devices found.".to_owned());
    }
    for (index, storage) in selectable.iter().enumerate() {
        println!(
            "  {}. {}  {}  {}  {}",
            index + 1,
            storage.kind(),
            format_storage_size(storage.size_bytes()),
            storage.id(),
            storage.device_path().display()
        );
    }

    print!("Select storage target [1-{}]: ", selectable.len());

    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut input = String::new();

    io::stdin()
        .read_line(&mut input)
        .map_err(|error| format!("Error reading selection: {error}"))?;

    let selection = parse_storage_selection(&input, selectable.len())?;

    let selected_id = selectable[selection - 1].id().clone();

    state.select_storage(selected_id);

    println!(
        "Selected storage: {}",
        state
            .selected_storage()
            .expect("validated storage selection should exist")
    );

    Ok(())
}

fn configure_wizard_storage<I>(
    engine: &Engine,
    state: &mut WizardState,
    inspector: &I,
) -> Result<(), String>
where
    I: StorageInspector,
{
    discover_wizard_storage_with(engine, state, inspector)?;

    select_storage(state)
}

fn configure_wizard_user(state: &mut WizardState) -> Result<(), String> {
    println!("Human administrator:");
    println!();

    print!("Username: ");
    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut username = String::new();

    io::stdin()
        .read_line(&mut username)
        .map_err(|error| format!("Error reading username: {error}"))?;

    let username = username.trim();

    if username.is_empty() {
        return Err("Error: administrator username cannot be empty".to_owned());
    }

    print!("Display name: ");
    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut display_name = String::new();

    io::stdin()
        .read_line(&mut display_name)
        .map_err(|error| format!("Error reading display name: {error}"))?;

    let display_name = display_name.trim();

    if display_name.is_empty() {
        return Err("Error: administrator display name cannot be empty".to_owned());
    }

    state.set_user_configuration(UserConfiguration::new(username, display_name));

    println!("Configured administrator: {} ({})", username, display_name);
    println!();

    Ok(())
}

fn configure_wizard_state(engine: &Engine, state: &mut WizardState) -> Result<(), String> {
    configure_wizard_appliance_profile(engine, state)?;
    configure_wizard_content_repository(state)?;

    let content_inspector = LocalFilesystemContentInspector::new();

    configure_wizard_external_content(engine, state, &content_inspector)
}

#[derive(Debug, PartialEq, Eq)]
struct WizardGpu {
    identifier: String,
    vendor_id: String,
    device_id: String,
}

impl WizardGpu {
    fn is_nvidia(&self) -> bool {
        facts::GpuFacts::new(&self.identifier, &self.vendor_id, &self.device_id).is_nvidia()
    }
}

use engine::GpuDriverDecision;

fn gpu_driver_decision(gpus: &[WizardGpu]) -> GpuDriverDecision {
    let discovered: Vec<_> = gpus
        .iter()
        .map(|gpu| facts::GpuFacts::new(&gpu.identifier, &gpu.vendor_id, &gpu.device_id))
        .collect();

    engine::gpu_driver_decision(&discovered)
}

/// NVIDIA PCI ID databases used for driver-family evaluation.
///
/// These are read-only inputs. Their presence does not establish
/// package availability or driver installability.
#[derive(Debug)]
struct NvidiaPciIdDatabases {
    standard: String,
    tesla_535: String,
    legacy: String,
}

fn load_nvidia_pci_id_databases(
    standard_path: &std::path::Path,
    tesla_535_path: &std::path::Path,
    legacy_path: &std::path::Path,
) -> Result<NvidiaPciIdDatabases, String> {
    fn read_database(path: &std::path::Path) -> Result<String, String> {
        let contents = std::fs::read_to_string(path).map_err(|error| {
            format!(
                "Error reading NVIDIA PCI ID database {}: {error}",
                path.display()
            )
        })?;

        let mut entries = 0usize;

        for (index, line) in contents.lines().enumerate() {
            let entry = line.trim();

            if entry.is_empty() {
                continue;
            }

            if entry.len() != 8
                || !entry.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !entry[..4].eq_ignore_ascii_case("10DE")
            {
                return Err(format!(
                    "Invalid NVIDIA PCI ID database entry at {}:{}",
                    path.display(),
                    index + 1
                ));
            }

            entries += 1;
        }

        if entries == 0 {
            return Err(format!(
                "NVIDIA PCI ID database is empty: {}",
                path.display()
            ));
        }

        Ok(contents)
    }

    Ok(NvidiaPciIdDatabases {
        standard: read_database(standard_path)?,
        tesla_535: read_database(tesla_535_path)?,
        legacy: read_database(legacy_path)?,
    })
}

/// Evaluates a discovered GPU against validated Debian NVIDIA databases.
///
/// This only identifies a driver family. It does not authorize installation.
fn evaluate_wizard_gpu_compatibility(
    gpu: &WizardGpu,
    databases: &NvidiaPciIdDatabases,
) -> engine::NvidiaDriverCompatibility {
    let discovered = facts::GpuFacts::new(&gpu.identifier, &gpu.vendor_id, &gpu.device_id);

    engine::evaluate_nvidia_driver_compatibility(
        &discovered,
        &databases.standard,
        &databases.tesla_535,
        &databases.legacy,
    )
}

/// Compatibility result for one discovered GPU.
///
/// A classification does not authorize driver installation.
#[derive(Debug, PartialEq, Eq)]
struct WizardGpuCompatibility {
    identifier: String,
    compatibility: engine::NvidiaDriverCompatibility,
}

/// Evaluates every discovered GPU without changing their order.
///
/// Non-NVIDIA GPUs retain an Unknown compatibility classification.
fn evaluate_wizard_gpus(
    gpus: &[WizardGpu],
    databases: &NvidiaPciIdDatabases,
) -> Vec<WizardGpuCompatibility> {
    gpus.iter()
        .map(|gpu| WizardGpuCompatibility {
            identifier: gpu.identifier.clone(),
            compatibility: evaluate_wizard_gpu_compatibility(gpu, databases),
        })
        .collect()
}

/// Converts wizard GPU classifications into engine-owned records.
///
/// Preserves GPU identifiers, classifications, and discovery order.
/// Classification does not authorize driver installation.
fn wizard_gpu_compatibility_records(
    evaluations: &[WizardGpuCompatibility],
) -> Vec<engine::GpuCompatibilityRecord> {
    evaluations
        .iter()
        .map(|evaluation| {
            engine::GpuCompatibilityRecord::new(&evaluation.identifier, evaluation.compatibility)
        })
        .collect()
}

/// Loads validated NVIDIA PCI ID databases and classifies discovered GPUs.
///
/// Database errors remain errors rather than becoming Unknown classifications
/// or empty records. Driver-family classification does not authorize installation.
fn classify_wizard_gpu_records(
    gpus: &[WizardGpu],
    standard_path: &std::path::Path,
    tesla_535_path: &std::path::Path,
    legacy_path: &std::path::Path,
) -> Result<Vec<engine::GpuCompatibilityRecord>, String> {
    let databases = load_nvidia_pci_id_databases(standard_path, tesla_535_path, legacy_path)?;

    let evaluations = evaluate_wizard_gpus(gpus, &databases);

    Ok(wizard_gpu_compatibility_records(&evaluations))
}

/// Classifies discovered GPUs only when NVIDIA hardware is present.
///
/// Non-NVIDIA systems do not depend on NVIDIA PCI ID database files.
/// NVIDIA database failures remain explicit errors, not Unknown results.
/// Classification does not authorize driver installation.
fn classify_wizard_gpu_records_if_nvidia(
    gpus: &[WizardGpu],
    standard_path: &std::path::Path,
    tesla_535_path: &std::path::Path,
    legacy_path: &std::path::Path,
) -> Result<Vec<engine::GpuCompatibilityRecord>, String> {
    if !gpus.iter().any(WizardGpu::is_nvidia) {
        return Ok(Vec::new());
    }

    classify_wizard_gpu_records(gpus, standard_path, tesla_535_path, legacy_path)
}

/// Classifies discovered GPUs using Debian's installed NVIDIA PCI ID databases.
///
/// Advisory metadata only; this does not select or install GPU drivers.
fn classify_installer_gpu_records(
    gpus: &[WizardGpu],
) -> Result<Vec<engine::GpuCompatibilityRecord>, String> {
    let directory = std::path::Path::new("/usr/share/nvidia");

    classify_wizard_gpu_records_if_nvidia(
        gpus,
        &directory.join("nvidia.ids"),
        &directory.join("nvidia-tesla-535.ids"),
        &directory.join("nvidia-legacy-390xx.ids"),
    )
}

#[cfg(test)]
mod wizard_nvidia_only_classification_tests {
    use super::*;
    use std::fs;

    fn gpu(vendor: &str, device: &str) -> WizardGpu {
        WizardGpu {
            identifier: "0000:01:00.0".to_owned(),
            vendor_id: format!("0x{vendor}"),
            device_id: format!("0x{device}"),
        }
    }

    fn databases(
        directory: &std::path::Path,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let standard = directory.join("standard.ids");
        let tesla = directory.join("tesla.ids");
        let legacy = directory.join("legacy.ids");

        fs::write(&standard, "10DE1340\n").unwrap();
        fs::write(&tesla, "10DE0FC0\n").unwrap();
        fs::write(&legacy, "10DE06C0\n").unwrap();

        (standard, tesla, legacy)
    }

    #[test]
    fn empty_gpu_list_does_not_require_databases() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.ids");

        let records =
            classify_wizard_gpu_records_if_nvidia(&[], &missing, &missing, &missing).unwrap();

        assert!(records.is_empty());
    }

    #[test]
    fn intel_only_gpu_does_not_require_databases() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.ids");

        let records = classify_wizard_gpu_records_if_nvidia(
            &[gpu("8086", "1234")],
            &missing,
            &missing,
            &missing,
        )
        .unwrap();

        assert!(records.is_empty());
    }

    #[test]
    fn nvidia_gpu_uses_validated_database() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        let records = classify_wizard_gpu_records_if_nvidia(
            &[gpu("10de", "1340")],
            &standard,
            &tesla,
            &legacy,
        )
        .unwrap();

        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].compatibility(),
            engine::NvidiaDriverCompatibility::StandardDriver
        );
    }

    #[test]
    fn nvidia_gpu_rejects_missing_database() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        fs::remove_file(&tesla).unwrap();

        let result = classify_wizard_gpu_records_if_nvidia(
            &[gpu("10de", "1340")],
            &standard,
            &tesla,
            &legacy,
        );

        assert!(result.is_err());
    }
}

#[cfg(test)]
mod wizard_gpu_classification_boundary_tests {
    use super::{WizardGpu, classify_wizard_gpu_records};
    use engine::NvidiaDriverCompatibility;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn databases(directory: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let standard = directory.join("nvidia.ids");
        let tesla = directory.join("nvidia-tesla-535.ids");
        let legacy = directory.join("nvidia-legacy-390xx.ids");

        fs::write(&standard, "10DE1340\n").unwrap();
        fs::write(&tesla, "10DE0FC0\n").unwrap();
        fs::write(&legacy, "10DE06C0\n").unwrap();

        (standard, tesla, legacy)
    }

    fn gpu(identifier: &str, vendor: &str, device: &str) -> WizardGpu {
        WizardGpu {
            identifier: identifier.to_owned(),
            vendor_id: format!("0x{vendor}"),
            device_id: format!("0x{device}"),
        }
    }

    #[test]
    fn classifies_supported_nvidia_driver_family() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        let records = classify_wizard_gpu_records(
            &[gpu("0000:01:00.0", "10de", "1340")],
            &standard,
            &tesla,
            &legacy,
        )
        .unwrap();

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].identifier(), "0000:01:00.0");
        assert_eq!(
            records[0].compatibility(),
            NvidiaDriverCompatibility::StandardDriver
        );
    }

    #[test]
    fn preserves_mixed_gpu_order_and_driver_families() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        let gpus = [
            gpu("0000:00:02.0", "8086", "1234"),
            gpu("0000:01:00.0", "10de", "0fc0"),
            gpu("0000:02:00.0", "10de", "06c0"),
            gpu("0000:03:00.0", "10de", "ffff"),
        ];

        let records = classify_wizard_gpu_records(&gpus, &standard, &tesla, &legacy).unwrap();

        assert_eq!(records.len(), 4);

        let expected = [
            NvidiaDriverCompatibility::Unknown,
            NvidiaDriverCompatibility::Tesla535Driver,
            NvidiaDriverCompatibility::UnsupportedLegacy,
            NvidiaDriverCompatibility::Unknown,
        ];

        for ((record, discovered), compatibility) in records.iter().zip(&gpus).zip(expected) {
            assert_eq!(record.identifier(), discovered.identifier);
            assert_eq!(record.compatibility(), compatibility);
        }
    }

    #[test]
    fn missing_database_returns_error_instead_of_records() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        fs::remove_file(&tesla).unwrap();

        let result = classify_wizard_gpu_records(
            &[gpu("0000:01:00.0", "10de", "1340")],
            &standard,
            &tesla,
            &legacy,
        );

        let error = result.unwrap_err();
        assert!(error.contains("Error reading NVIDIA PCI ID database"));
        assert!(error.contains("nvidia-tesla-535.ids"));
    }

    #[test]
    fn malformed_database_returns_error_instead_of_unknown() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        fs::write(&legacy, "INVALID\n").unwrap();

        let result = classify_wizard_gpu_records(
            &[gpu("0000:01:00.0", "10de", "1340")],
            &standard,
            &tesla,
            &legacy,
        );

        let error = result.unwrap_err();
        assert!(error.contains("Invalid NVIDIA PCI ID database entry"));
        assert!(error.contains("nvidia-legacy-390xx.ids"));
    }

    #[test]
    fn empty_gpu_list_still_validates_databases() {
        let directory = tempfile::tempdir().unwrap();
        let (standard, tesla, legacy) = databases(directory.path());

        assert!(
            classify_wizard_gpu_records(&[], &standard, &tesla, &legacy)
                .unwrap()
                .is_empty()
        );

        fs::remove_file(&standard).unwrap();

        assert!(classify_wizard_gpu_records(&[], &standard, &tesla, &legacy).is_err());
    }
}

#[cfg(test)]
mod wizard_gpu_record_conversion_tests {
    use super::{WizardGpuCompatibility, wizard_gpu_compatibility_records};
    use engine::NvidiaDriverCompatibility;

    fn evaluation(
        identifier: &str,
        compatibility: NvidiaDriverCompatibility,
    ) -> WizardGpuCompatibility {
        WizardGpuCompatibility {
            identifier: identifier.to_owned(),
            compatibility,
        }
    }

    #[test]
    fn empty_evaluations_produce_empty_records() {
        assert!(wizard_gpu_compatibility_records(&[]).is_empty());
    }

    #[test]
    fn preserves_distinct_nvidia_driver_families() {
        let evaluations = vec![
            evaluation("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver),
            evaluation("0000:02:00.0", NvidiaDriverCompatibility::Tesla535Driver),
            evaluation("0000:03:00.0", NvidiaDriverCompatibility::UnsupportedLegacy),
        ];

        let records = wizard_gpu_compatibility_records(&evaluations);

        assert_eq!(records.len(), 3);

        for (record, expected) in records.iter().zip(&evaluations) {
            assert_eq!(record.identifier(), expected.identifier);
            assert_eq!(record.compatibility(), expected.compatibility);
        }
    }

    #[test]
    fn preserves_mixed_gpu_order_identifiers_and_unknown_classification() {
        let evaluations = vec![
            evaluation("0000:00:02.0", NvidiaDriverCompatibility::Unknown),
            evaluation("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver),
            evaluation("0000:02:00.0", NvidiaDriverCompatibility::Unknown),
        ];

        let records = wizard_gpu_compatibility_records(&evaluations);

        assert_eq!(records.len(), evaluations.len());

        for (record, expected) in records.iter().zip(&evaluations) {
            assert_eq!(record.identifier(), expected.identifier);
            assert_eq!(record.compatibility(), expected.compatibility);
        }
    }
}

#[derive(Debug)]
struct WizardHardware {
    logical_processor_count: usize,
    memory_bytes: u64,
    gpus: Vec<WizardGpu>,
}

fn discover_wizard_hardware(engine: &Engine) -> Result<WizardHardware, String> {
    engine
        .discover_hardware()
        .map(|hardware| WizardHardware {
            logical_processor_count: hardware.cpu().logical_processor_count(),
            memory_bytes: hardware.memory().total_bytes(),
            gpus: hardware
                .gpus()
                .iter()
                .map(|gpu| WizardGpu {
                    identifier: gpu.identifier().to_owned(),
                    vendor_id: gpu.vendor_id().to_owned(),
                    device_id: gpu.device_id().to_owned(),
                })
                .collect(),
        })
        .map_err(|error| format!("Error discovering system hardware: {error}"))
}

fn format_memory_capacity(total_bytes: u64) -> String {
    const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    format!("{:.1} GiB", total_bytes as f64 / BYTES_PER_GIB)
}

fn review_wizard_state(
    engine: &Engine,
    state: &WizardState,
    logical_processor_count: usize,
    memory_bytes: u64,
) -> Result<(), String> {
    println!();
    println!("Review:");
    println!(
        "  Profile            : {}",
        format_selected_appliance_profile(state)?
    );
    println!(
        "  Content repository : {}",
        format_selected_content_repository(state)
    );

    let user = state
        .user_configuration()
        .expect("user should be configured before review");

    println!(
        "  Administrator      : {} ({})",
        user.username(),
        user.display_name()
    );

    if state.selected_external_content().is_empty() {
        println!("  External content   : none");
    } else {
        println!("  External content   :");
        for item_id in state.selected_external_content() {
            let item = state
                .external_content_items()
                .iter()
                .find(|item| item.id() == item_id)
                .expect("selected external content should exist");

            println!("    {}", format_external_content_item(engine, item)?);
        }
    }

    println!("  System CPU         : {logical_processor_count} logical processors");
    println!(
        "  System memory      : {}",
        format_memory_capacity(memory_bytes)
    );
    println!(
        "  Storage            : {}",
        format_selected_storage(
            state
                .selected_storage_device()
                .expect("storage should be selected before review"),
        )
    );

    Ok(())
}
fn parse_wizard_confirmation(input: &str) -> bool {
    matches!(input.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn confirm_wizard_state(prompt: &str) -> Result<bool, String> {
    print!("{prompt}");

    io::stdout()
        .flush()
        .map_err(|error| format!("Error writing prompt: {error}"))?;

    let mut input = String::new();

    io::stdin()
        .read_line(&mut input)
        .map_err(|error| format!("Error reading confirmation: {error}"))?;

    Ok(parse_wizard_confirmation(&input))
}

fn prompt_root_password() -> Result<String, String> {
    let password = rpassword::prompt_password("Root password: ")
        .map_err(|error| format!("Error reading root password: {error}"))?;

    if password.is_empty() {
        return Err("Error: root password cannot be empty".to_owned());
    }

    let confirmation = rpassword::prompt_password("Confirm root password: ")
        .map_err(|error| format!("Error reading root password confirmation: {error}"))?;

    if password != confirmation {
        return Err("Error: root passwords do not match".to_owned());
    }

    Ok(password)
}

fn prompt_administrator_password() -> Result<String, String> {
    let password = rpassword::prompt_password("Administrator password: ")
        .map_err(|error| format!("Error reading administrator password: {error}"))?;

    if password.is_empty() {
        return Err("Error: administrator password cannot be empty".to_owned());
    }

    let confirmation = rpassword::prompt_password("Confirm administrator password: ")
        .map_err(|error| format!("Error reading administrator password confirmation: {error}"))?;

    if password != confirmation {
        return Err("Error: administrator passwords do not match".to_owned());
    }

    Ok(password)
}

fn prepare_wizard_appliance(
    engine: &Engine,
    config: &model::ApplianceConfiguration,
    gpu_decision: GpuDriverDecision,
    gpu_records: Vec<engine::GpuCompatibilityRecord>,
) -> Result<engine::PreparedApplianceInstallation, String> {
    let repositories = ContentRepositoryRepository::load_directory(&content_repository_directory())
        .map_err(|error| format!("Error loading content repositories: {error}"))?;

    let content_repository = repositories
        .repository(config.content_repository_id())
        .ok_or_else(|| {
            format!(
                "Error: selected content repository \"{}\" no longer exists",
                config.content_repository_id()
            )
        })?;

    let profiles = appliance_profile_repository::load()
        .map_err(|error| format!("Error loading appliance profiles: {error}"))?;

    let profile = profiles.profile(config.profile_name()).ok_or_else(|| {
        format!(
            "Error: selected appliance profile \"{}\" no longer exists",
            config.profile_name()
        )
    })?;

    let storage = engine
        .discover_storage(&LinuxStorageInspector::new())
        .map_err(|error| format!("Error discovering storage: {error}"))?;

    engine
        .prepare_appliance_configuration(
            config,
            profile,
            content_repository,
            &LocalFilesystemContentInspector::new(),
            &storage,
            model::ContentImportDestination::new("/var/lib/daia/content"),
        )
        .map(|prepared| {
            prepared
                .with_gpu_driver_decision(gpu_decision)
                .with_gpu_compatibility_records(gpu_records)
        })
}

fn installation_operation_name(operation: &InstallationOperation) -> String {
    match operation {
        InstallationOperation::PrepareDisk { storage_id, .. } => {
            format!("Prepare disk {storage_id}")
        }

        InstallationOperation::PartitionDisk { device_path, .. } => {
            format!("Partition disk {}", device_path.display())
        }

        InstallationOperation::CreateFilesystems { partitions, .. } => {
            format!("Create filesystems for {} partitions", partitions.len())
        }

        InstallationOperation::MountFilesystems { mounts, .. } => {
            format!("Mount {} filesystems", mounts.len())
        }

        InstallationOperation::InstallSystemImage { root, image } => {
            format!(
                "Install system image {} at {}",
                image.display(),
                root.display()
            )
        }
        InstallationOperation::NormalizeInstalledSystem { root } => {
            format!("Normalize installed system at {}", root.display())
        }

        InstallationOperation::CreateAdministrator { user, .. } => {
            format!(
                "Create administrator account {} ({})",
                user.username(),
                user.display_name()
            )
        }

        InstallationOperation::ConfigureFstab { .. } => "Configure filesystem table".to_owned(),

        InstallationOperation::ConfigureApplianceIdentity { identity, .. } => {
            format!("Configure appliance identity: {}", identity.fqdn())
        }

        InstallationOperation::ConfigureLocalization { localization, .. } => {
            format!(
                "Configure localization: {} ({})",
                localization.locale(),
                localization.keyboard_layout()
            )
        }

        InstallationOperation::PrepareTargetRuntime { root, .. } => {
            format!("Prepare target runtime at {}", root.display())
        }

        InstallationOperation::InstallBootloader { root, .. } => {
            format!("Install bootloader in {}", root.display())
        }

        InstallationOperation::CleanupTargetRuntime { root } => {
            format!("Clean up target runtime at {}", root.display())
        }

        InstallationOperation::UnmountFilesystems { mounts } => {
            format!("Unmount {} installation filesystems", mounts.len())
        }
        InstallationOperation::ImportContent { .. } => "Import content".to_string(),

        InstallationOperation::PersistApplianceState { root, .. } => {
            format!("Persist appliance state in {}", root.display())
        }

        InstallationOperation::DeployRuntime { root } => {
            format!("Deploy DAIA runtime to {}", root.display())
        }

        InstallationOperation::EnableFirstBoot { root } => {
            format!("Enable DAIA first boot in {}", root.display())
        }
    }
}

fn print_content_import_operations(executor: &DryRunContentImportOperationExecutor) {
    if executor.executed_operations().is_empty() {
        return;
    }

    println!();
    println!("Planned content import operations:");

    for (index, operation) in executor.executed_operations().iter().enumerate() {
        match operation {
            engine::ContentImportOperation::ImportItem { item, destination } => {
                println!(
                    "  {}. Import {} to {}",
                    index + 1,
                    item.path().display(),
                    destination.path()
                );
            }
        }
    }
}
fn print_installation_plan(plan: &engine::InstallationPlan) {
    println!();
    println!("Planned installation operations:");

    for (index, operation) in plan.operations().iter().enumerate() {
        println!(
            "  {}. {}",
            index + 1,
            installation_operation_name(operation)
        );
    }
}

fn print_installation_operations(executor: &DryRunInstallationExecutor) {
    let Some(plan) = executor.plan() else {
        return;
    };

    print_installation_plan(plan);
}
fn execute_wizard_dry_run(
    engine: &Engine,
    prepared_installation: &engine::PreparedInstallation,
    prepared_content_import: &engine::PreparedContentImport,
) {
    let mut content_import_executor = DryRunContentImportOperationExecutor::default();

    if let Err(error) = prepared_content_import.execute(&mut content_import_executor) {
        match error {}
    }

    let mut installation_executor = DryRunInstallationExecutor::default();

    if let Err(error) =
        engine.execute_installation(prepared_installation, &mut installation_executor)
    {
        match error {}
    }

    if let Some(summary) = installation_executor.summary() {
        println!("{summary}");
    }

    print_content_import_operations(&content_import_executor);
    print_installation_operations(&installation_executor);
}

fn load_wizard_content_repository_definitions() -> Result<Vec<model::ContentRepository>, String> {
    load_content_repositories()
        .map_err(|error| format!("Error loading content repositories: {error}"))
}

fn load_wizard_content_repositories(state: &mut WizardState) -> Result<(), String> {
    state.set_content_repositories(load_wizard_content_repository_definitions()?);
    Ok(())
}

fn discover_wizard_storage_with<I>(
    engine: &Engine,
    state: &mut WizardState,
    inspector: &I,
) -> Result<(), String>
where
    I: StorageInspector,
{
    let storage = engine
        .discover_storage(inspector)
        .map_err(|error| format!("Error discovering storage: {error}"))?;

    state.set_discovered_storage(storage);

    Ok(())
}

fn load_package_repository() -> Result<PackageRepository, String> {
    PackageRepository::from_directory(package_manifest_directory())
        .map_err(|error| format!("Error loading package repository: {error}"))
}

fn execute_system_installation(
    engine: &Engine,
    prepared: &engine::PreparedApplianceInstallation,
    root_password: String,
    administrator_password: String,
) -> Result<(), String> {
    let mut executor =
        SystemInstallationOperationExecutor::new(root_password, administrator_password);

    engine
        .execute_appliance_installation(prepared, &mut executor)
        .map_err(|error| format!("Installation failed: {error}"))
}

fn execute_confirmed_installation(
    engine: &Engine,
    prepared: &engine::PreparedApplianceInstallation,
    root_password: String,
    administrator_password: String,
) -> Result<(), String> {
    println!();
    println!("Starting installation...");

    execute_system_installation(engine, prepared, root_password, administrator_password)?;

    println!("Installation complete.");

    Ok(())
}

fn run_install() -> ExitCode {
    let Some(engine) = load_engine() else {
        return ExitCode::FAILURE;
    };

    let mut state = WizardState::new();

    println!("DAIA Installer");
    println!();

    if let Err(error) = configure_wizard_state(&engine, &mut state) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let root_password = match prompt_root_password() {
        Ok(password) => password,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = configure_wizard_user(&mut state) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let administrator_password = match prompt_administrator_password() {
        Ok(password) => password,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let storage_inspector = LinuxStorageInspector::new();

    if let Err(error) = configure_wizard_storage(&engine, &mut state, &storage_inspector) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let hardware = match discover_wizard_hardware(&engine) {
        Ok(hardware) => hardware,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = review_wizard_state(
        &engine,
        &state,
        hardware.logical_processor_count,
        hardware.memory_bytes,
    ) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let Some(config) = state.into_config() else {
        eprintln!("Error: installer configuration is incomplete");
        return ExitCode::FAILURE;
    };

    let appliance_configuration = config.appliance_configuration();

    let gpu_records = match classify_installer_gpu_records(&hardware.gpus) {
        Ok(records) => records,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let prepared = match prepare_wizard_appliance(
        &engine,
        &appliance_configuration,
        gpu_driver_decision(&hardware.gpus),
        gpu_records,
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let selected_storage = format_selected_storage(prepared.installation().storage());
    let firmware = engine::detect_installation_firmware_mode();
    let installation_plan = prepared.installation_plan_for_firmware(firmware);

    print_installation_plan(&installation_plan);

    if let Err(error) = load_package_repository() {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    if let Err(error) = engine::validate_installation_commands() {
        eprintln!("Error validating installation commands: {error}");
        return ExitCode::FAILURE;
    }

    println!();
    println!("WARNING: The selected target disk will be erased:");
    println!("  {selected_storage}");

    match confirm_wizard_state("Erase this disk and start installation? [y/N]: ") {
        Ok(true) => {
            match execute_confirmed_installation(
                &engine,
                &prepared,
                root_password,
                administrator_password,
            ) {
                Ok(_) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            }
        }
        Ok(false) => {
            println!("Installation cancelled.");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
fn execute_confirmed_wizard(
    engine: &Engine,
    state: WizardState,
    gpus: &[WizardGpu],
) -> Result<(), String> {
    let Some(config) = state.into_config() else {
        return Err("Error: wizard configuration is incomplete".to_owned());
    };

    let appliance_configuration = config.appliance_configuration();

    let gpu_records = classify_installer_gpu_records(gpus)?;

    let prepared = prepare_wizard_appliance(
        engine,
        &appliance_configuration,
        gpu_driver_decision(gpus),
        gpu_records,
    )?;

    println!("Configuration confirmed.");
    println!();

    execute_wizard_dry_run(engine, prepared.installation(), prepared.content());

    Ok(())
}

fn run_wizard() -> ExitCode {
    let Some(engine) = load_engine() else {
        return ExitCode::FAILURE;
    };

    let mut state = WizardState::new();

    println!("DAIA Wizard");
    println!();

    if let Err(error) = configure_wizard_state(&engine, &mut state) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    if let Err(error) = configure_wizard_user(&mut state) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let storage_inspector = LinuxStorageInspector::new();

    if let Err(error) = configure_wizard_storage(&engine, &mut state, &storage_inspector) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    let hardware = match discover_wizard_hardware(&engine) {
        Ok(hardware) => hardware,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = review_wizard_state(
        &engine,
        &state,
        hardware.logical_processor_count,
        hardware.memory_bytes,
    ) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }

    match confirm_wizard_state("Continue with this configuration? [y/N]: ") {
        Ok(true) => match execute_confirmed_wizard(&engine, state, &hardware.gpus) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },

        Ok(false) => {
            println!("Configuration cancelled.");
            ExitCode::SUCCESS
        }

        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{
        BuildOptions, InstallationOperation, apply_post_install_model_add_with,
        installation_operation_name, run,
    };
    use std::path::PathBuf;
    use std::process::ExitCode;

    #[test]
    fn loads_persisted_model_realizations_and_hands_them_to_executor() {
        #[derive(Default)]
        struct RecordingModelRealizationExecutor {
            realizations: Vec<(String, String, PathBuf)>,
        }

        impl engine::ModelRealizationExecutor for RecordingModelRealizationExecutor {
            type Error = std::io::Error;

            fn execute(
                &mut self,
                realization: &model::ModelRealization,
            ) -> Result<(), Self::Error> {
                self.realizations.push((
                    realization.id().as_str().to_owned(),
                    realization.engine().as_str().to_owned(),
                    realization.content().path().to_path_buf(),
                ));
                Ok(())
            }
        }

        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let mut appliance_state = state::ApplianceState::new("desktop");
        appliance_state.record_model_realization(model::ModelRealization::new(
            model::ModelRealizationId::new("test-model"),
            model::InferenceEngineId::ollama(),
            model::ImportedContentItem::new(
                model::ExternalContentItemId::new("source-model"),
                "/var/lib/daia/content/model.gguf",
            ),
        ));

        appliance_state
            .write_to_root(temporary_directory.path())
            .expect("appliance state should be written");

        let mut executor = RecordingModelRealizationExecutor::default();

        assert_eq!(
            super::run_realize_models_from_root_with(temporary_directory.path(), &mut executor,),
            ExitCode::SUCCESS
        );

        assert_eq!(
            executor.realizations,
            vec![(
                "test-model".to_owned(),
                "ollama".to_owned(),
                PathBuf::from("/var/lib/daia/content/model.gguf"),
            )]
        );
    }

    #[test]
    fn model_add_discovers_content_from_selected_directory() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");
        let model_path = directory.path().join("sample.gguf");

        std::fs::write(&model_path, b"test content").expect("test content should be written");

        let repository_id = model::ContentRepositoryId::new("selected-model-folder");

        let repository = model::ContentRepository::with_sources(
            "selected-model-folder",
            "User-selected model directory",
            vec![model::ContentSource::new(
                "selected-model-folder-source",
                repository_id,
                directory.path().to_string_lossy(),
            )],
        );

        let engine = engine::Engine::from_registry(registry::Registry::default());

        let inspector = inspector::LocalFilesystemContentInspector::new();

        let items = engine
            .repository_content_items(&repository, &inspector)
            .expect("selected directory should be inspected");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path(), model_path);
    }

    #[derive(Default)]
    struct MockContentVolumeMounter {
        events: std::cell::RefCell<Vec<&'static str>>,
        fail_mount: bool,
        fail_unmount: bool,
    }

    impl inspector::ContentVolumeMounter for MockContentVolumeMounter {
        fn mount_read_only(
            &self,
            _volume: &model::DiscoveredContentVolume,
        ) -> Result<PathBuf, inspector::StorageInspectError> {
            self.events.borrow_mut().push("mount");

            if self.fail_mount {
                return Err(inspector::StorageInspectError::InvalidOutput(
                    "mock mount failure".to_owned(),
                ));
            }

            Ok(PathBuf::from("/run/daia/content/mock"))
        }

        fn unmount(
            &self,
            _mountpoint: &std::path::Path,
        ) -> Result<(), inspector::StorageInspectError> {
            self.events.borrow_mut().push("unmount");

            if self.fail_unmount {
                return Err(inspector::StorageInspectError::InvalidOutput(
                    "mock unmount failure".to_owned(),
                ));
            }

            Ok(())
        }
    }

    fn mock_content_volume() -> model::DiscoveredContentVolume {
        model::DiscoveredContentVolume::new("/dev/mock1", "/dev/mock", "ext4")
    }

    #[test]
    fn mounted_content_operation_unmounts_after_success() {
        let mounter = MockContentVolumeMounter::default();
        let volume = mock_content_volume();

        let result = super::with_mounted_content_volume(&mounter, &volume, |mountpoint| {
            assert_eq!(mountpoint, std::path::Path::new("/run/daia/content/mock"));
            mounter.events.borrow_mut().push("operation");
            Ok::<_, String>(42)
        });

        assert_eq!(result, Ok(42));
        assert_eq!(
            *mounter.events.borrow(),
            vec!["mount", "operation", "unmount"]
        );
    }

    #[test]
    fn mounted_content_operation_unmounts_during_panic_unwinding() {
        let mounter = MockContentVolumeMounter::default();
        let volume = mock_content_volume();

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = super::with_mounted_content_volume(&mounter, &volume, |_| {
                mounter.events.borrow_mut().push("operation");
                panic!("mock import panic");
                #[allow(unreachable_code)]
                Ok::<(), String>(())
            });
        }));

        assert!(result.is_err(), "operation panic must propagate");
        assert_eq!(
            *mounter.events.borrow(),
            vec!["mount", "operation", "unmount"],
            "panic unwinding must trigger exactly one unmount"
        );
    }

    #[test]
    fn mounted_content_operation_unmounts_after_failure() {
        let mounter = MockContentVolumeMounter::default();
        let volume = mock_content_volume();

        let result = super::with_mounted_content_volume(&mounter, &volume, |_| {
            mounter.events.borrow_mut().push("operation");
            Err::<(), _>("mock operation failure".to_owned())
        });

        assert_eq!(result, Err("mock operation failure".to_owned()));
        assert_eq!(
            *mounter.events.borrow(),
            vec!["mount", "operation", "unmount"]
        );
    }

    #[test]
    fn mounted_content_operation_does_not_run_after_mount_failure() {
        let mounter = MockContentVolumeMounter {
            fail_mount: true,
            ..Default::default()
        };
        let volume = mock_content_volume();

        let result = super::with_mounted_content_volume(&mounter, &volume, |_| {
            panic!("operation must not run after mount failure");
            #[allow(unreachable_code)]
            Ok::<(), String>(())
        });

        assert!(result.unwrap_err().contains("mock mount failure"));
        assert_eq!(*mounter.events.borrow(), vec!["mount"]);
    }

    #[test]
    fn mounted_content_operation_reports_operation_and_cleanup_failures() {
        let mounter = MockContentVolumeMounter {
            fail_unmount: true,
            ..Default::default()
        };
        let volume = mock_content_volume();

        let result = super::with_mounted_content_volume(&mounter, &volume, |_| {
            Err::<(), _>("mock operation failure".to_owned())
        });

        let error = result.unwrap_err();

        assert!(error.contains("mock operation failure"));
        assert!(error.contains("mock unmount failure"));
        assert_eq!(*mounter.events.borrow(), vec!["mount", "unmount"]);
    }

    #[test]
    fn selects_discovered_content_volume() {
        let volume = mock_content_volume();

        let selected = super::select_discovered_content_volume(
            std::slice::from_ref(&volume),
            std::path::Path::new("/dev/mock1"),
        )
        .expect("discovered device should be selected");

        assert_eq!(selected, volume);
    }

    #[test]
    fn rejects_undiscovered_content_volume() {
        let volume = mock_content_volume();

        let result = super::select_discovered_content_volume(
            &[volume],
            std::path::Path::new("/dev/unknown"),
        );

        assert!(result.unwrap_err().contains("was not discovered"));
    }

    #[test]
    fn rejects_duplicate_discovered_content_volume() {
        let volume = mock_content_volume();

        let result = super::select_discovered_content_volume(
            &[volume.clone(), volume],
            std::path::Path::new("/dev/mock1"),
        );

        assert!(result.unwrap_err().contains("Ambiguous"));
    }

    #[test]
    fn post_install_volume_discovery_uses_supplied_inspector() {
        struct MockContentVolumeInspector {
            volumes: Vec<model::DiscoveredContentVolume>,
        }

        impl inspector::ContentVolumeInspector for MockContentVolumeInspector {
            fn inspect(
                &self,
            ) -> Result<Vec<model::DiscoveredContentVolume>, inspector::StorageInspectError>
            {
                Ok(self.volumes.clone())
            }
        }

        let inspector = MockContentVolumeInspector {
            volumes: Vec::new(),
        };

        let volumes = super::discover_post_install_content_volumes(&inspector)
            .expect("mock volume discovery should succeed");

        assert!(volumes.is_empty());
    }

    #[test]
    fn model_add_rejects_nonexistent_directory() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");
        let missing = directory.path().join("missing-model-directory");

        let result =
            super::run_model_add(Some(missing.to_str().expect("test path should be UTF-8")));

        assert_eq!(result, std::process::ExitCode::FAILURE);
    }

    #[test]
    fn post_install_model_add_realizes_persisted_desired_model() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");
        let root = directory.path().join("root");
        let source = directory.path().join("model.gguf");

        std::fs::write(&source, "model").expect("source model should be written");

        let item = model::ExternalContentItem::new(
            model::ContentSourceId::new("local-models-directory"),
            &source,
        );

        let engine = engine::Engine::from_registry(registry::Registry::default());

        let prepared = engine
            .prepare_content_import(
                model::ContentImportIntent::new(vec![item.id().clone()]),
                vec![item.clone()],
                model::ContentImportDestination::new("/var/lib/daia/content"),
            )
            .expect("content import should prepare");

        let realization_intent = model::ModelRealizationIntent::new(
            model::ModelRealizationId::new("post-install-model"),
            model::InferenceEngineId::ollama(),
            item.id().clone(),
        );

        state::ApplianceState::new("desktop")
            .write_to_root(&root)
            .expect("initial appliance state should be written");

        #[derive(Default)]
        struct RecordingModelRealizationExecutor {
            ids: Vec<String>,
        }

        impl engine::ModelRealizationExecutor for RecordingModelRealizationExecutor {
            type Error = std::io::Error;

            fn execute(
                &mut self,
                realization: &model::ModelRealization,
            ) -> Result<(), Self::Error> {
                self.ids.push(realization.id().as_str().to_owned());
                Ok(())
            }
        }

        let mut executor = RecordingModelRealizationExecutor::default();

        let result = apply_post_install_model_add_with(
            &engine,
            &prepared,
            &[realization_intent],
            &root,
            &mut executor,
        );

        assert_eq!(result, ExitCode::SUCCESS);
        assert_eq!(executor.ids, vec!["post-install-model"]);
    }

    #[test]
    fn hands_model_realizations_to_executor() {
        #[derive(Default)]
        struct RecordingModelRealizationExecutor {
            ids: Vec<String>,
        }

        impl engine::ModelRealizationExecutor for RecordingModelRealizationExecutor {
            type Error = std::io::Error;

            fn execute(
                &mut self,
                realization: &model::ModelRealization,
            ) -> Result<(), Self::Error> {
                self.ids.push(realization.id().as_str().to_owned());
                Ok(())
            }
        }

        let realization = model::ModelRealization::new(
            model::ModelRealizationId::new("test-model"),
            model::InferenceEngineId::ollama(),
            model::ImportedContentItem::new(
                model::ExternalContentItemId::new("source-model"),
                "/var/lib/daia/content/model.gguf",
            ),
        );

        let mut executor = RecordingModelRealizationExecutor::default();

        super::realize_models_with(&[realization], &mut executor)
            .expect("model realization should succeed");

        assert_eq!(executor.ids, vec!["test-model"]);
    }

    #[test]
    fn realizes_empty_appliance_state_without_invoking_ollama() {
        let temporary_directory =
            tempfile::tempdir().expect("temporary directory should be created");

        let appliance_state = state::ApplianceState::new("desktop");
        appliance_state
            .write_to_root(temporary_directory.path())
            .expect("appliance state should be written");

        assert_eq!(
            super::run_realize_models_from_root(temporary_directory.path()),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn names_runtime_installation_operations() {
        let root = PathBuf::from("/target");

        assert_eq!(
            installation_operation_name(&InstallationOperation::DeployRuntime {
                root: root.clone(),
            }),
            "Deploy DAIA runtime to /target"
        );
        assert_eq!(
            installation_operation_name(&InstallationOperation::EnableFirstBoot { root }),
            "Enable DAIA first boot in /target"
        );
    }
    #[test]
    fn nvidia_gpu_requires_driver_evaluation() {
        let gpus = vec![super::WizardGpu {
            identifier: "0000:01:00.0".to_owned(),
            vendor_id: "0x10de".to_owned(),
            device_id: "0x2684".to_owned(),
        }];

        assert_eq!(
            super::gpu_driver_decision(&gpus),
            super::GpuDriverDecision::EvaluateNvidiaDriver
        );
    }

    #[test]
    fn non_nvidia_gpu_does_not_require_nvidia_driver() {
        let gpus = vec![super::WizardGpu {
            identifier: "0000:00:02.0".to_owned(),
            vendor_id: "0x8086".to_owned(),
            device_id: "0x1234".to_owned(),
        }];

        assert_eq!(
            super::gpu_driver_decision(&gpus),
            super::GpuDriverDecision::NoNvidiaDriverRequired
        );
    }

    #[test]
    fn empty_gpu_list_does_not_require_nvidia_driver() {
        assert_eq!(
            super::gpu_driver_decision(&[]),
            super::GpuDriverDecision::NoNvidiaDriverRequired
        );
    }

    #[test]
    fn mixed_gpu_list_requires_nvidia_driver_evaluation() {
        let gpus = vec![
            super::WizardGpu {
                identifier: "0000:00:02.0".to_owned(),
                vendor_id: "0x8086".to_owned(),
                device_id: "0x1234".to_owned(),
            },
            super::WizardGpu {
                identifier: "0000:01:00.0".to_owned(),
                vendor_id: "0x10de".to_owned(),
                device_id: "0x2684".to_owned(),
            },
        ];

        assert_eq!(
            super::gpu_driver_decision(&gpus),
            super::GpuDriverDecision::EvaluateNvidiaDriver
        );
    }

    #[test]
    fn identifies_nvidia_gpu_by_pci_vendor() {
        let gpu = super::WizardGpu {
            identifier: "0000:01:00.0".to_owned(),
            vendor_id: "0x10de".to_owned(),
            device_id: "0x2684".to_owned(),
        };

        assert!(gpu.is_nvidia());
    }

    #[test]
    fn does_not_identify_other_gpu_vendors_as_nvidia() {
        for vendor_id in ["0x8086", "0x1002", "0x1234"] {
            let gpu = super::WizardGpu {
                identifier: "0000:00:02.0".to_owned(),
                vendor_id: vendor_id.to_owned(),
                device_id: "0x0001".to_owned(),
            };

            assert!(!gpu.is_nvidia());
        }
    }

    #[test]
    fn recognizes_uppercase_nvidia_vendor_id() {
        let gpu = super::WizardGpu {
            identifier: "0000:01:00.0".to_owned(),
            vendor_id: "0X10DE".to_owned(),
            device_id: "0x2684".to_owned(),
        };

        assert!(gpu.is_nvidia());
    }

    #[test]
    fn discovers_wizard_hardware() {
        let engine = engine::Engine::from_registry(registry::Registry::new());

        let hardware = super::discover_wizard_hardware(&engine)
            .expect("wizard hardware discovery should succeed");

        assert!(hardware.logical_processor_count > 0);
        assert!(hardware.memory_bytes > 0);

        let discovered = engine.discover_hardware().expect("hardware discovery");
        let expected: Vec<_> = discovered
            .gpus()
            .iter()
            .map(|gpu| super::WizardGpu {
                identifier: gpu.identifier().to_owned(),
                vendor_id: gpu.vendor_id().to_owned(),
                device_id: gpu.device_id().to_owned(),
            })
            .collect();

        assert_eq!(hardware.gpus, expected);
    }

    #[test]
    fn formats_wizard_memory_capacity() {
        assert_eq!(super::format_memory_capacity(17_179_869_184), "16.0 GiB");
    }

    #[test]
    fn loads_package_repository_for_installer_preflight() {
        let repository = super::load_package_repository().expect("package repository should load");

        assert!(!repository.manifests().is_empty());
    }

    #[test]
    fn loads_wizard_appliance_profiles() {
        let repository =
            super::load_wizard_appliance_profiles().expect("wizard appliance profiles should load");

        assert!(!repository.profiles().is_empty());
    }

    #[test]
    fn discovers_wizard_storage_into_state() {
        struct TestStorageInspector;

        impl inspector::StorageInspector for TestStorageInspector {
            fn inspect(
                &self,
            ) -> Result<Vec<model::DiscoveredStorage>, inspector::StorageInspectError> {
                Ok(vec![model::DiscoveredStorage::new(
                    "serial:test-disk",
                    model::StorageKind::Removable,
                    "/dev/test-disk",
                )])
            }
        }

        let engine = engine::Engine::from_registry(registry::Registry::new());
        let mut state = super::WizardState::new();

        super::discover_wizard_storage_with(&engine, &mut state, &TestStorageInspector)
            .expect("wizard storage discovery should succeed");

        assert_eq!(state.selectable_storage().count(), 1);
    }
    #[test]
    fn loads_wizard_content_repositories() {
        let mut state = super::WizardState::new();

        super::load_wizard_content_repositories(&mut state)
            .expect("wizard content repositories should load");

        assert!(!state.content_repositories().is_empty());
    }
    #[test]
    fn parses_wizard_confirmation() {
        assert!(super::parse_wizard_confirmation("yes"));
    }
    #[test]
    fn rejects_wizard_confirmation() {
        assert!(!super::parse_wizard_confirmation("no"));
    }
    #[test]
    fn rejects_selection_from_empty_content_repository_list() {
        let mut state = super::WizardState::new();

        let result = super::select_content_repository(&mut state);

        assert_eq!(result, Err("No content repositories found.".to_owned()));
        assert_eq!(state.selected_content_repository(), None);
    }

    #[test]
    fn rejects_invalid_content_repository_selection() {
        let result = super::parse_content_repository_selection("4", 3);

        assert_eq!(
            result,
            Err("Error: invalid content repository selection".to_owned())
        );
    }
    #[test]
    fn formats_selected_content_repository_for_review() {
        let mut state = super::WizardState::new();
        state.set_content_repositories(vec![model::ContentRepository::new(
            "local-models",
            "Models available on local storage",
        )]);
        state.select_content_repository(model::ContentRepositoryId::new("local-models"));

        assert_eq!(
            super::format_selected_content_repository(&state),
            "local-models - Models available on local storage"
        );
    }

    #[test]
    fn parses_content_repository_selection() {
        let selection = super::parse_content_repository_selection("2", 3)
            .expect("valid content repository selection should parse");

        assert_eq!(selection, 2);
    }
    #[test]
    fn formats_appliance_profile_with_capabilities() {
        let profile = model::ApplianceProfile::new(
            "desktop",
            "Graphical Debian desktop appliance",
            vec![
                model::Capability::new("desktop"),
                model::Capability::new("remote-access"),
            ],
        );

        assert_eq!(
            super::format_appliance_profile(&profile),
            "desktop - Graphical Debian desktop appliance [desktop, remote-access]"
        );
    }

    #[test]
    fn formats_selected_appliance_profile_for_review() {
        let mut state = super::WizardState::new();
        state.set_profile_name("desktop");

        assert_eq!(
            super::format_selected_appliance_profile(&state)
                .expect("selected appliance profile should format"),
            "desktop - Graphical Debian desktop appliance [desktop]"
        );
    }

    #[test]
    fn rejects_selection_from_empty_appliance_profile_repository() {
        let mut state = super::WizardState::new();
        let repository = registry::ApplianceProfileRepository::new();

        let engine = engine::Engine::from_registry(registry::Registry::new());
        let result = super::select_appliance_profile(&engine, &mut state, &repository);

        assert_eq!(result, Err("No appliance profiles found.".to_owned()));
        assert_eq!(state.profile_name(), None);
    }

    #[test]
    fn rejects_appliance_profile_with_unavailable_capability() {
        let engine = engine::Engine::from_registry(registry::Registry::new());
        let profile = model::ApplianceProfile::new(
            "desktop",
            "Graphical Debian desktop appliance",
            vec![model::Capability::new("desktop")],
        );

        assert_eq!(
            super::validate_appliance_profile(&engine, &profile),
            Err(concat!(
                "Error: selected appliance profile cannot be planned: ",
                "no provider found for capability \"desktop\""
            )
            .to_owned())
        );
    }

    #[test]
    fn parses_appliance_profile_selection() {
        let selection = super::parse_appliance_profile_selection("2", 3)
            .expect("valid appliance profile selection should parse");

        assert_eq!(selection, 2);
    }
    #[test]
    fn rejects_invalid_appliance_profile_selection() {
        let result = super::parse_appliance_profile_selection("4", 3);

        assert_eq!(
            result,
            Err("Error: invalid appliance profile selection".to_owned())
        );
    }
    #[test]
    fn formats_selected_storage_for_review() {
        let storage = model::DiscoveredStorage::new(
            "serial:usb-disk",
            model::StorageKind::Removable,
            "/dev/sdb",
        )
        .with_size_bytes(32_010_928_128);

        assert_eq!(
            super::format_selected_storage(&storage),
            "removable  29.8 GiB  serial:usb-disk  /dev/sdb"
        );
    }

    #[test]
    fn formats_storage_size() {
        assert_eq!(
            super::format_storage_size(Some(1_000_204_886_016)),
            "931.5 GiB"
        );
        assert_eq!(super::format_storage_size(None), "unknown size");
    }

    #[test]
    fn parses_storage_selection() {
        let selection =
            super::parse_storage_selection("2", 3).expect("valid storage selection should parse");

        assert_eq!(selection, 2);
    }
    #[test]
    fn rejects_invalid_storage_selection() {
        let result = super::parse_storage_selection("4", 3);

        assert_eq!(result, Err("Error: invalid storage selection".to_owned()));
    }
    #[test]
    fn discovers_external_content_into_wizard_state() {
        use model::{ContentRepository, ContentRepositoryId, ContentSource};

        let directory = std::env::temp_dir().join(format!(
            "daia-external-content-discovery-test-{}",
            std::process::id()
        ));

        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("existing test directory should be removed");
        }

        std::fs::create_dir(&directory).expect("temporary directory should be created");

        let model_path = directory.join("model.gguf");

        std::fs::write(&model_path, "model").expect("model content should be written");

        let repository = ContentRepository::with_sources(
            "local-models",
            "Models available on local storage",
            vec![ContentSource::new(
                "local-models-directory",
                ContentRepositoryId::new("local-models"),
                directory.to_string_lossy(),
            )],
        );

        let mut state = super::WizardState::new();

        state.set_content_repositories(vec![repository]);
        state.select_content_repository(ContentRepositoryId::new("local-models"));

        let engine = super::load_engine().expect("engine should load");
        let inspector = inspector::LocalFilesystemContentInspector::new();

        super::discover_external_content(&engine, &mut state, &inspector)
            .expect("external content discovery should succeed");

        assert_eq!(state.external_content_items().len(), 1);
        assert_eq!(state.external_content_items()[0].path(), model_path);

        std::fs::remove_dir_all(&directory).expect("test directory should be removed");
    }

    #[test]
    fn formats_named_external_model_content() {
        let directory = std::env::temp_dir().join(format!(
            "daia-named-model-presentation-test-{}",
            std::process::id()
        ));

        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("existing test directory should be removed");
        }

        std::fs::create_dir(&directory).expect("temporary directory should be created");

        let path = directory.join("model.bin");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&2_u64.to_le_bytes());

        let architecture_key = b"general.architecture";
        bytes.extend_from_slice(&(architecture_key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(architecture_key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());

        let architecture = b"llama";
        bytes.extend_from_slice(&(architecture.len() as u64).to_le_bytes());
        bytes.extend_from_slice(architecture);

        let name_key = b"general.name";
        bytes.extend_from_slice(&(name_key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name_key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());

        let name = b"Tiny Llama";
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name);

        std::fs::write(&path, bytes).expect("GGUF test artifact should be written");

        let item = model::ExternalContentItem::new(
            model::ContentSourceId::new("local-models-directory"),
            path.clone(),
        );
        let engine = engine::Engine::from_registry(registry::Registry::new());

        let formatted = super::format_external_content_item(&engine, &item)
            .expect("recognized named model should format");

        assert_eq!(
            formatted,
            format!(
                "{}  {}  model name=Tiny Llama architecture=llama engine=llama.cpp",
                item.id(),
                path.display()
            )
        );

        std::fs::remove_dir_all(&directory).expect("test directory should be removed");
    }

    #[test]
    fn formats_recognized_external_model_content() {
        let directory = std::env::temp_dir().join(format!(
            "daia-model-presentation-test-{}",
            std::process::id()
        ));

        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("existing test directory should be removed");
        }

        std::fs::create_dir(&directory).expect("temporary directory should be created");

        let path = directory.join("model.bin");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());

        let key = b"general.architecture";
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());

        let architecture = b"llama";
        bytes.extend_from_slice(&(architecture.len() as u64).to_le_bytes());
        bytes.extend_from_slice(architecture);

        std::fs::write(&path, bytes).expect("GGUF test artifact should be written");

        let item = model::ExternalContentItem::new(
            model::ContentSourceId::new("local-models-directory"),
            path.clone(),
        );
        let engine = engine::Engine::from_registry(registry::Registry::new());

        let formatted = super::format_external_content_item(&engine, &item)
            .expect("recognized model should format");

        assert_eq!(
            formatted,
            format!(
                "{}  {}  model architecture=llama engine=llama.cpp",
                item.id(),
                path.display()
            )
        );

        std::fs::remove_dir_all(&directory).expect("test directory should be removed");
    }

    #[test]
    fn does_not_present_unknown_engine_support() {
        let directory = std::env::temp_dir().join(format!(
            "daia-unknown-model-presentation-test-{}",
            std::process::id()
        ));

        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("existing test directory should be removed");
        }

        std::fs::create_dir(&directory).expect("temporary directory should be created");

        let path = directory.join("model.bin");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&1_u64.to_le_bytes());

        let key = b"general.architecture";
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());

        let architecture = b"unknown";
        bytes.extend_from_slice(&(architecture.len() as u64).to_le_bytes());
        bytes.extend_from_slice(architecture);

        std::fs::write(&path, bytes).expect("GGUF test artifact should be written");

        let item = model::ExternalContentItem::new(
            model::ContentSourceId::new("local-models-directory"),
            path.clone(),
        );
        let engine = engine::Engine::from_registry(registry::Registry::new());

        let formatted = super::format_external_content_item(&engine, &item)
            .expect("recognized model with unknown engine support should format");

        assert_eq!(
            formatted,
            format!(
                "{}  {}  model architecture=unknown",
                item.id(),
                path.display()
            )
        );
        assert!(!formatted.contains("engine="));

        std::fs::remove_dir_all(&directory).expect("test directory should be removed");
    }

    #[test]
    fn parses_multiple_external_content_selections() {
        let selections = super::parse_external_content_selection("1 3", 3)
            .expect("valid external content selections should parse");

        assert_eq!(selections, vec![1, 3]);
    }

    #[test]
    fn rejects_invalid_external_content_selection() {
        let result = super::parse_external_content_selection("1 4", 3);

        assert_eq!(
            result,
            Err("Error: invalid external content selection".to_owned())
        );
    }
    #[test]
    fn accepts_empty_external_content_selection() {
        let selections = super::parse_external_content_selection("", 3)
            .expect("empty external content selection should be valid");

        assert!(selections.is_empty());
    }
    #[test]
    fn rejects_duplicate_external_content_selection() {
        let result = super::parse_external_content_selection("1 1", 3);

        assert_eq!(
            result,
            Err("Error: duplicate external content selection".to_owned())
        );
    }
    #[test]
    fn plans_repository_appliance_profile() {
        let arguments = vec!["plan-profile".to_owned(), "desktop".to_owned()];

        let result = run(&arguments);

        assert_eq!(result, ExitCode::SUCCESS);
    }
    #[test]
    fn rejects_unknown_appliance_profile() {
        let arguments = vec!["plan-profile".to_owned(), "does-not-exist".to_owned()];

        let result = run(&arguments);

        assert_eq!(result, ExitCode::FAILURE);
    }
    #[test]
    fn rejects_unknown_command() {
        let arguments = vec!["unknown".to_owned()];

        let result = run(&arguments);

        assert_eq!(result, ExitCode::FAILURE);
    }
    #[test]
    fn rejects_incomplete_package_query_arguments() {
        let arguments = vec![
            "query-package".to_owned(),
            "/nonexistent-daia-rootfs".to_owned(),
        ];

        assert_eq!(run(&arguments), ExitCode::FAILURE);
    }

    #[test]
    fn package_query_with_missing_rootfs_is_indeterminate() {
        let environment = engine::PackageQueryEnvironment::RootFilesystem(PathBuf::from(
            "/nonexistent-daia-package-query-rootfs",
        ));

        assert_eq!(
            engine::query_package_availability(&environment, "nvidia-driver"),
            engine::PackageAvailability::Indeterminate
        );
    }

    #[test]
    fn package_query_with_missing_rootfs_returns_failure() {
        assert_eq!(
            super::run_query_package("/nonexistent-daia-package-query-rootfs", "nvidia-driver"),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn rejects_unsupported_rootfs_verification_capability() {
        let arguments = vec![
            "verify-rootfs".to_owned(),
            "unknown".to_owned(),
            "/nonexistent".to_owned(),
        ];

        assert_eq!(run(&arguments), ExitCode::FAILURE);
    }

    #[test]
    fn rejects_missing_rootfs_for_verification() {
        let arguments = vec![
            "verify-rootfs".to_owned(),
            "desktop".to_owned(),
            "/nonexistent-daia-rootfs-verification".to_owned(),
        ];

        assert_eq!(run(&arguments), ExitCode::FAILURE);
    }

    #[test]
    fn rejects_unrecognized_ollama_approval_flags() {
        let cases = [
            vec![
                "build-iso",
                "desktop",
                "rootfs",
                "source.iso",
                "work",
                "output.iso",
                "payload",
                "--offline",
            ],
            vec![
                "build-iso",
                "desktop",
                "rootfs",
                "source.iso",
                "work",
                "output.iso",
                "payload",
                "--ollama-approved-offline=true",
            ],
            vec![
                "iso-refresh",
                "package",
                "rootfs",
                "payload",
                "workspace",
                "output.iso",
                "source.iso",
                "--offline",
            ],
            vec![
                "iso-refresh",
                "package",
                "rootfs",
                "payload",
                "workspace",
                "output.iso",
                "source.iso",
                "--ollama-approved-offline=true",
            ],
        ];

        for case in cases {
            let arguments = case.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(run(&arguments), ExitCode::FAILURE);
        }
    }

    #[test]
    fn ollama_offline_approval_requires_exact_trailing_flag() {
        let source = include_str!("main.rs");

        assert!(source.contains("approval == \"--ollama-approved-offline\""));
        assert!(source.contains("ollama_offline_approved: false"));
        assert!(source.contains("ollama_offline_approved: true"));
        assert!(source.contains("package_candidate_with_ollama_approval"));
    }

    #[test]
    fn rejects_incomplete_iso_build_arguments() {
        let arguments = vec!["build-iso".to_owned(), "desktop".to_owned()];

        let result = run(&arguments);

        assert_eq!(result, ExitCode::FAILURE);
    }
    #[test]
    fn build_options_store_paths() {
        let options = BuildOptions {
            rootfs: PathBuf::from("rootfs"),
            source_iso: PathBuf::from("source.iso"),
            work_directory: PathBuf::from("work"),
            output_iso: PathBuf::from("output.iso"),
            daia_payload_directory: PathBuf::from("payload"),
            ollama_offline_approved: false,
        };

        assert_eq!(options.rootfs, PathBuf::from("rootfs"));
        assert_eq!(options.source_iso, PathBuf::from("source.iso"));
        assert_eq!(options.work_directory, PathBuf::from("work"));
        assert_eq!(options.output_iso, PathBuf::from("output.iso"));
        assert_eq!(options.daia_payload_directory, PathBuf::from("payload"));
    }
}

#[cfg(test)]
mod model_volume_output_tests {
    use super::format_model_volume_paths;

    #[test]
    fn model_volume_paths_are_newline_delimited_without_heading() {
        assert_eq!(
            format_model_volume_paths(&["/dev/sdb1", "/dev/sdc2"]),
            "/dev/sdb1\n/dev/sdc2\n"
        );
        assert_eq!(format_model_volume_paths(&[]), "");
    }

    #[test]
    fn model_import_arguments_reject_invalid_selections() {
        let validate = super::validate_model_import_arguments;

        assert!(validate("", "model.gguf", "my-model").is_err());
        assert!(validate("/dev/example1", "../model.gguf", "my-model").is_err());
        assert!(validate("/dev/example1", "model.gguf", "").is_err());
        assert!(validate("/dev/example1", "model.gguf", "my-model").is_ok());
    }

    #[test]
    fn empty_model_report_produces_no_filenames() {
        let report = application::ModelDiscoveryReport::default();
        assert_eq!(super::format_model_filenames(&report), "");
    }
}

#[cfg(test)]
mod nvidia_database_loading_tests {
    use super::load_nvidia_pci_id_databases;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn loads_all_three_databases() {
        let directory = tempdir().unwrap();
        let standard = directory.path().join("standard.ids");
        let tesla = directory.path().join("tesla.ids");
        let legacy = directory.path().join("legacy.ids");

        fs::write(&standard, "10DE1340\n").unwrap();
        fs::write(&tesla, "10DE1341\n").unwrap();
        fs::write(&legacy, "10DE1342\n").unwrap();

        let databases = load_nvidia_pci_id_databases(&standard, &tesla, &legacy).unwrap();

        assert_eq!(databases.standard, "10DE1340\n");
        assert_eq!(databases.tesla_535, "10DE1341\n");
        assert_eq!(databases.legacy, "10DE1342\n");
    }

    #[test]
    fn rejects_missing_standard_database() {
        let directory = tempdir().unwrap();
        let missing = directory.path().join("missing.ids");
        let tesla = directory.path().join("tesla.ids");
        let legacy = directory.path().join("legacy.ids");

        fs::write(&tesla, "10DE1341\n").unwrap();
        fs::write(&legacy, "10DE1342\n").unwrap();

        let error = load_nvidia_pci_id_databases(&missing, &tesla, &legacy).unwrap_err();

        assert!(error.contains("missing.ids"));
    }

    #[test]
    fn rejects_missing_tesla_database() {
        let directory = tempdir().unwrap();
        let standard = directory.path().join("standard.ids");
        let missing = directory.path().join("missing-tesla.ids");
        let legacy = directory.path().join("legacy.ids");

        fs::write(&standard, "10DE1340\n").unwrap();
        fs::write(&legacy, "10DE1342\n").unwrap();

        let error = load_nvidia_pci_id_databases(&standard, &missing, &legacy).unwrap_err();

        assert!(error.contains("missing-tesla.ids"));
    }

    #[test]
    fn rejects_missing_legacy_database() {
        let directory = tempdir().unwrap();
        let standard = directory.path().join("standard.ids");
        let tesla = directory.path().join("tesla.ids");
        let missing = directory.path().join("missing-legacy.ids");

        fs::write(&standard, "10DE1340\n").unwrap();
        fs::write(&tesla, "10DE1341\n").unwrap();

        let error = load_nvidia_pci_id_databases(&standard, &tesla, &missing).unwrap_err();

        assert!(error.contains("missing-legacy.ids"));
    }

    #[test]
    fn rejects_directory_instead_of_database_file() {
        let directory = tempdir().unwrap();
        let standard = directory.path().join("standard.ids");
        let tesla = directory.path().join("tesla.ids");

        fs::write(&standard, "10DE1340\n").unwrap();
        fs::write(&tesla, "10DE1341\n").unwrap();

        let error = load_nvidia_pci_id_databases(&standard, &tesla, directory.path()).unwrap_err();

        assert!(error.contains("Error reading NVIDIA PCI ID database"));
    }
}

#[cfg(test)]
mod nvidia_database_validation_tests {
    use super::load_nvidia_pci_id_databases;
    use std::fs;
    use tempfile::tempdir;

    fn load_with_standard(contents: &str) -> Result<(), String> {
        let directory = tempdir().unwrap();
        let standard = directory.path().join("standard.ids");
        let tesla = directory.path().join("tesla.ids");
        let legacy = directory.path().join("legacy.ids");

        fs::write(&standard, contents).unwrap();
        fs::write(&tesla, "10DE1341\n").unwrap();
        fs::write(&legacy, "10DE1342\n").unwrap();

        load_nvidia_pci_id_databases(&standard, &tesla, &legacy).map(|_| ())
    }

    #[test]
    fn rejects_empty_database() {
        let error = load_with_standard("").unwrap_err();
        assert!(error.contains("NVIDIA PCI ID database is empty"));
    }

    #[test]
    fn rejects_whitespace_only_database() {
        let error = load_with_standard(" \n\t\n").unwrap_err();
        assert!(error.contains("NVIDIA PCI ID database is empty"));
    }

    #[test]
    fn rejects_malformed_identifier() {
        let error = load_with_standard("10DE1340\nINVALID\n").unwrap_err();
        assert!(error.contains("Invalid NVIDIA PCI ID database entry"));
        assert!(error.contains(":2"));
    }

    #[test]
    fn rejects_non_nvidia_identifier() {
        let error = load_with_standard("80861234\n").unwrap_err();
        assert!(error.contains("Invalid NVIDIA PCI ID database entry"));
    }

    #[test]
    fn accepts_valid_identifiers_with_whitespace() {
        load_with_standard(" 10DE1340 \n\n\t10de1341\t\n").unwrap();
    }
}

#[cfg(test)]
mod wizard_gpu_compatibility_tests {
    use super::{NvidiaPciIdDatabases, WizardGpu, evaluate_wizard_gpu_compatibility};
    use engine::NvidiaDriverCompatibility;

    fn gpu(vendor: &str, device: &str) -> WizardGpu {
        WizardGpu {
            identifier: "0000:01:00.0".to_owned(),
            vendor_id: vendor.to_owned(),
            device_id: device.to_owned(),
        }
    }

    fn databases() -> NvidiaPciIdDatabases {
        NvidiaPciIdDatabases {
            standard: "10DE1340\n".to_owned(),
            tesla_535: "10DE1341\n".to_owned(),
            legacy: "10DE1342\n".to_owned(),
        }
    }

    #[test]
    fn identifies_standard_driver() {
        assert_eq!(
            evaluate_wizard_gpu_compatibility(&gpu("0x10de", "0x1340"), &databases(),),
            NvidiaDriverCompatibility::StandardDriver,
        );
    }

    #[test]
    fn identifies_tesla_535_driver() {
        assert_eq!(
            evaluate_wizard_gpu_compatibility(&gpu("0x10de", "0x1341"), &databases(),),
            NvidiaDriverCompatibility::Tesla535Driver,
        );
    }

    #[test]
    fn identifies_unsupported_legacy_driver() {
        assert_eq!(
            evaluate_wizard_gpu_compatibility(&gpu("0x10de", "0x1342"), &databases(),),
            NvidiaDriverCompatibility::UnsupportedLegacy,
        );
    }

    #[test]
    fn unknown_nvidia_gpu_remains_unknown() {
        assert_eq!(
            evaluate_wizard_gpu_compatibility(&gpu("0x10de", "0xffff"), &databases(),),
            NvidiaDriverCompatibility::Unknown,
        );
    }

    #[test]
    fn non_nvidia_gpu_remains_unknown() {
        assert_eq!(
            evaluate_wizard_gpu_compatibility(&gpu("0x8086", "0x1340"), &databases(),),
            NvidiaDriverCompatibility::Unknown,
        );
    }
}

#[cfg(test)]
mod wizard_multi_gpu_compatibility_tests {
    use super::{NvidiaPciIdDatabases, WizardGpu, WizardGpuCompatibility, evaluate_wizard_gpus};
    use engine::NvidiaDriverCompatibility;

    fn gpu(identifier: &str, vendor: &str, device: &str) -> WizardGpu {
        WizardGpu {
            identifier: identifier.to_owned(),
            vendor_id: vendor.to_owned(),
            device_id: device.to_owned(),
        }
    }

    fn databases() -> NvidiaPciIdDatabases {
        NvidiaPciIdDatabases {
            standard: "10DE1340\n".to_owned(),
            tesla_535: "10DE1341\n".to_owned(),
            legacy: "10DE1342\n".to_owned(),
        }
    }

    fn result(
        identifier: &str,
        compatibility: NvidiaDriverCompatibility,
    ) -> WizardGpuCompatibility {
        WizardGpuCompatibility {
            identifier: identifier.to_owned(),
            compatibility,
        }
    }

    #[test]
    fn empty_gpu_list_produces_empty_results() {
        assert!(evaluate_wizard_gpus(&[], &databases()).is_empty());
    }

    #[test]
    fn mixed_intel_and_nvidia_gpus_are_classified_independently() {
        let gpus = [
            gpu("0000:00:02.0", "0x8086", "0x1234"),
            gpu("0000:01:00.0", "0x10de", "0x1340"),
        ];

        assert_eq!(
            evaluate_wizard_gpus(&gpus, &databases()),
            vec![
                result("0000:00:02.0", NvidiaDriverCompatibility::Unknown,),
                result("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver,),
            ],
        );
    }

    #[test]
    fn multiple_nvidia_driver_families_remain_distinct() {
        let gpus = [
            gpu("0000:01:00.0", "0x10de", "0x1340"),
            gpu("0000:02:00.0", "0x10de", "0x1341"),
            gpu("0000:03:00.0", "0x10de", "0x1342"),
        ];

        assert_eq!(
            evaluate_wizard_gpus(&gpus, &databases()),
            vec![
                result("0000:01:00.0", NvidiaDriverCompatibility::StandardDriver,),
                result("0000:02:00.0", NvidiaDriverCompatibility::Tesla535Driver,),
                result("0000:03:00.0", NvidiaDriverCompatibility::UnsupportedLegacy,),
            ],
        );
    }

    #[test]
    fn unknown_nvidia_gpu_does_not_hide_supported_gpu() {
        let gpus = [
            gpu("0000:01:00.0", "0x10de", "0xffff"),
            gpu("0000:02:00.0", "0x10de", "0x1340"),
        ];

        assert_eq!(
            evaluate_wizard_gpus(&gpus, &databases()),
            vec![
                result("0000:01:00.0", NvidiaDriverCompatibility::Unknown,),
                result("0000:02:00.0", NvidiaDriverCompatibility::StandardDriver,),
            ],
        );
    }

    #[test]
    fn preserves_input_order_and_gpu_identifiers() {
        let gpus = [
            gpu("0000:05:00.0", "0x10de", "0x1341"),
            gpu("0000:00:02.0", "0x8086", "0x1234"),
            gpu("0000:03:00.0", "0x10de", "0x1340"),
        ];

        let results = evaluate_wizard_gpus(&gpus, &databases());

        let identifiers: Vec<_> = results
            .iter()
            .map(|result| result.identifier.as_str())
            .collect();

        assert_eq!(
            identifiers,
            ["0000:05:00.0", "0000:00:02.0", "0000:03:00.0",],
        );
    }
}
