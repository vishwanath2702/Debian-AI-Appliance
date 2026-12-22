use std::{collections::HashSet, fs, path::Path};

use model::PackageManifest;

use crate::{RegistryError, package_manifest::package_manifest_from_yaml};

/// Collection of package manifests known to the DAIA engine.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PackageRepository {
    manifests: Vec<PackageManifest>,
}

impl PackageRepository {
    /// Creates an empty package repository.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            manifests: Vec::new(),
        }
    }

    /// Creates a repository from an existing collection of package manifests.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::DuplicatePackageManifest`] if two manifests use
    /// the same name.
    pub fn from_manifests(manifests: Vec<PackageManifest>) -> Result<Self, RegistryError> {
        let mut names = HashSet::new();

        for manifest in &manifests {
            if !names.insert(manifest.name().to_owned()) {
                return Err(RegistryError::DuplicatePackageManifest(
                    manifest.name().to_owned(),
                ));
            }
        }

        Ok(Self { manifests })
    }

    /// Creates a repository from one package-manifest YAML document.
    ///
    /// # Errors
    ///
    /// Returns a [`RegistryError`] if the YAML cannot be parsed or the package
    /// manifest contains invalid data.
    pub fn from_yaml_str(yaml: &str) -> Result<Self, RegistryError> {
        let manifest = package_manifest_from_yaml(yaml)?;

        Self::from_manifests(vec![manifest])
    }

    /// Creates a repository from one package-manifest YAML file.
    ///
    /// # Errors
    ///
    /// Returns a [`RegistryError`] if the file cannot be read, the YAML cannot
    /// be parsed, or the package manifest contains invalid data.
    pub fn from_yaml_file(path: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let yaml = fs::read_to_string(path)?;

        Self::from_yaml_str(&yaml)
    }

    /// Creates a repository from all package-manifest YAML files in a directory.
    ///
    /// Files ending in `.yaml` or `.yml` are loaded. All other files are
    /// ignored.
    ///
    /// # Errors
    ///
    /// Returns a [`RegistryError`] if the directory cannot be read, a manifest
    /// file cannot be read, the YAML cannot be parsed, a manifest is invalid, or
    /// two manifests use the same name.
    pub fn from_directory(path: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let mut manifests = Vec::new();

        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let path = entry.path();

            if !path.is_file() {
                continue;
            }

            let Some(extension) = path.extension() else {
                continue;
            };

            if extension != "yaml" && extension != "yml" {
                continue;
            }

            let repository = Self::from_yaml_file(&path)?;

            manifests.extend(repository.manifests);
        }

        Self::from_manifests(manifests)
    }

    /// Returns every package manifest in the repository.
    #[must_use]
    pub fn manifests(&self) -> &[PackageManifest] {
        &self.manifests
    }

    /// Finds a package manifest by name.
    #[must_use]
    pub fn manifest(&self, name: &str) -> Option<&PackageManifest> {
        self.manifests
            .iter()
            .find(|manifest| manifest.name() == name)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn manifest_for_realization(
        &self,
        realization: &model::PackageManifestRealization,
    ) -> Option<&PackageManifest> {
        self.manifest(realization.package_manifest())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use model::PackageManifest;

    use crate::RegistryError;

    use super::PackageRepository;

    const DESKTOP_MANIFEST_YAML: &str = r"
name: desktop
packages:
  - gnome-shell
  - gdm3
";

    const SSH_MANIFEST_YAML: &str = r"
name: ssh
packages:
  - openssh-server
";
    #[test]
    fn repository_package_manifest_directory_contains_desktop_manifest() {
        let manifest_directory =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/package-manifests");

        let repository = PackageRepository::from_directory(manifest_directory)
            .expect("repository package-manifest directory should load");

        let manifest = repository
            .manifest("desktop")
            .expect("desktop package manifest should exist");

        assert_eq!(manifest.name(), "desktop");
        assert_eq!(
            manifest.packages(),
            &[
                "live-boot".to_owned(),
                "live-config".to_owned(),
                "systemd-sysv".to_owned(),
                "systemd-timesyncd".to_owned(),
                "systemd-zram-generator".to_owned(),
                "tzdata".to_owned(),
                "locales-all".to_owned(),
                "apparmor".to_owned(),
                "apparmor-utils".to_owned(),
                "nftables".to_owned(),
                "intel-microcode".to_owned(),
                "firmware-intel-graphics".to_owned(),
                "linux-image-amd64".to_owned(),
                "linux-headers-amd64".to_owned(),
                "initramfs-tools".to_owned(),
                "xserver-xorg".to_owned(),
                "task-kde-desktop".to_owned(),
                "kwin-x11".to_owned(),
                "kwin-wayland".to_owned(),
                "xwayland".to_owned(),
                "xdg-desktop-portal-kde".to_owned(),
                "kdialog".to_owned(),
                "qdbus-qt6".to_owned(),
                "python3".to_owned(),
                "python3-pyqt6".to_owned(),
                "pkexec".to_owned(),
                "ntfs-3g".to_owned(),
                "konsole".to_owned(),
                "dolphin".to_owned(),
                "kate".to_owned(),
                "kde-spectacle".to_owned(),
                "firefox-esr".to_owned(),
                "spice-vdagent".to_owned(),
                "okular".to_owned(),
                "libreoffice-writer".to_owned(),
                "libreoffice-calc".to_owned(),
                "libreoffice-impress".to_owned(),
                "libreoffice-draw".to_owned(),
                "libreoffice-kf6".to_owned(),
                "libreoffice-help-en-us".to_owned(),
                "pdfarranger".to_owned(),
                "hunspell-en-us".to_owned(),
                "fonts-liberation2".to_owned(),
                "fonts-crosextra-carlito".to_owned(),
                "fonts-crosextra-caladea".to_owned(),
                "fonts-noto-core".to_owned(),
                "fonts-knda".to_owned(),
                "fonts-deva".to_owned(),
                "pipewire".to_owned(),
                "pipewire-pulse".to_owned(),
                "wireplumber".to_owned(),
                "libspa-0.2-bluetooth".to_owned(),
                "bluez".to_owned(),
                "bluedevil".to_owned(),
                "plasma-pa".to_owned(),
                "alsa-utils".to_owned(),
                "nano".to_owned(),
                "vim".to_owned(),
                "less".to_owned(),
                "bash-completion".to_owned(),
                "file".to_owned(),
                "util-linux".to_owned(),
                "zstd".to_owned(),
                "ca-certificates".to_owned(),
                "curl".to_owned(),
                "wget".to_owned(),
                "rsync".to_owned(),
                "openssh-client".to_owned(),
                "openssh-server".to_owned(),
                "fdisk".to_owned(),
                "iproute2".to_owned(),
                "iputils-ping".to_owned(),
                "bind9-dnsutils".to_owned(),
                "firmware-iwlwifi".to_owned(),
                "wpasupplicant".to_owned(),
                "iw".to_owned(),
                "rfkill".to_owned(),
                "wireless-regdb".to_owned(),
                "unzip".to_owned(),
                "zip".to_owned(),
                "p7zip-full".to_owned(),
                "git".to_owned(),
                "lsof".to_owned(),
                "htop".to_owned(),
                "pciutils".to_owned(),
                "usbutils".to_owned(),
                "nvidia-detect".to_owned(),
                "xdg-utils".to_owned(),
                "network-manager".to_owned(),
                "network-manager-gnome".to_owned(),
                "plasma-nm".to_owned(),
            ]
        );
    }
    #[test]
    fn resolves_package_manifest_realization() {
        let repository = PackageRepository::from_manifests(vec![PackageManifest::new(
            "desktop",
            vec!["gdm3".to_owned()],
        )])
        .expect("valid package repository");
        let realization = model::PackageManifestRealization::new("desktop");

        let manifest = repository
            .manifest_for_realization(&realization)
            .expect("package manifest realization should resolve");

        assert_eq!(manifest.name(), "desktop");
        assert_eq!(manifest.packages(), &["gdm3".to_owned()]);
    }

    #[test]
    fn missing_package_manifest_realization_does_not_resolve() {
        let repository = PackageRepository::new();
        let realization = model::PackageManifestRealization::new("desktop");

        assert!(repository.manifest_for_realization(&realization).is_none());
    }

    #[test]
    fn new_repository_is_empty() {
        let repository = PackageRepository::new();

        assert!(repository.manifests().is_empty());
    }

    #[test]
    fn repository_can_be_created_from_manifests() {
        let manifest = PackageManifest::new("desktop", vec!["gnome-shell".to_owned()]);

        let repository = PackageRepository::from_manifests(vec![manifest.clone()])
            .expect("valid package repository");

        assert_eq!(repository.manifests(), &[manifest]);
    }

    #[test]
    fn duplicate_manifest_names_are_rejected() {
        let manifests = vec![
            PackageManifest::new("desktop", vec!["gnome-shell".to_owned()]),
            PackageManifest::new("desktop", vec!["gdm3".to_owned()]),
        ];

        let error = PackageRepository::from_manifests(manifests)
            .expect_err("duplicate manifest names should fail");

        assert!(matches!(
            error,
            RegistryError::DuplicatePackageManifest(name)
                if name == "desktop"
        ));
    }

    #[test]
    fn repository_can_be_created_from_yaml() {
        let repository = PackageRepository::from_yaml_str(DESKTOP_MANIFEST_YAML)
            .expect("package manifest YAML should load");

        let manifest = repository
            .manifest("desktop")
            .expect("desktop manifest should exist");

        assert_eq!(
            manifest.packages(),
            &["gnome-shell".to_owned(), "gdm3".to_owned()]
        );
    }

    #[test]
    fn directory_loads_multiple_package_manifests() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");

        fs::write(directory.path().join("desktop.yaml"), DESKTOP_MANIFEST_YAML)
            .expect("desktop manifest YAML should be written");

        fs::write(directory.path().join("ssh.yml"), SSH_MANIFEST_YAML)
            .expect("SSH manifest YAML should be written");

        let repository = PackageRepository::from_directory(directory.path())
            .expect("package-manifest directory should load");

        assert_eq!(repository.manifests().len(), 2);
        assert!(repository.manifest("desktop").is_some());
        assert!(repository.manifest("ssh").is_some());
    }

    #[test]
    fn manifest_returns_none_for_unknown_name() {
        let repository = PackageRepository::from_yaml_str(DESKTOP_MANIFEST_YAML)
            .expect("package manifest YAML should load");

        assert!(repository.manifest("does-not-exist").is_none());
    }

    #[test]
    fn malformed_manifest_in_directory_returns_parse_error() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");

        fs::write(
            directory.path().join("desktop.yaml"),
            "name: desktop\npackages: [",
        )
        .expect("malformed YAML should be written");

        let error = PackageRepository::from_directory(directory.path())
            .expect_err("invalid YAML should fail");

        assert!(matches!(error, RegistryError::Parse(_)));
    }

    #[test]
    fn missing_directory_returns_io_error() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");

        let path = directory.path().join("does-not-exist");

        let error =
            PackageRepository::from_directory(path).expect_err("missing directory should fail");

        assert!(matches!(error, RegistryError::Io(_)));
    }

    #[test]
    fn non_yaml_files_are_ignored() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");

        fs::write(directory.path().join("README.md"), "# Example")
            .expect("README should be written");

        fs::write(directory.path().join("desktop.yaml"), DESKTOP_MANIFEST_YAML)
            .expect("desktop manifest YAML should be written");

        let repository =
            PackageRepository::from_directory(directory.path()).expect("directory should load");

        assert_eq!(repository.manifests().len(), 1);
        assert!(repository.manifest("desktop").is_some());
    }

    #[test]
    fn empty_directory_creates_empty_repository() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");

        let repository = PackageRepository::from_directory(directory.path())
            .expect("empty directory should load");

        assert!(repository.manifests().is_empty());
    }
}
