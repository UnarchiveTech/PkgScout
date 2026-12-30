use std::{
    fmt,
    fmt::Display,
    io::{StdoutLock, Write as IoWrite},
};

use anstream::AutoStream;
use owo_colors::OwoColorize;
pub use url::Url;
use winget_types::{
    Manifest, PackageIdentifier, PackageVersion, VersionManifest,
    installer::InstallerManifest,
    locale::{DefaultLocaleManifest, LocaleManifest},
    url::{PackageUrl, ReleaseNotesUrl},
};

use crate::engine::{
    github::{
        client::GitHubValues,
        utils::{
            PackagePath,
            pull_request::{Change, Changes},
        },
    },
    traits::LocaleExt,
};

pub mod manifest;
pub(crate) mod url;

pub struct Manifests {
    pub installer: InstallerManifest,
    pub default_locale: DefaultLocaleManifest,
    pub locales: Vec<LocaleManifest>,
    pub version: VersionManifest,
}

impl Manifests {
    /// Returns the package identifier for this package, retrieved from the
    /// version manifest.
    #[must_use]
    #[inline]
    pub fn package_identifier(&self) -> &PackageIdentifier {
        self.version.package_identifier()
    }

    /// Returns the package version for this package, retrieved from the
    /// version manifest.
    #[must_use]
    #[inline]
    pub fn package_version(&self) -> &PackageVersion {
        self.version.package_version()
    }

    pub fn create(
        &self,
        identifier: &PackageIdentifier,
        version: &PackageVersion,
        created_with: Option<&str>,
    ) -> Changes {
        let package_path = PackagePath::new(identifier, Some(version), None);

        let mut path_content_map = vec![
            Change::new(
                format!("{package_path}/{identifier}.installer.yaml"),
                &self.installer,
                created_with,
            ),
            Change::new(
                format!(
                    "{package_path}/{identifier}.locale.{}.yaml",
                    self.version.default_locale()
                ),
                &self.default_locale,
                created_with,
            ),
        ];

        for locale_manifest in &self.locales {
            path_content_map.push(Change::new(
                format!(
                    "{package_path}/{identifier}.locale.{}.yaml",
                    locale_manifest.package_locale
                ),
                locale_manifest,
                created_with,
            ));
        }

        path_content_map.push(Change::new(
            format!("{package_path}/{identifier}.yaml"),
            &self.version,
            created_with,
        ));

        Changes::new(path_content_map)
    }

    pub fn update(
        &mut self,
        version: &PackageVersion,
        github_values: &mut Option<GitHubValues>,
        release_notes_url: Option<&ReleaseNotesUrl>,
        package_url: Option<&PackageUrl>,
    ) {
        self.default_locale
            .update(version, github_values, release_notes_url, package_url);

        self.locales.iter_mut().for_each(|locale| {
            locale.update(version, github_values, release_notes_url, package_url);
        });

        self.version.update(version);
    }
}

/// Apply manifest compaction rules beyond `winget_types::InstallerManifest::optimize`:
/// 1. Drop `ElevationRequirement: elevationRequired` on `msi`/`wix` (including ZIP-nested).
/// 2. Hoist `InstallerLocale` to manifest level when every installer shares the same single locale.
pub fn compact_installer_manifest(manifest: &mut InstallerManifest) {
    use winget_types::installer::{ElevationRequirement, InstallerType};

    let shared_locale = {
        let first = manifest.installers.first().and_then(|i| i.locale.as_ref());
        first
            .filter(|loc| {
                manifest.installers.len() > 1
                    && manifest
                        .installers
                        .iter()
                        .all(|i| i.locale.as_ref() == Some(*loc))
            })
            .cloned()
    };

    let top_type = manifest.r#type;
    let top_nested_type = manifest.nested_installer_type;
    let top_elevation = manifest.elevation_requirement;

    for installer in &mut manifest.installers {
        let effective_type = installer.r#type.or(top_type);
        let effective_nested = installer
            .nested_installer_type
            .or(top_nested_type)
            .map(InstallerType::from);
        let is_msi_or_wix = matches!(
            effective_type,
            Some(InstallerType::Msi | InstallerType::Wix)
        ) || (matches!(effective_type, Some(InstallerType::Zip))
            && matches!(
                effective_nested,
                Some(InstallerType::Msi | InstallerType::Wix)
            ));
        if is_msi_or_wix
            && installer.elevation_requirement.or(top_elevation)
                == Some(ElevationRequirement::ElevationRequired)
        {
            installer.elevation_requirement = None;
        }
        if shared_locale.is_some() {
            installer.locale = None;
        }
    }
    if shared_locale.is_some() && manifest.installers.iter().all(|i| i.locale.is_none()) {
        manifest.locale = shared_locale;
    }
}

impl Display for Manifests {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} version {}",
            self.package_identifier(),
            self.package_version()
        )
    }
}

pub fn print_changes<I, S>(contents: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut lock = anstream::stdout().lock();

    for content in contents {
        print_manifest(&mut lock, content.as_ref());
        let _ = writeln!(lock);
    }
}

pub fn print_manifest(lock: &mut AutoStream<StdoutLock<'static>>, manifest: &str) {
    for line in manifest.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            let _ = writeln!(lock, "{}", line.bright_black());
        } else if let Some((key, rest)) = line.split_once(':') {
            let _ = writeln!(lock, "{}:{rest}", key.green());
        } else {
            let _ = writeln!(lock, "{line}");
        }
    }
}
