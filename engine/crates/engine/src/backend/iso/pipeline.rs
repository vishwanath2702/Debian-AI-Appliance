//! ISO build pipeline.

use std::io;

use inspector::IsoInspector;

use super::{
    BootArtifactsStage, DaiaPayloadStage, GrubConfigStage, GrubRescueStage, InitramfsStage,
    InspectionStage, IsoContext, KernelStage, MetadataValidationStage, SourceIsoStage,
    SquashFsStage, ToolValidationStage, WorkspaceStage,
};
/// Coordinates the ISO build process.
pub struct IsoPipeline;

impl IsoPipeline {
    /// Runs the ISO build pipeline.
    ///
    /// # Errors
    ///
    /// Returns an error if an ISO build stage fails.
    pub fn run(context: &mut IsoContext, inspector: &dyn IsoInspector) -> io::Result<()> {
        SourceIsoStage::run(context)?;
        let metadata = InspectionStage::run(context, inspector)?;
        context.state.metadata = Some(metadata);
        MetadataValidationStage::run(context)?;
        ToolValidationStage::run(context)?;
        super::ollama_release::preflight_ollama_release(
            context.config.daia_payload_directory.as_deref(),
            context.config.ollama_offline_approved,
        )?;
        WorkspaceStage::run(context)?;
        DaiaPayloadStage::run(context)?;

        if context.config.daia_payload_directory.is_some() {
            super::ollama_release::preflight_daia_payload(Some(
                &context.config.layout.daia_payload(),
            ))?;
        }

        let kernel = KernelStage::run(context)?;
        let initramfs = InitramfsStage::run(context)?;

        BootArtifactsStage::run(context, &kernel, &initramfs)?;

        context.state.kernel = Some(kernel);
        context.state.initramfs = Some(initramfs);


        if context.config.daia_payload_directory.is_some() {
            let payload = context.config.layout.daia_payload().join("opt/daia");

            // Resolve Docker packages against the completed target
            // root filesystem before offline closure verification.
            #[cfg(not(test))]
            {
                let child = std::process::Command::new("/usr/bin/python3")
                    .arg("-I")
                    .arg("-B")
                    .arg("-u")
                    .arg("-c")
                    .arg(include_str!("../../../../../../build/docker-target-acquire.py"))
                    .arg("--build-payload")
                    .arg(&context.config.rootfs)
                    .arg(&payload)
                    .stdin(std::process::Stdio::null())
                    .status()?;

                if !child.success() {
                    return Err(io::Error::other(
                        "Target Docker acquisition failed",
                    ));
                }
            }

            let verifier = payload.join("lib/docker-offline-verify.py");

            let metadata = std::fs::symlink_metadata(&verifier).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Docker offline verifier unavailable: {error}"),
                )
            })?;

            if !metadata.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Docker offline verifier is not a regular file",
                ));
            }

            let result = std::process::Command::new("/usr/bin/python3")
                .arg("-I")
                .arg("-B")
                .arg(&verifier)
                .arg("--build-payload")
                .arg(&context.config.rootfs)
                .arg(&payload)
                .stdin(std::process::Stdio::null())
                .output()?;

            let stdout = String::from_utf8_lossy(&result.stdout);
            let stderr = String::from_utf8_lossy(&result.stderr);

            print!("{stdout}");
            eprint!("{stderr}");

            if !result.status.success() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Offline Docker dependency verification failed: {stdout}{stderr}"
                    ),
                ));
            }

            if !stdout.lines().any(|line| {
                line == "OFFLINE_DOCKER_CLOSURE=PASS"
                    || line == "OFFLINE_DOCKER_CLOSURE=DISABLED"
            }) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Docker verifier did not report a successful closure result",
                ));
            }
        }

        let squashfs = SquashFsStage::run(context)?;
        context.state.squashfs = Some(squashfs);

        let grub_config = GrubConfigStage::run(context)?;
        context.state.grub_config = Some(grub_config);

        let iso_image = GrubRescueStage::run(context)?;
        context.state.iso_image = Some(iso_image);

        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

    use inspector::{BootMode, InspectError, IsoInspector, IsoMetadata};
    use tempfile::tempdir;

    use super::IsoPipeline;
    use crate::backend::iso::{
        GrubConfig, IsoConfig, IsoContext, IsoState, Layout, SquashFsConfig,
    };
    struct TestIsoInspector;

    impl IsoInspector for TestIsoInspector {
        fn inspect(&self, source_iso: &Path) -> Result<IsoMetadata, InspectError> {
            Ok(IsoMetadata::new(
                source_iso.to_path_buf(),
                "Debian".to_owned(),
                "13.1.0".to_owned(),
                "trixie".to_owned(),
                "amd64".to_owned(),
                "netinst".to_owned(),
                vec![BootMode::Bios, BootMode::Uefi],
            ))
        }
    }
    struct FailingIsoInspector;

    impl IsoInspector for FailingIsoInspector {
        fn inspect(&self, _source_iso: &Path) -> Result<IsoMetadata, InspectError> {
            Err(InspectError::Io(io::Error::other("inspection failed")))
        }
    }

    fn create_executable(path: &Path, contents: &str) {
        fs::write(path, contents).expect("test executable should be written");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .expect("test executable should be executable");
    }

    fn create_test_context(temp: &std::path::Path) -> IsoContext {
        let source_iso = temp.join("source.iso");
        let output_iso = temp.join("output.iso");
        let rootfs = temp.join("rootfs");

        fs::write(&source_iso, b"source").expect("source ISO should exist");

        let boot = rootfs.join("boot");
        fs::create_dir_all(&boot).expect("boot directory should exist");

        fs::write(boot.join("vmlinuz-test"), b"kernel").expect("kernel should exist");

        fs::write(boot.join("initrd.img-test"), b"initramfs").expect("initramfs should exist");

        let mksquashfs = temp.join("mksquashfs");
        create_executable(
            &mksquashfs,
            r#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "-version" ]; then
    echo "mksquashfs test version"
    exit 0
fi

printf squashfs > "$2"
exit 0
"#,
        );
        let xorriso = temp.join("xorriso");
        create_executable(&xorriso, include_str!("test_xorriso.sh"));
        let grub = temp.join("grub-mkrescue");
        create_executable(&grub, include_str!("test_grub_mkrescue.sh"));
        IsoContext {
            config: IsoConfig {
                rootfs,
                source_iso,
                output_iso,
                daia_payload_directory: None,
                ollama_offline_approved: false,
                mksquashfs_command: mksquashfs,
                privileged_squashfs: false,
                xorriso_command: xorriso,
                grub_mkrescue_command: grub,
                layout: Layout::new(temp.join("iso-workspace")),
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
            state: IsoState::default(),
        }
    }
    fn create_failing_mksquashfs(path: &Path) {
        create_executable(
            path,
            r#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "-version" ]; then
    echo "mksquashfs test version"
    exit 0
fi

echo "squashfs failed" >&2
exit 1
"#,
        );
    }
    fn create_failing_grub_mkrescue(path: &Path) {
        create_executable(
            path,
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    echo "grub-mkrescue test version"
    exit 0
fi

echo "grub failed" >&2
exit 1
"#,
        );
    }

    #[test]
    fn ollama_preflight_rejects_payload_before_workspace_creation() {
        let temp = tempdir().expect("temporary directory should be created");

        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))
            .expect("temporary directory should be private");

        let mut context = create_test_context(temp.path());

        let payload = temp.path().join("daia-payload");
        let config_directory = payload.join("opt/daia/config");

        fs::create_dir_all(&config_directory)
            .expect("DAIA configuration directory should be created");

        fs::write(
            config_directory.join("pragna.conf"),
            "DAIA_ENABLE_OLLAMA=\"true\"\n",
        )
        .expect("DAIA configuration should be written");

        context.config.daia_payload_directory = Some(payload);

        let workspace = context.config.layout.root().to_path_buf();
        let output_iso = context.config.output_iso.clone();

        assert!(!workspace.exists());
        assert!(!output_iso.exists());

        let error = IsoPipeline::run(&mut context, &TestIsoInspector)
            .expect_err("missing Ollama release manifest must reject ISO build");

        assert!(
            !workspace.exists(),
            "ISO workspace was created despite failed Ollama preflight"
        );

        assert!(
            !output_iso.exists(),
            "ISO output was created despite failed Ollama preflight"
        );

        assert!(
            context.state.iso_image.is_none(),
            "ISO image state must remain unset"
        );

        assert!(
            error.kind() == io::ErrorKind::NotFound || error.kind() == io::ErrorKind::InvalidData,
            "unexpected preflight error: {error}"
        );
    }

    #[test]
    fn pipeline_rejects_unsafe_staged_payload_without_publication() {
        let temp = tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();

        let mut context = create_test_context(temp.path());

        // Supply a deliberately unsafe staged payload. This fixture
        // exercises the final packaging gate independently of Ollama.
        let payload = context.config.layout.daia_payload();
        fs::create_dir_all(&payload).unwrap();
        fs::set_permissions(&payload, fs::Permissions::from_mode(0o700)).unwrap();

        let outside = temp.path().join("outside");
        fs::write(&outside, b"outside-data").unwrap();

        std::os::unix::fs::symlink(&outside, payload.join("unsafe-link")).unwrap();

        assert!(context.config.daia_payload_directory.is_none());

        IsoPipeline::run(&mut context, &TestIsoInspector)
            .expect_err("unsafe staged payload must stop the pipeline");

        // These assertions ensure the pipeline reached packaging,
        // rather than passing the test through an earlier failure.
        assert!(context.state.squashfs.is_some());
        assert!(context.state.grub_config.is_some());
        assert!(context.state.iso_image.is_none());
        assert!(!context.config.output_iso.exists());

        assert_eq!(fs::read(outside).unwrap(), b"outside-data");

        assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".loom-iso-candidate-")
        }));
    }

    #[test]
    fn pipeline_rejects_invalid_packaged_iso_without_publication() {
        let temp = tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();

        let mut context = create_test_context(temp.path());

        // A valid staged payload activates mandatory ISO verification
        // without requiring a complete Ollama release fixture.
        let payload = context.config.layout.daia_payload();
        fs::create_dir_all(&payload).unwrap();
        fs::set_permissions(&payload, fs::Permissions::from_mode(0o700)).unwrap();

        let config = payload.join("config");
        fs::write(&config, b"original").unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();

        assert!(context.config.daia_payload_directory.is_none());

        context.config.xorriso_command = std::path::PathBuf::from("/usr/bin/xorriso");

        create_executable(
            &context.config.grub_mkrescue_command,
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    exit 0
fi
printf 'not-an-iso' > "$3"
exit 0
"#,
        );

        let error = IsoPipeline::run(&mut context, &TestIsoInspector)
            .expect_err("invalid packaged ISO must be rejected");

        assert!(
            error
                .to_string()
                .contains("ISO payload verification failed"),
            "unexpected pipeline error: {error}"
        );

        assert!(context.state.squashfs.is_some());
        assert!(context.state.grub_config.is_some());
        assert!(context.state.iso_image.is_none());
        assert!(!context.config.output_iso.exists());

        assert_eq!(fs::read(config).unwrap(), b"original");

        assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".loom-iso-candidate-")
        }));
    }

    #[test]
    fn pipeline_preserves_existing_iso_on_publication_failure() {
        let temp = tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();

        let mut context = create_test_context(temp.path());

        fs::write(&context.config.output_iso, b"existing-iso").unwrap();

        let error = IsoPipeline::run(&mut context, &TestIsoInspector)
            .expect_err("existing ISO must not be overwritten");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(context.state.squashfs.is_some());
        assert!(context.state.grub_config.is_some());
        assert!(context.state.iso_image.is_none());

        assert_eq!(
            fs::read(&context.config.output_iso).unwrap(),
            b"existing-iso"
        );

        assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".loom-iso-candidate-")
        }));
    }


    fn docker_fixture_package(
        base: &Path,
        cache: &Path,
        name: &str,
        depends: &str,
    ) {
        let package = base.join(format!("package-{name}"));
        let control = package.join("DEBIAN");

        fs::create_dir_all(&control).unwrap();

        fs::set_permissions(
            &package,
            fs::Permissions::from_mode(0o755),
        ).unwrap();

        fs::set_permissions(
            &control,
            fs::Permissions::from_mode(0o755),
        ).unwrap();

        let mut metadata = format!(
            "Package: {name}\nVersion: 1.0\nArchitecture: amd64\n\
             Maintainer: Loom Tests <tests@example.invalid>\n\
             Description: Synthetic Docker integration fixture\n"
        );

        if !depends.is_empty() {
            metadata.push_str(&format!("Depends: {depends}\n"));
        }

        fs::write(control.join("control"), metadata).unwrap();

        fs::set_permissions(
            control.join("control"),
            fs::Permissions::from_mode(0o644),
        ).unwrap();

        let archive = cache.join(format!("{name}_1.0_amd64.deb"));

        let output = std::process::Command::new("/usr/bin/dpkg-deb")
            .arg("--root-owner-group")
            .arg("--build")
            .arg(&package)
            .arg(&archive)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "Fixture construction failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        fs::set_permissions(
            archive,
            fs::Permissions::from_mode(0o644),
        ).unwrap();
    }

    fn docker_pipeline_fixture(
        base: &Path,
        flag: &str,
        complete: bool,
        include_verifier: bool,
    ) -> IsoContext {
        let mut context = create_test_context(base);

        let source = base.join("docker-payload");
        let appliance = source.join("opt/daia");
        let config = appliance.join("config");
        let library = appliance.join("lib");
        let cache = appliance.join("payload/packages/docker");

        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&cache).unwrap();

        fs::write(
            config.join("pragna.conf"),
            format!("DAIA_ENABLE_OLLAMA=\"false\"\n{flag}\n"),
        ).unwrap();

        if include_verifier {
            let verifier = library.join("docker-offline-verify.py");

            fs::write(
                &verifier,
                include_bytes!("../../../../../../runtime/lib/docker-offline-verify.py"),
            ).unwrap();

            fs::set_permissions(
                &verifier,
                fs::Permissions::from_mode(0o644),
            ).unwrap();
        }

        let status = context.config.rootfs.join("var/lib/dpkg/status");

        fs::create_dir_all(status.parent().unwrap()).unwrap();

        fs::write(
            &status,
            "Package: fixture-base\n\
             Status: install ok installed\n\
             Priority: optional\n\
             Section: misc\n\
             Installed-Size: 1\n\
             Maintainer: Loom Tests <tests@example.invalid>\n\
             Architecture: amd64\n\
             Version: 1.0\n\
             Description: Synthetic installed package\n\n",
        ).unwrap();

        if flag == "DAIA_ENABLE_DOCKER=\"true\"" {
            docker_fixture_package(
                base, &cache, "docker.io", "containerd",
            );

            docker_fixture_package(
                base, &cache, "docker-cli", "",
            );

            if complete {
                docker_fixture_package(
                    base, &cache, "containerd", "",
                );
            }
        }

        context.config.daia_payload_directory = Some(source);

        create_failing_mksquashfs(
            &context.config.mksquashfs_command,
        );

        context
    }

    fn assert_docker_gate(
        flag: &str,
        complete: bool,
        include_verifier: bool,
        expected_error: &str,
        preserve_existing: bool,
    ) {
        let temp = tempdir().unwrap();

        fs::set_permissions(
            temp.path(),
            fs::Permissions::from_mode(0o700),
        ).unwrap();

        let mut context = docker_pipeline_fixture(
            temp.path(), flag, complete, include_verifier,
        );

        let output = context.config.output_iso.clone();

        if preserve_existing {
            fs::create_dir_all(output.parent().unwrap()).unwrap();
            fs::write(&output, b"existing-iso").unwrap();
        }

        let status = context.config.rootfs.join("var/lib/dpkg/status");
        let original_status = fs::read(&status).unwrap();

        let error = IsoPipeline::run(
            &mut context, &TestIsoInspector,
        ).expect_err("Fixture pipeline must stop");

        let message = error.to_string();

        assert!(
            message.to_lowercase().contains(
                &expected_error.to_lowercase()
            ),
            "Expected error {expected_error:?}, got: {message}"
        );

        let staged = context.config.layout.daia_payload().join("opt/daia");

        assert!(
            staged.join("config/pragna.conf").is_file(),
            "Staged configuration missing"
        );

        assert_eq!(
            staged.join("lib/docker-offline-verify.py").is_file(),
            include_verifier,
            "Unexpected staged verifier presence"
        );

        if include_verifier {
            assert_eq!(
                fs::read(
                    staged.join("lib/docker-offline-verify.py")
                ).unwrap(),
                include_bytes!("../../../../../../runtime/lib/docker-offline-verify.py"),
                "Staged verifier content mismatch"
            );
        }

        assert!(context.state.squashfs.is_none());
        assert!(context.state.grub_config.is_none());
        assert!(context.state.iso_image.is_none());

        assert_eq!(fs::read(status).unwrap(), original_status);

        if preserve_existing {
            assert_eq!(fs::read(output).unwrap(), b"existing-iso");
        } else {
            assert!(!output.exists());
        }
    }

    #[test]
    fn docker_gate_accepts_complete_dependencies() {
        assert_docker_gate(
            "DAIA_ENABLE_DOCKER=\"true\"",
            true, true, "squashfs", false,
        );
    }

    #[test]
    fn docker_gate_rejects_missing_dependency() {
        assert_docker_gate(
            "DAIA_ENABLE_DOCKER=\"true\"",
            false, true,
            "Offline Docker dependency closure failed",
            false,
        );
    }

    #[test]
    fn docker_gate_accepts_disabled_docker() {
        assert_docker_gate(
            "DAIA_ENABLE_DOCKER=\"false\"",
            false, true, "squashfs", false,
        );
    }

    #[test]
    fn docker_gate_rejects_missing_verifier() {
        assert_docker_gate(
            "DAIA_ENABLE_DOCKER=\"true\"",
            true, false,
            "Docker offline verifier unavailable",
            false,
        );
    }

    #[test]
    fn docker_gate_rejects_invalid_configuration() {
        assert_docker_gate(
            "DAIA_ENABLE_DOCKER=\"invalid\"",
            false, true, "Invalid Docker flag", false,
        );
    }

    #[test]
    fn docker_gate_preserves_existing_iso_on_failure() {
        assert_docker_gate(
            "DAIA_ENABLE_DOCKER=\"true\"",
            false, true,
            "Offline Docker dependency closure failed",
            true,
        );
    }

    #[test]
    fn pipeline_populates_build_state() {
        let temp = tempdir().expect("temporary directory should be created");
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))
            .expect("temporary ISO workspace parent should be private");
        let mut context = create_test_context(temp.path());

        IsoPipeline::run(&mut context, &TestIsoInspector).expect("ISO pipeline should complete");

        assert!(context.state.metadata.is_some());
        assert!(context.state.kernel.is_some());
        assert!(context.state.initramfs.is_some());
        assert!(context.state.squashfs.is_some());
        assert!(context.state.grub_config.is_some());
        assert!(context.state.iso_image.is_some());
        assert_eq!(
            fs::read(context.state.kernel.as_ref().unwrap()).expect("kernel should be readable"),
            b"kernel"
        );

        assert_eq!(
            fs::read(context.state.initramfs.as_ref().unwrap())
                .expect("initramfs should be readable"),
            b"initramfs"
        );
    }
    #[test]
    fn inspection_failure_stops_pipeline() {
        let temp = tempdir().expect("temporary directory should be created");
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))
            .expect("temporary ISO workspace parent should be private");
        let mut context = create_test_context(temp.path());

        let error = IsoPipeline::run(&mut context, &FailingIsoInspector)
            .expect_err("inspection failure should stop pipeline");

        assert!(context.state.metadata.is_none());
        assert!(context.state.kernel.is_none());
        assert!(context.state.initramfs.is_none());
        assert!(context.state.squashfs.is_none());
        assert!(context.state.grub_config.is_none());
        assert!(context.state.iso_image.is_none());

        assert!(error.to_string().contains("inspection"));
    }
    #[test]
    fn squashfs_failure_stops_before_iso_creation() {
        let temp = tempdir().expect("temporary directory should be created");
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))
            .expect("temporary ISO workspace parent should be private");
        let mut context = create_test_context(temp.path());

        create_failing_mksquashfs(&context.config.mksquashfs_command);

        let error = IsoPipeline::run(&mut context, &TestIsoInspector)
            .expect_err("squashfs failure should stop pipeline");

        assert!(context.state.kernel.is_some());
        assert!(context.state.initramfs.is_some());

        assert!(context.state.squashfs.is_none());
        assert!(context.state.grub_config.is_none());
        assert!(context.state.iso_image.is_none());

        assert!(error.to_string().contains("mksquashfs"));
    }
    #[test]
    fn grub_rescue_failure_stops_pipeline() {
        let temp = tempdir().expect("temporary directory should be created");
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))
            .expect("temporary ISO workspace parent should be private");
        let mut context = create_test_context(temp.path());

        let failing_grub = temp.path().join("grub-mkrescue");
        create_failing_grub_mkrescue(&failing_grub);

        context.config.grub_mkrescue_command = failing_grub;

        let error = IsoPipeline::run(&mut context, &TestIsoInspector)
            .expect_err("grub-mkrescue failure should stop pipeline");

        assert!(context.state.kernel.is_some());
        assert!(context.state.initramfs.is_some());
        assert!(context.state.squashfs.is_some());
        assert!(context.state.grub_config.is_some());

        assert!(context.state.iso_image.is_none());

        assert!(error.to_string().contains("grub"));
    }
}
