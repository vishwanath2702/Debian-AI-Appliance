//! APT-based package installation.

use crate::PackageInstaller;
use std::{
    cell::Cell,
    error::Error,
    fmt::{self, Display, Formatter},
    io,
    path::Path,
};

/// Error returned when APT package installation fails.
#[derive(Debug)]
pub enum AptInstallerError {
    /// The installer command could not be started or completed.
    Io(io::Error),

    /// The installer command exited unsuccessfully.
    CommandFailed(std::process::ExitStatus),
}
impl Display for AptInstallerError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "failed to execute APT command: {error}"),
            Self::CommandFailed(status) => {
                write!(formatter, "APT command exited unsuccessfully: {status}")
            }
        }
    }
}

impl Error for AptInstallerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::CommandFailed(_) => None,
        }
    }
}
impl From<io::Error> for AptInstallerError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Installs packages using APT.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AptInstaller {
    updated: Cell<bool>,
    use_sudo: bool,
}

impl Default for AptInstaller {
    fn default() -> Self {
        Self::new()
    }
}

impl AptInstaller {
    /// Creates an APT package installer that elevates through sudo.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            updated: Cell::new(false),
            use_sudo: true,
        }
    }

    /// Creates an APT package installer for an already-privileged process.
    #[must_use]
    pub const fn new_unprivileged() -> Self {
        Self {
            updated: Cell::new(false),
            use_sudo: false,
        }
    }

    fn update_initramfs_command_args() -> Vec<String> {
        vec![
            String::from("update-initramfs"),
            String::from("-u"),
            String::from("-k"),
            String::from("all"),
        ]
    }
    fn update_command_args() -> Vec<String> {
        vec![
            String::from("/usr/bin/env"),
            String::from("DEBIAN_FRONTEND=noninteractive"),
            String::from("DEBIAN_PRIORITY=critical"),
            String::from("LC_ALL=C"),
            String::from("apt-get"),
            String::from("update"),
        ]
    }

    fn install_command_args(packages: &[String]) -> Vec<String> {
        let mut args = vec![
            String::from("/usr/bin/env"),
            String::from("DEBIAN_FRONTEND=noninteractive"),
            String::from("DEBIAN_PRIORITY=critical"),
            String::from("LC_ALL=C"),
            String::from("apt-get"),
            String::from("install"),
            String::from("--yes"),
            String::from("--no-install-recommends"),
        ];
        args.extend(packages.iter().cloned());

        args
    }

    fn backports_source_args() -> Vec<String> {
        let script = r#"
set -eu
umask 022

grep -Fxq 'ID=debian' /etc/os-release
grep -Fxq 'VERSION_CODENAME=trixie' /etc/os-release

keyring=/usr/share/keyrings/debian-archive-keyring.pgp
directory=/etc/apt/sources.list.d
destination="$directory/loom-backports.sources"

test -f "$keyring"
test ! -L "$keyring"
test -r "$keyring"
test "$(stat -c '%u:%g:%a:%h' "$keyring")" = '0:0:644:1'

test -d "$directory"
test ! -L "$directory"
test "$(stat -c '%u:%g:%a' "$directory")" = '0:0:755'

contents='Types: deb
URIs: https://deb.debian.org/debian
Suites: trixie-backports
Components: main contrib non-free non-free-firmware
Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp
Check-Valid-Until: yes
Allow-Insecure: no
Allow-Weak: no
Allow-Downgrade-To-Insecure: no'

test ! -L "$destination"

if test -e "$destination"; then
    test -f "$destination"
    test "$(stat -c '%u:%g:%a:%h' "$destination")" = '0:0:644:1'
    printf '%s\n' "$contents" | cmp -s - "$destination"
else
    (
        set -C
        printf '%s\n' "$contents" > "$destination"
    )
fi
"#;

        vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
        ]
    }

    fn strict_apt_args(mut args: Vec<String>) -> Vec<String> {
        let options = [
            "-o",
            "APT::Get::AllowUnauthenticated=false",
            "-o",
            "Acquire::AllowInsecureRepositories=false",
            "-o",
            "Acquire::AllowWeakRepositories=false",
            "-o",
            "Acquire::AllowDowngradeToInsecureRepositories=false",
            "-o",
            "Acquire::Check-Valid-Until=true",
        ];

        // The existing command prefix is env, three assignments and apt-get.
        args.splice(5..5, options.into_iter().map(String::from));

        args
    }

    fn backports_update_args() -> Vec<String> {
        let mut args = Self::strict_apt_args(Self::update_command_args());
        args.push("--error-on=any".to_owned());
        args
    }

    fn backports_install_args(
        manifest: &model::PackageManifest,
    ) -> Result<Vec<String>, AptInstallerError> {
        manifest.validate_backports().map_err(|message| {
            io::Error::new(io::ErrorKind::InvalidInput, message)
        })?;

        if manifest.backports().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no explicit Backports selections",
            )
            .into());
        }

        let mut packages = manifest.packages().to_vec();

        packages.extend(
            manifest
                .backports()
                .iter()
                .map(|package| {
                    format!("{}/trixie-backports", package.name())
                }),
        );

        let mut args = Self::install_command_args(&packages);

        // Do not permit dependency resolution to remove installed packages.
        args.insert(6, "--no-remove".to_owned());

        Ok(Self::strict_apt_args(args))
    }

    fn backports_version_verify_args(
        manifest: &model::PackageManifest,
    ) -> Vec<String> {
        let script = r#"
set -eu
export LC_ALL=C

test "$#" -gt 0

for package in "$@"; do
    record=$(/usr/bin/dpkg-query -W -f='${Status}\t${Version}\n' "$package")

    version=$(printf '%s\n' "$record" |
        /usr/bin/awk -F '\t' '
            NR == 1 && NF == 2 && $1 == "install ok installed" {
                version = $2
            }
            END {
                if (NR != 1 || version == "") exit 1
                print version
            }
        ')

    rows=$(/usr/bin/apt-cache madison "$package")

    if ! printf '%s\n' "$rows" |
        /usr/bin/awk -F '|' -v expected="$version" '
            {
                version = $2
                origin = $3

                gsub(/^[[:space:]]+|[[:space:]]+$/, "", version)
                gsub(/^[[:space:]]+|[[:space:]]+$/, "", origin)

                if (("v" version) == ("v" expected) &&
                    origin ~ /^https:\/\/deb[.]debian[.]org\/debian\/?[[:space:]]+trixie-backports\//) {
                    matched = 1
                }
            }
            END {
                if (!matched) exit 1
            }
        '
    then
        printf '%s\n' "Backports version verification failed: $package ($version)" >&2
        exit 1
    fi

    printf '%s\n' "BACKPORTS_INSTALLED_VERSION_MATCH=$package:$version"
done
"#;

        let mut args = vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            "loom-backports-version-verify".to_owned(),
        ];

        args.extend(
            manifest
                .backports()
                .iter()
                .map(|selection| selection.name().to_owned()),
        );

        args
    }

    fn verify_backports_root(rootfs: &Path) -> Result<(), AptInstallerError> {
        use std::os::unix::fs::MetadataExt;

        let canonical = rootfs.canonicalize()?;

        let target = std::fs::metadata(&canonical)?;
        let host = std::fs::metadata("/")?;

        if !target.is_dir()
            || canonical == Path::new("/")
            || (target.dev() == host.dev() && target.ino() == host.ino())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Backports installation requires a separate target rootfs",
            )
            .into());
        }

        Ok(())
    }

    fn run_in_rootfs(&self, rootfs: &Path, args: &[String]) -> Result<(), AptInstallerError> {
        let mut command;

        if self.use_sudo {
            command = std::process::Command::new("sudo");
            command.arg("/usr/sbin/chroot");
        } else {
            command = std::process::Command::new("/usr/sbin/chroot");
        }

        let status = command.arg(rootfs).args(args).status()?;

        if !status.success() {
            return Err(AptInstallerError::CommandFailed(status));
        }

        Ok(())
    }

    fn update_once(&self, rootfs: &Path) -> Result<(), AptInstallerError> {
        if self.updated.get() {
            return Ok(());
        }

        let args = Self::update_command_args();
        self.run_in_rootfs(rootfs, &args)?;
        self.updated.set(true);

        Ok(())
    }
}

impl PackageInstaller for AptInstaller {
    fn install_manifest(
        &self,
        rootfs: &Path,
        manifest: &model::PackageManifest,
    ) -> Result<(), AptInstallerError> {
        if manifest.backports().is_empty() {
            return self.install(rootfs, manifest.packages());
        }

        let install_args = Self::backports_install_args(manifest)?;

        Self::verify_backports_root(rootfs)?;

        self.run_in_rootfs(
            rootfs,
            &Self::backports_source_args(),
        )?;

        // Backports must be authenticated and refreshed, even when a previous
        // stable manifest has already caused an APT update.
        self.run_in_rootfs(
            rootfs,
            &Self::backports_update_args(),
        )?;

        self.updated.set(true);

        self.run_in_rootfs(rootfs, &install_args)?;

        self.run_in_rootfs(
            rootfs,
            &Self::backports_version_verify_args(manifest),
        )?;

        self.run_in_rootfs(
            rootfs,
            &Self::update_initramfs_command_args(),
        )?;

        Ok(())
    }

    fn install(&self, rootfs: &Path, packages: &[String]) -> Result<(), AptInstallerError> {
        self.update_once(rootfs)?;

        let args = Self::install_command_args(packages);
        self.run_in_rootfs(rootfs, &args)?;

        let initramfs_args = Self::update_initramfs_command_args();
        self.run_in_rootfs(rootfs, &initramfs_args)?;

        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::AptInstaller;

    #[test]
    fn builds_expected_update_initramfs_command_arguments() {
        let args = AptInstaller::update_initramfs_command_args();

        assert_eq!(
            args,
            vec![
                String::from("update-initramfs"),
                String::from("-u"),
                String::from("-k"),
                String::from("all"),
            ]
        );
    }

    #[test]
    fn builds_expected_update_command_arguments() {
        let args = AptInstaller::update_command_args();

        assert_eq!(
            args,
            vec![
                String::from("/usr/bin/env"),
                String::from("DEBIAN_FRONTEND=noninteractive"),
                String::from("DEBIAN_PRIORITY=critical"),
                String::from("LC_ALL=C"),
                String::from("apt-get"),
                String::from("update")
            ]
        );
    }

    #[test]
    fn builds_expected_install_command_arguments() {
        let packages = vec![String::from("vim"), String::from("curl")];

        let args = AptInstaller::install_command_args(&packages);

        assert_eq!(
            args,
            vec![
                String::from("/usr/bin/env"),
                String::from("DEBIAN_FRONTEND=noninteractive"),
                String::from("DEBIAN_PRIORITY=critical"),
                String::from("LC_ALL=C"),
                String::from("apt-get"),
                String::from("install"),
                String::from("--yes"),
                String::from("--no-install-recommends"),
                String::from("vim"),
                String::from("curl"),
            ]
        );
    }
}

#[cfg(test)]
mod backports_apt_tests {
    use super::AptInstaller;
    use model::{PackageManifest, PackageSelection, PackageSource};
    use std::path::Path;

    fn mixed_manifest() -> PackageManifest {
        let selection = PackageSelection::new(
            "firmware-iwlwifi",
            PackageSource::Backports,
        )
        .unwrap();

        PackageManifest::new(
            "desktop",
            vec!["bluez".to_owned()],
        )
        .with_backports(vec![selection])
        .unwrap()
    }

    #[test]
    fn backports_install_selects_only_explicit_packages() {
        let args = AptInstaller::backports_install_args(
            &mixed_manifest(),
        )
        .unwrap();

        assert!(args.ends_with(&[
            "bluez".to_owned(),
            "firmware-iwlwifi/trixie-backports".to_owned(),
        ]));

        assert!(!args.iter().any(|arg| arg == "-t"));
        assert!(!args.iter().any(|arg| arg == "--target-release"));
        assert!(args.iter().any(|arg| arg == "--no-remove"));
        assert!(args.iter().any(|arg| {
            arg == "APT::Get::AllowUnauthenticated=false"
        }));
    }

    #[test]
    fn backports_update_fails_on_repository_errors() {
        let args = AptInstaller::backports_update_args();

        assert!(args.iter().any(|arg| arg == "--error-on=any"));
        assert!(args.iter().any(|arg| {
            arg == "Acquire::AllowInsecureRepositories=false"
        }));
    }

    #[test]
    fn source_is_fixed_to_authenticated_debian_backports() {
        let args = AptInstaller::backports_source_args();

        assert_eq!(args[0], "/bin/sh");
        assert_eq!(args[1], "-c");

        assert!(args[2].contains("Suites: trixie-backports"));
        assert!(args[2].contains("URIs: https://deb.debian.org/debian"));
        assert!(args[2].contains(
            "Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp"
        ));
        assert!(args[2].contains("Allow-Insecure: no"));
        assert!(!args[2].contains("Trusted: yes"));
    }

    #[test]
    fn backports_helper_rejects_stable_only_manifest() {
        let manifest = PackageManifest::new(
            "desktop",
            vec!["bluez".to_owned()],
        );

        assert!(AptInstaller::backports_install_args(&manifest).is_err());
    }

    #[test]
    fn backports_rejects_host_root() {
        assert!(AptInstaller::verify_backports_root(Path::new("/")).is_err());
    }
}

#[cfg(test)]
mod backports_version_contract_tests {
    use super::AptInstaller;
    use model::{PackageManifest, PackageSelection, PackageSource};

    #[test]
    fn installed_version_verifier_receives_only_backports_names() {
        let selection = PackageSelection::new(
            "firmware-iwlwifi",
            PackageSource::Backports,
        )
        .unwrap();

        let manifest = PackageManifest::new(
            "desktop",
            vec!["bluez".to_owned()],
        )
        .with_backports(vec![selection])
        .unwrap();

        let args = AptInstaller::backports_version_verify_args(
            &manifest,
        );

        assert_eq!(args[0], "/bin/sh");
        assert_eq!(args[1], "-c");
        assert_eq!(args[3], "loom-backports-version-verify");
        assert_eq!(args[4..], ["firmware-iwlwifi"]);
        assert!(args[2].contains("dpkg-query"));
        assert!(args[2].contains("apt-cache madison"));
        assert!(args[2].contains("trixie-backports"));
    }
}
