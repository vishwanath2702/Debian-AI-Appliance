use model::{PackageManifest, PackageSelection, PackageSource};
use serde::Deserialize;

use crate::RegistryError;

/// Deserializes and validates one package-manifest YAML document.
#[allow(clippy::redundant_pub_crate)]
pub(crate) fn package_manifest_from_yaml(yaml: &str) -> Result<PackageManifest, RegistryError> {
    let manifest_dto = serde_yaml::from_str::<PackageManifestDto>(yaml)?;

    manifest_dto.try_into_package_manifest()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageManifestDto {
    name: String,
    packages: Vec<String>,
    #[serde(default)]
    backports: Vec<String>,
}

impl PackageManifestDto {
    fn try_into_package_manifest(self) -> Result<PackageManifest, RegistryError> {
        let name = validated_value(&self.name, "manifest name")?;

        if self.packages.is_empty() && self.backports.is_empty() {
            return Err(RegistryError::InvalidPackageManifest(
                "manifest must contain at least one package".to_owned(),
            ));
        }

        let packages = self
            .packages
            .into_iter()
            .map(|package| validated_value(&package, "package name"))
            .collect::<Result<Vec<_>, _>>()?;

        let backports = self
            .backports
            .into_iter()
            .map(|package| {
                validated_value(&package, "backports package name")
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut seen = std::collections::HashSet::new();

        for package in &backports {
            if PackageSelection::new(
                package.as_str(),
                PackageSource::Backports,
            )
            .is_err()
            {
                return Err(RegistryError::InvalidPackageManifest(
                    format!("invalid backports package name: {package}"),
                ));
            }

            if packages.contains(package) {
                return Err(RegistryError::InvalidPackageManifest(
                    format!("package declared in stable and backports: {package}"),
                ));
            }

            if !seen.insert(package) {
                return Err(RegistryError::InvalidPackageManifest(
                    format!("duplicate backports package: {package}"),
                ));
            }
        }

        let selections = backports
            .into_iter()
            .map(|package| {
                PackageSelection::new(package, PackageSource::Backports)
                    .map_err(|message| {
                        RegistryError::InvalidPackageManifest(message.to_owned())
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;

        PackageManifest::new(name, packages)
            .with_backports(selections)
            .map_err(|message| {
                RegistryError::InvalidPackageManifest(message.to_owned())
            })
    }
}

fn validated_value(value: &str, field_name: &str) -> Result<String, RegistryError> {
    let value = value.trim();

    if value.is_empty() {
        return Err(RegistryError::InvalidPackageManifest(format!(
            "{field_name} must not be empty"
        )));
    }

    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use crate::RegistryError;

    use super::package_manifest_from_yaml;

    #[test]
    fn parses_package_manifest_yaml() {
        let manifest = package_manifest_from_yaml(
            r"
name: desktop
packages:
  - gnome-shell
  - gdm3
",
        )
        .expect("package manifest should parse");

        assert_eq!(manifest.name(), "desktop");
        assert_eq!(
            manifest.packages(),
            &["gnome-shell".to_owned(), "gdm3".to_owned()]
        );
    }

    #[test]
    fn trims_manifest_and_package_names() {
        let manifest = package_manifest_from_yaml(
            r#"
name: " desktop "
packages:
  - " gnome-shell "
"#,
        )
        .expect("package manifest should parse");

        assert_eq!(manifest.name(), "desktop");
        assert_eq!(manifest.packages(), &["gnome-shell".to_owned()]);
    }

    #[test]
    fn rejects_empty_manifest_name() {
        let error = package_manifest_from_yaml(
            r#"
name: " "
packages:
  - gnome-shell
"#,
        )
        .expect_err("empty manifest name should fail");

        assert!(matches!(
            error,
            RegistryError::InvalidPackageManifest(message)
                if message == "manifest name must not be empty"
        ));
    }

    #[test]
    fn rejects_empty_package_collection() {
        let error = package_manifest_from_yaml(
            r"
name: desktop
packages: []
",
        )
        .expect_err("empty package collection should fail");

        assert!(matches!(
            error,
            RegistryError::InvalidPackageManifest(message)
                if message == "manifest must contain at least one package"
        ));
    }

    #[test]
    fn rejects_empty_package_name() {
        let error = package_manifest_from_yaml(
            r#"
name: desktop
packages:
  - " "
"#,
        )
        .expect_err("empty package name should fail");

        assert!(matches!(
            error,
            RegistryError::InvalidPackageManifest(message)
                if message == "package name must not be empty"
        ));
    }

    #[test]
    fn accepts_explicit_empty_backports_list() {
        let manifest = package_manifest_from_yaml(
            "name: desktop\npackages: [bluez]\nbackports: []\n",
        )
        .expect("empty backports list should preserve stable behavior");

        assert_eq!(manifest.packages(), &["bluez".to_owned()]);
    }

    #[test]
    fn propagates_backports_through_registry() {
        let repository = crate::PackageRepository::from_yaml_str(
            "name: desktop\npackages: [bluez]\nbackports: [firmware-iwlwifi]\n",
        )
        .expect("valid mixed package manifest");

        let manifest = repository.manifest("desktop").unwrap();

        assert_eq!(manifest.packages(), &["bluez".to_owned()]);
        assert_eq!(manifest.backports().len(), 1);
        assert_eq!(manifest.backports()[0].name(), "firmware-iwlwifi");
        assert_eq!(
            manifest.backports()[0].source(),
            model::PackageSource::Backports,
        );
    }

    #[test]
    fn accepts_backports_only_manifest() {
        let manifest = package_manifest_from_yaml(
            "name: desktop\npackages: []\nbackports: [firmware-iwlwifi]\n",
        )
        .unwrap();

        assert!(manifest.packages().is_empty());
        assert_eq!(manifest.backports().len(), 1);
    }

    #[test]
    fn rejects_stable_backports_overlap() {
        let error = package_manifest_from_yaml(
            "name: desktop\npackages: [bluez]\nbackports: [bluez]\n",
        )
        .expect_err("overlapping package sources must fail");

        assert!(matches!(
            error,
            RegistryError::InvalidPackageManifest(message)
                if message.contains("stable and backports")
        ));
    }

    #[test]
    fn rejects_duplicate_backports_packages() {
        let error = package_manifest_from_yaml(
            "name: desktop\npackages: [bluez]\nbackports: [linux-image-amd64, linux-image-amd64]\n",
        )
        .expect_err("duplicate backports entries must fail");

        assert!(matches!(
            error,
            RegistryError::InvalidPackageManifest(message)
                if message.contains("duplicate backports package")
        ));
    }

    #[test]
    fn rejects_unsafe_backports_package_selectors() {
        for package in [
            "--allow-unauthenticated",
            "linux-image-amd64/testing",
            "linux-image-amd64=1.0",
            "linux-image-amd64:amd64",
            "../package",
            "BadPackage",
            "a",
        ] {
            let yaml = format!(
                "name: desktop\npackages: [bluez]\nbackports: ['{package}']\n"
            );

            let error = package_manifest_from_yaml(&yaml)
                .expect_err("unsafe package selector must fail");

            assert!(matches!(
                error,
                RegistryError::InvalidPackageManifest(message)
                    if message.contains("invalid backports package name")
            ));
        }
    }

    #[test]
    fn rejects_unknown_fields() {
        let error = package_manifest_from_yaml(
            r"
name: desktop
packages:
  - gnome-shell
description: desktop packages
",
        )
        .expect_err("unknown field should fail");

        assert!(matches!(error, RegistryError::Parse(_)));
    }
}
