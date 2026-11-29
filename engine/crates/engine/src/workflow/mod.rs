//! Appliance build workflows.

mod iso;
mod rootfs_verification;

pub use iso::IsoWorkflow;

/// Verifies a desktop rootfs without bootstrapping or ISO packaging.
///
/// # Errors
///
/// Returns an I/O error when required packages or firmware are missing.
pub fn verify_desktop_rootfs(
    rootfs: &std::path::Path,
    package_repository: &registry::PackageRepository,
) -> std::io::Result<()> {
    let manifest = package_repository.manifest("desktop").ok_or_else(|| {
        std::io::Error::other("rootfs verification failed: desktop package manifest missing")
    })?;

    let required: Vec<&str> = manifest.package_names().collect();

    rootfs_verification::verify_installed_packages(rootfs, &required)?;
    rootfs_verification::verify_intel_8265_firmware(rootfs)
}

#[cfg(test)]
mod backports_rootfs_tests {
    use super::verify_desktop_rootfs;
    use registry::PackageRepository;
    use std::{fs, time::{SystemTime, UNIX_EPOCH}};

    #[test]
    fn standalone_verification_requires_backports_packages() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let root = std::env::temp_dir().join(format!(
            "loom-backports-rootfs-{}-{unique}",
            std::process::id(),
        ));

        let dpkg = root.join("var/lib/dpkg");
        let firmware = root.join("usr/lib/firmware");

        fs::create_dir_all(&dpkg).unwrap();
        fs::create_dir_all(&firmware).unwrap();

        let repository = PackageRepository::from_yaml_str(
            "name: desktop\npackages: [bluez]\nbackports: [firmware-iwlwifi]\n",
        )
        .unwrap();

        fs::write(
            firmware.join("iwlwifi-8265-36.ucode"),
            b"firmware fixture",
        )
        .unwrap();

        let stable_status =
            "Package: bluez\nStatus: install ok installed\n\n";

        fs::write(
            dpkg.join("status"),
            stable_status,
        )
        .unwrap();

        let missing = verify_desktop_rootfs(&root, &repository);

        let complete_status = format!(
            "{stable_status}Package: firmware-iwlwifi\nStatus: install ok installed\n\n"
        );

        fs::write(
            dpkg.join("status"),
            complete_status,
        )
        .unwrap();

        let complete = verify_desktop_rootfs(&root, &repository);

        fs::remove_dir_all(&root).unwrap();

        assert!(
            missing.unwrap_err().to_string().contains("firmware-iwlwifi")
        );

        assert!(complete.is_ok());
    }
}
