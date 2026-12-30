use std::{
    collections::BTreeSet,
    io::{IsTerminal, stdin},
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
};

use camino::Utf8PathBuf;
use clap::Parser;
use color_eyre::eyre::{Error, Result, bail};
use futures_util::TryFutureExt;
use indicatif::ProgressBar;
use itertools::Itertools;
use secrecy::SecretString;
use strsim::levenshtein;
use tokio::try_join;
use tracing::warn;
use winget_types::{
    InstallerManifest, PackageIdentifier, PackageVersion,
    installer::{Architecture, Installer, InstallerType, NestedInstallerFiles},
    url::{DecodedUrl, PackageUrl, ReleaseNotesUrl},
};

use crate::engine::{
    commands::{
        release_installers,
        utils::{SPINNER_TICK_RATE, SubmitOption, environment::CI},
    },
    download::Downloader,
    github::{
        GITHUB_HOST, GitHubError,
        client::{GitHub, GitHubValues},
        package::{Package, Versioned},
        upstream,
        utils::{
            PackagePath,
            pull_request::{Change, Changes},
        },
    },
    manifests::{Url, print_changes},
    prompts::optional_prompt,
    terminal::success,
    token::TokenManager,
    traits::path::NormalizePath,
};

#[expect(clippy::struct_excessive_bools)]
#[derive(Parser)]
#[command(about = "Add a version to a pre-existing package")]
pub struct UpdateVersion {
    #[arg(
        value_name = "PACKAGE_IDENTIFIER",
        help = "The package's unique identifier"
    )]
    identifier: PackageIdentifier,

    #[arg(short = 'v', long = "version", help = "The package's version")]
    version: PackageVersion,

    #[arg(
        short,
        long,
        num_args = 1..,
        required = true,
        value_hint = clap::ValueHint::Url,
        value_parser = crate::engine::manifests::url::parse_installer_url,
        help = "Direct download URLs of the package's installers, separated by a space",
    )]
    urls: Vec<Url>,

    #[arg(
        long,
        default_value_t = Downloader::default_concurrent_downloads(),
        help = "Number of installers to download at the same time (default: CPU cores, at most 4)",
    )]
    concurrent_downloads: NonZeroUsize,

    #[arg(long, help = "List of issues that updating this package would resolve")]
    resolves: Vec<NonZeroU32>,

    #[arg(short, long, help = "Automatically submit a pull request")]
    submit: bool,

    #[arg(long, conflicts_with_all = ["submit", "dry_run"], help = "Automatically skip the prompt and exit (with saving the manifests if --output is defined)")]
    exit: bool,

    #[arg(long, conflicts_with_all = ["submit", "exit", "dry_run"], help = "Open generated manifests in $VISUAL/$EDITOR before submitting")]
    edit: bool,

    #[arg(long, value_hint = clap::ValueHint::Url, help = "URL to package's release notes")]
    release_notes_url: Option<ReleaseNotesUrl>,

    #[arg(
        long,
        conflicts_with = "concurrent_downloads",
        help = "Skip downloading the installers and take their hashes from GitHub. Only for portable and zip packages whose installers are GitHub release files"
    )]
    no_download: bool,

    #[arg(long, value_hint = clap::ValueHint::Url, help = "URL to the package's home page, replacing the previous version's")]
    package_url: Option<PackageUrl>,

    #[arg(
        long,
        env = "PKGSCOUT_CREATED_WITH",
        help = "Name of external tool that invoked PkgScout"
    )]
    created_with: Option<String>,

    #[arg(
        long,
        env = "PKGSCOUT_CREATED_WITH_URL",
        value_hint = clap::ValueHint::Url,
        help = "URL to external tool that invoked PkgScout",
    )]
    created_with_url: Option<DecodedUrl>,

    #[arg(
        short,
        long,
        env = "OUTPUT_DIRECTORY",
        value_hint = clap::ValueHint::DirPath,
        help = "Directory to output the manifests to",
    )]
    output: Option<PathBuf>,

    #[arg(long, env = "OPEN_PR", help = "Open pull request link automatically")]
    open_pr: bool,

    #[arg(long, env = "DRY_RUN", help = "Run without submitting")]
    dry_run: bool,

    #[arg(
        short,
        long,
        num_args = 0..=1,
        default_missing_value = "latest",
        help = "Existing package version to replace: it is deleted in the same pull request",
    )]
    replace: Option<PackageVersion>,

    #[arg(long, env, help = "Skip checking for existing pull requests")]
    skip_pr_check: bool,

    #[arg(
        long,
        help = "Allow fewer --urls than the previous version had installers, dropping the others"
    )]
    allow_fewer_urls: bool,

    #[arg(
        short,
        long,
        env = "GITHUB_TOKEN",
        hide_env_values = true,
        help = "GitHub personal access token with the `public_repo` scope"
    )]
    token: Option<SecretString>,
}

#[derive(Clone)]
pub struct PreparedUpdate {
    pub versions: BTreeSet<PackageVersion>,
    pub replace_version: Option<PackageVersion>,
    pub changes: Changes,
    pub written_dir: Option<PathBuf>,
    /// Open the pull request as a draft, for a person to check before it goes on.
    pub draft: bool,
}

impl UpdateVersion {
    /// Constructs a non-interactive update request for PkgScout's `apply` pipeline.
    pub fn for_apply(
        package_id: &str,
        version: &str,
        urls: &[String],
        release_notes_url: Option<&str>,
        output: PathBuf,
    ) -> Result<Self> {
        let identifier = package_id.parse()?;
        let version = version.parse()?;
        let urls = urls
            .iter()
            .map(|url| crate::engine::manifests::url::parse_installer_url(url))
            .collect::<std::result::Result<Vec<Url>, _>>()
            .map_err(|error| color_eyre::eyre::eyre!(error))?;
        let release_notes_url = release_notes_url.map(str::parse).transpose()?;
        Ok(Self {
            identifier,
            version,
            urls,
            concurrent_downloads: Downloader::default_concurrent_downloads(),
            resolves: Vec::new(),
            submit: false,
            exit: true,
            edit: false,
            release_notes_url,
            package_url: None,
            no_download: false,
            created_with: None,
            created_with_url: Some("https://github.com/UnarchiveTech/PkgScout".parse()?),
            output: Some(output),
            open_pr: false,
            dry_run: false,
            replace: None,
            skip_pr_check: true,
            allow_fewer_urls: false,
            token: None,
        })
    }

    async fn prepare_manifests(
        &mut self,
        github: &GitHub,
        anonymous: bool,
    ) -> Result<Option<PreparedUpdate>> {
        // The package borrows these, so they are cloned to leave `self` free to change below
        let identifier = self.identifier.clone();
        let version = self.version.clone();
        let mut package = if anonymous {
            github
                .get_versioned_package_public(&identifier, &version)
                .await?
        } else {
            github.get_versioned_package(&identifier, &version).await?
        };

        eprintln!(
            "Latest version of {}: {}",
            self.identifier,
            package.latest_version()
        );

        if !self.skip_pr_check && !self.dry_run && !package.prompt_existing_pr()? {
            return Ok(None);
        }

        let replace_version = self
            .resolve_replace_version(package.versions(), package.latest_version())?
            .cloned();

        if let Some(manifests) = package.manifests_mut() {
            let distinct = self
                .urls
                .iter()
                .map(ToString::to_string)
                .collect::<std::collections::HashSet<_>>()
                .len();
            if !self.allow_fewer_urls {
                ensure_enough_urls(&manifests.installer, distinct)?;
            }
        }

        if self.no_download {
            let github_values = if anonymous {
                None
            } else {
                self.fetch_github_values(github).await?
            };
            let manifests = package.manifests_mut().ok_or_else(|| {
                color_eyre::eyre::eyre!(
                    "no manifests loaded for {} {}",
                    self.identifier,
                    self.version
                )
            })?;
            let installers = release_installers::installers_from_releases(
                github,
                &manifests.installer,
                &self.urls,
                manifests.installer.package_version.as_str(),
                self.version.as_str(),
            )
            .await?;
            return self
                .finish_manifests(package, github_values, installers, replace_version)
                .await;
        }

        let downloader = Downloader::new_with_concurrent(self.concurrent_downloads)?;
        let (github_values, mut files) = try_join!(
            async {
                if anonymous {
                    Ok(None)
                } else {
                    self.fetch_github_values(github).map_err(Error::new).await
                }
            },
            downloader.download(self.urls.iter().cloned()),
        )?;

        let manifests = package.manifests_mut().ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "no manifests loaded for {} {}",
                self.identifier,
                self.version
            )
        })?;

        let previous_files = |architecture, possible_installer_files: &[Utf8PathBuf]| {
            previous_zip_installer(&manifests.installer, architecture)
                .map(|previous_installer| {
                    previous_nested_files(
                        previous_installer,
                        &manifests.installer,
                        possible_installer_files,
                    )
                })
                .unwrap_or_default()
        };
        let download_results = files.analyze(previous_files).await?;

        let mut detected = download_results
            .into_values()
            .flat_map(|analyzer| {
                let possible_installer_files = analyzer
                    .zip
                    .as_ref()
                    .map(|zip| zip.possible_installer_files.clone())
                    .unwrap_or_default();
                analyzer
                    .into_installers()
                    .into_iter()
                    .map(move |installer| (installer, possible_installer_files.clone()))
            })
            .collect::<Vec<_>>();

        // A 32-bit setup program often installs a 64-bit application, which the file alone
        // does not show. Where the previous file reads the same way, its manifest's
        // architecture was chosen on purpose and is kept.
        let hinted = self
            .urls
            .iter()
            .filter(|url| url.override_architecture().is_some())
            .map(|url| url.inner().as_str())
            .collect::<BTreeSet<_>>();
        for (installer, _) in &mut detected {
            if hinted.contains(installer.url.as_str()) {
                continue;
            }
            let Some((architecture, previous_url)) =
                stated_over_x86(installer, &manifests.installer)
            else {
                continue;
            };
            let analyzed = async {
                let mut old = downloader.download([Url::from(previous_url)]).await?;
                let results = old.analyze(previous_files).await?;
                Ok::<_, Error>(
                    results
                        .into_values()
                        .flat_map(|analyzer| analyzer.into_installers())
                        .map(|old| old.architecture)
                        .collect::<Vec<_>>(),
                )
            }
            .await;
            match analyzed {
                Ok(old) if !old.is_empty() && old.iter().all(|a| *a == Architecture::X86) => {
                    installer.architecture = architecture;
                }
                Ok(_) => {}
                Err(error) => warn!("previous installer not analyzed: {error}"),
            }
        }

        let installers = detected
            .into_iter()
            .map(|(mut installer, possible_installer_files)| {
                carry_over_nested_installer(
                    &mut installer,
                    &manifests.installer,
                    &possible_installer_files,
                );
                carry_over_installer_type(&mut installer, &manifests.installer);
                carry_over_chosen_fields(&mut installer, &manifests.installer);
                installer
            })
            .collect();

        self.finish_manifests(package, github_values, installers, replace_version)
            .await
    }

    /// Puts the new installers into the previous manifests and creates the changes to submit.
    async fn finish_manifests(
        &mut self,
        mut package: Package<'_, '_, Versioned>,
        mut github_values: Option<GitHubValues>,
        installers: Vec<Installer>,
        replace_version: Option<PackageVersion>,
    ) -> Result<Option<PreparedUpdate>> {
        let mut installers = installers;
        let manifests = package.manifests_mut().ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "no manifests loaded for {} {}",
                self.identifier,
                self.version
            )
        })?;

        keep_one_release_date(&mut installers, &manifests.installer);
        manifests.installer.package_version = self.version.clone();
        manifests.installer.installers = installers;

        manifests
            .installer
            .installers
            .iter_mut()
            .flat_map(|installer| &mut installer.apps_and_features_entries)
            .for_each(|entry| entry.deduplicate(&manifests.default_locale));

        manifests.installer.optimize();
        crate::engine::manifests::compact_installer_manifest(&mut manifests.installer);

        // The previous version had a release notes URL that would otherwise be dropped
        if self.release_notes_url.is_none()
            && github_values
                .as_ref()
                .and_then(GitHubValues::release_notes_url)
                .is_none()
            && let Some(previous_url) = &manifests.default_locale.release_notes_url
        {
            if self.is_interactive() {
                self.release_notes_url = optional_prompt(
                    None,
                    Some(suggest_release_notes_url(
                        previous_url.as_str(),
                        manifests.default_locale.package_version.as_str(),
                        self.version.as_str(),
                    )),
                )?;
            } else {
                warn!(
                    "The previous version had a release notes URL ({previous_url}). Use --release-notes-url to set one for {}",
                    self.version
                );
            }
        }

        manifests.update(
            &self.version,
            &mut github_values,
            self.release_notes_url.as_ref(),
            self.package_url.as_ref(),
        );

        let changes = manifests.create(
            &self.identifier,
            &self.version,
            self.created_with.as_deref(),
        );

        Ok(Some(PreparedUpdate {
            draft: false,
            versions: package.versions().clone(),
            replace_version,
            changes,
            written_dir: None,
        }))
    }

    async fn write_output(&self, changes: &Changes) -> Result<Option<PathBuf>> {
        let package_path = PackagePath::new(&self.identifier, Some(&self.version), None);
        if let Some(output) = self
            .output
            .as_ref()
            .map(|out| out.join(package_path.as_str()))
        {
            changes.write_to(output.as_path()).await?;
            eprintln!(
                "{} written all manifest files to {}",
                success(),
                output.display()
            );
            Ok(Some(output))
        } else {
            Ok(None)
        }
    }

    /// Downloads installers, generates manifests, and writes them to `self.output` if set.
    pub async fn prepare(&mut self, github: &GitHub) -> Result<PreparedUpdate> {
        let Some(mut prepared) = self.prepare_manifests(github, false).await? else {
            bail!(
                "existing pull request found for {} {}",
                self.identifier,
                self.version
            );
        };
        prepared.written_dir = self.write_output(&prepared.changes).await?;
        Ok(prepared)
    }

    /// Submits a prepared update PR to GitHub and returns its URL.
    pub async fn submit_prepared(
        &self,
        github: &GitHub,
        prepared: &PreparedUpdate,
    ) -> Result<String> {
        let pr_progress = ProgressBar::new_spinner().with_message(format!(
            "Creating a pull request for {} {}",
            self.identifier, self.version
        ));
        pr_progress.enable_steady_tick(SPINNER_TICK_RATE);

        let pull_request = github
            .add_version()
            .identifier(&self.identifier)
            .version(&self.version)
            .versions(&prepared.versions)
            .changes(prepared.changes.clone())
            .maybe_replace_version(prepared.replace_version.as_ref())
            .issue_resolves(&self.resolves)
            .maybe_created_with(self.created_with.as_deref())
            .maybe_created_with_url(self.created_with_url.as_ref())
            .draft(prepared.draft)
            .send()
            .await?;

        pr_progress.finish_and_clear();
        pull_request.print_success();

        Ok(pull_request.url().to_string())
    }

    pub async fn run(mut self) -> Result<()> {
        // A dry run only reads public data, so it works without a token. A token still gives
        // GitHub release details and a higher rate limit, so use one when it is available.
        let token = if self.dry_run && self.token.is_none() {
            TokenManager::stored_token()
                .map(|token| secrecy::SecretString::new(token.into_boxed_str()))
        } else {
            self.token.take()
        };
        let anonymous = self.dry_run && token.is_none();

        let github = if anonymous {
            eprintln!(
                "No GitHub token found. Running the dry run without one: release details from GitHub are skipped and the rate limit is lower."
            );
            GitHub::with_optional_token(None)?
        } else {
            let token_manager = TokenManager::handle(token).await?;
            GitHub::new(&token_manager)?
        };

        let Some(mut prepared) = self.prepare_manifests(&github, anonymous).await? else {
            return Ok(());
        };

        if self.dry_run {
            print_changes(prepared.changes.iter().map(Change::manifest));
            return Ok(());
        }

        let submit_option = SubmitOption::prompt(
            &mut prepared.changes,
            &self.identifier,
            &self.version,
            self.submit,
            self.exit,
            self.edit,
        )?;

        prepared.written_dir = self.write_output(&prepared.changes).await?;

        if submit_option.is_exit() {
            return Ok(());
        }

        let pr_url = self.submit_prepared(&github, &prepared).await?;

        if self.open_pr {
            open::that(&pr_url)?;
        }

        Ok(())
    }

    fn is_interactive(&self) -> bool {
        !self.submit && !self.exit && !self.dry_run && !*CI && stdin().is_terminal()
    }

    fn resolve_replace_version<'a>(
        &'a self,
        versions: &'a BTreeSet<PackageVersion>,
        latest_version: &'a PackageVersion,
    ) -> Result<Option<&'a PackageVersion>> {
        let replace_version = self
            .replace
            .as_ref()
            .map(|version| {
                if version.is_latest() {
                    latest_version
                } else {
                    version
                }
            })
            .filter(|&version| version.as_str() != self.version.as_str());

        if let Some(version) = replace_version
            && !versions.contains(version)
        {
            match version.closest(versions) {
                Some(closest) => bail!(
                    "Replacement version {version} does not exist in {}. The closest version is {closest}",
                    upstream()
                ),
                None => bail!(
                    "Replacement version {version} does not exist in {}",
                    upstream()
                ),
            }
        }

        Ok(replace_version)
    }

    async fn fetch_github_values(
        &self,
        github: &GitHub,
    ) -> Result<Option<GitHubValues>, GitHubError> {
        if let Some(url) = self
            .urls
            .iter()
            .find(|url| url.host_str() == Some(GITHUB_HOST))
        {
            github
                .get_all_values_from_url(url.clone().into_inner())
                .await
                .transpose()
        } else {
            Ok(None)
        }
    }
}

/// Suggests a release notes URL for the new version by replacing occurrences of the previous
/// version in the previous URL. Occurrences that are part of a longer version, such as `1.2` in
/// `1.2.3`, are left untouched. A URL without the previous version is returned as is, as it's
/// likely to be shared between versions.
fn suggest_release_notes_url(
    previous_url: &str,
    previous_version: &str,
    new_version: &str,
) -> String {
    let is_digit = |char: char| char.is_ascii_digit();
    let mut suggested = String::with_capacity(previous_url.len());
    let mut last_end = 0;

    for (start, _) in previous_url.match_indices(previous_version) {
        let end = start + previous_version.len();
        let before = &previous_url[..start];
        let after = &previous_url[end..];
        let continues_before = before
            .strip_suffix('.')
            .unwrap_or(before)
            .ends_with(is_digit);
        let continues_after = after
            .strip_prefix('.')
            .unwrap_or(after)
            .starts_with(is_digit);

        if !continues_before && !continues_after {
            suggested.push_str(&previous_url[last_end..start]);
            suggested.push_str(new_version);
            last_end = end;
        }
    }

    suggested.push_str(&previous_url[last_end..]);
    suggested
}

/// The architecture the previous manifest states for a new installer that reads as x86, with the
/// previous installer's URL to check the claim against. Only when the URL names no architecture
/// and every previous entry of the same type and scope states one and the same other one.
fn stated_over_x86(
    installer: &Installer,
    previous_manifest: &InstallerManifest,
) -> Option<(Architecture, DecodedUrl)> {
    if installer.architecture != Architecture::X86
        || Architecture::from_url(installer.url.as_str()).is_some()
    {
        return None;
    }
    let alike = previous_manifest
        .installers
        .iter()
        .filter(|previous| {
            let previous_type = previous.r#type.or(previous_manifest.r#type);
            let same_type = previous_type == installer.r#type
                || (is_exe_or_portable(previous_type) && is_exe_or_portable(installer.r#type));
            let previous_scope = previous.scope.or(previous_manifest.scope);
            same_type && (installer.scope.is_none() || previous_scope == installer.scope)
        })
        .collect::<Vec<_>>();
    let first = alike.first()?;
    let stated = first.architecture;
    (stated != Architecture::X86 && alike.iter().all(|previous| previous.architecture == stated))
        .then(|| (stated, first.url.clone()))
}

/// Where the previous version states one release date for all its installers, the new one does
/// too: the earliest, as a file uploaded again later would otherwise split the date per installer.
fn keep_one_release_date(installers: &mut [Installer], previous_manifest: &InstallerManifest) {
    let stated_once = previous_manifest.release_date.is_some()
        || previous_manifest
            .installers
            .iter()
            .map(|installer| installer.release_date)
            .all_equal_value()
            .is_ok_and(|date| date.is_some());
    if !stated_once {
        return;
    }
    let Some(earliest) = installers
        .iter()
        .filter_map(|installer| installer.release_date)
        .min()
    else {
        return;
    };
    for installer in installers {
        installer.release_date = Some(earliest);
    }
}

/// Fills in the nested installer of a zip installer that couldn't be detected, such as when the zip
/// contains more than one executable, from the previous zip installer. A nested exe installer or
/// portable keeps the previous choice between the two, as [`carry_over_installer_type`] does.
fn carry_over_nested_installer(
    installer: &mut Installer,
    previous_manifest: &InstallerManifest,
    possible_installer_files: &[Utf8PathBuf],
) {
    if installer.r#type != Some(InstallerType::Zip) {
        return;
    }

    let Some(previous_installer) =
        previous_zip_installer(previous_manifest, Some(installer.architecture))
    else {
        return;
    };

    let previous_nested_type = previous_installer
        .nested_installer_type
        .or(previous_manifest.nested_installer_type);

    if installer.nested_installer_files.is_empty() {
        installer.nested_installer_files = previous_nested_files(
            previous_installer,
            previous_manifest,
            possible_installer_files,
        );
        installer.nested_installer_type = installer.nested_installer_type.or(previous_nested_type);
    }

    if is_exe_or_portable(installer.nested_installer_type.map(InstallerType::from))
        && is_exe_or_portable(previous_nested_type.map(InstallerType::from))
    {
        installer.nested_installer_type = previous_nested_type;
    }
}

/// Keeps the previous choice between an exe installer and a portable, as a generic exe can only be
/// told apart from a portable by guessing from its version info.
fn carry_over_installer_type(installer: &mut Installer, previous_manifest: &InstallerManifest) {
    if is_exe_or_portable(installer.r#type)
        && let Some(previous_installer) = previous_installer(
            previous_manifest,
            Some(installer.architecture),
            is_exe_or_portable,
        )
    {
        installer.r#type = previous_installer.r#type.or(previous_manifest.r#type);
    }
}

/// Keeps settings of the previous installer entry that cannot be read from the new file, such as
/// the upgrade behavior or the command alias of a portable. They are filled in only where the
/// analysis found nothing, so detected values always win.
fn carry_over_chosen_fields(installer: &mut Installer, previous_manifest: &InstallerManifest) {
    let Some(previous) = previous_installer_like(previous_manifest, installer) else {
        return;
    };

    if installer.upgrade_behavior.is_none() {
        installer.upgrade_behavior = previous
            .upgrade_behavior
            .or(previous_manifest.upgrade_behavior);
    }

    if installer.commands.is_empty() {
        installer.commands = if previous.commands.is_empty() {
            previous_manifest.commands.clone()
        } else {
            previous.commands.clone()
        };
    }
    if installer.protocols.is_empty() {
        installer.protocols = if previous.protocols.is_empty() {
            previous_manifest.protocols.clone()
        } else {
            previous.protocols.clone()
        };
    }
    if installer.file_extensions.is_empty() {
        installer.file_extensions = if previous.file_extensions.is_empty() {
            previous_manifest.file_extensions.clone()
        } else {
            previous.file_extensions.clone()
        };
    }
    if installer.expected_return_codes.is_empty() {
        installer.expected_return_codes = if previous.expected_return_codes.is_empty() {
            previous_manifest.expected_return_codes.clone()
        } else {
            previous.expected_return_codes.clone()
        };
    }

    if !installer.nested_installer_files.is_empty() {
        let previous_files = if previous.nested_installer_files.is_empty() {
            &previous_manifest.nested_installer_files
        } else {
            &previous.nested_installer_files
        };
        installer.nested_installer_files = std::mem::take(&mut installer.nested_installer_files)
            .into_iter()
            .map(|mut file| {
                if file.portable_command_alias.is_none() {
                    file.portable_command_alias = previous_files
                        .iter()
                        .find(|old| {
                            old.relative_file_path.file_name()
                                == file.relative_file_path.file_name()
                        })
                        .and_then(|old| old.portable_command_alias.clone());
                }
                file
            })
            .collect();
    }
}

/// The previous entry that the new one replaces: same architecture and installer type, preferring
/// the same scope.
fn previous_installer_like<'a>(
    previous_manifest: &'a InstallerManifest,
    installer: &Installer,
) -> Option<&'a Installer> {
    let candidates = previous_manifest.installers.iter().filter(|previous| {
        previous.architecture == installer.architecture
            && previous.r#type.or(previous_manifest.r#type) == installer.r#type
    });
    candidates
        .clone()
        .find(|previous| previous.scope == installer.scope)
        .or_else(|| candidates.exactly_one().ok())
}

const fn is_exe_or_portable(installer_type: Option<InstallerType>) -> bool {
    matches!(
        installer_type,
        Some(InstallerType::Exe | InstallerType::Portable)
    )
}

/// Fails when fewer URLs are given than the previous version had distinct
/// installer URLs, so an architecture is never dropped without a word.
fn ensure_enough_urls(previous: &InstallerManifest, given: usize) -> Result<()> {
    let expected = previous
        .installers
        .iter()
        .map(|installer| installer.url.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    if given < expected {
        bail!(
            "{given} URL(s) given, but the previous version has {expected} installer URLs; pass a --urls value for every installer, or the missing ones would be dropped from the new version"
        );
    }
    Ok(())
}

fn previous_zip_installer(
    previous_manifest: &InstallerManifest,
    architecture: Option<Architecture>,
) -> Option<&Installer> {
    previous_installer(previous_manifest, architecture, |installer_type| {
        installer_type == Some(InstallerType::Zip)
    })
}

/// Finds the previous installer of the same architecture whose type matches, or the only one whose
/// type matches.
fn previous_installer<F>(
    previous_manifest: &InstallerManifest,
    architecture: Option<Architecture>,
    matches_type: F,
) -> Option<&Installer>
where
    F: Fn(Option<InstallerType>) -> bool,
{
    let installers = previous_manifest
        .installers
        .iter()
        .filter(|previous| matches_type(previous.r#type.or(previous_manifest.r#type)));
    installers
        .clone()
        .find(|previous| Some(previous.architecture) == architecture)
        .or_else(|| installers.exactly_one().ok())
}

fn previous_nested_files(
    previous_installer: &Installer,
    previous_manifest: &InstallerManifest,
    possible_installer_files: &[Utf8PathBuf],
) -> BTreeSet<NestedInstallerFiles> {
    let previous_nested_files = if previous_installer.nested_installer_files.is_empty() {
        &previous_manifest.nested_installer_files
    } else {
        &previous_installer.nested_installer_files
    };

    previous_nested_files
        .iter()
        .map(|nested_file| fix_relative_path(nested_file, possible_installer_files))
        .collect()
}

/// Points a nested file at the closest matching file in the new zip, as paths often contain the
/// version. The path keeps the previous manifest's separator: zips list `bin/app.exe`, while a
/// manifest may say `bin\app.exe`.
fn fix_relative_path(
    nested_file: &NestedInstallerFiles,
    possible_installer_files: &[Utf8PathBuf],
) -> NestedInstallerFiles {
    let backslashes = nested_file.relative_file_path.as_str().contains('\\');
    let unified = |path: &Utf8PathBuf| Utf8PathBuf::from(path.as_str().replace('\\', "/"));
    let relative_file_path = unified(&nested_file.relative_file_path).normalize();
    if possible_installer_files
        .iter()
        .any(|file| unified(file) == relative_file_path)
    {
        return nested_file.clone();
    }

    possible_installer_files
        .iter()
        .min_by_key(|file| levenshtein(unified(file).as_str(), relative_file_path.as_str()))
        .map_or_else(
            || nested_file.clone(),
            |file| NestedInstallerFiles {
                relative_file_path: if backslashes {
                    Utf8PathBuf::from(file.as_str().replace('/', "\\"))
                } else {
                    file.clone()
                },
                ..nested_file.clone()
            },
        )
}

#[cfg(test)]
mod tests {
    #[test]
    fn fewer_urls_than_previous_installers_is_an_error() {
        use super::ensure_enough_urls;
        let mut previous = InstallerManifest::default();
        let a = Installer {
            url: "https://example.com/a.zip".parse().unwrap(),
            ..Installer::default()
        };
        let b = Installer {
            url: "https://example.com/b.zip".parse().unwrap(),
            ..Installer::default()
        };
        previous.installers = vec![a, b];
        let error = ensure_enough_urls(&previous, 1).unwrap_err().to_string();
        assert!(error.contains("1 URL(s) given"), "{error}");
        assert!(ensure_enough_urls(&previous, 2).is_ok());
    }

    use std::collections::BTreeSet;

    use camino::Utf8PathBuf;
    use rstest::rstest;
    use winget_types::{
        InstallerManifest,
        installer::{Architecture, Installer, InstallerType, NestedInstallerFiles},
    };

    use super::{
        carry_over_chosen_fields, carry_over_installer_type, carry_over_nested_installer,
        fix_relative_path, keep_one_release_date, stated_over_x86, suggest_release_notes_url,
    };

    #[rstest]
    #[case(
        "https://github.com/owner/repo/releases/tag/v1.2.3",
        "1.2.3",
        "1.3.0",
        "https://github.com/owner/repo/releases/tag/v1.3.0"
    )]
    #[case(
        "https://example.com/app_1.2.3/notes-1.2.3.html",
        "1.2.3",
        "2.0.0",
        "https://example.com/app_2.0.0/notes-2.0.0.html"
    )]
    #[case(
        "https://docs.nvidia.com/cuda/cuda-toolkit-release-notes/index.html",
        "13.0.2",
        "13.1.0",
        "https://docs.nvidia.com/cuda/cuda-toolkit-release-notes/index.html"
    )]
    #[case(
        "https://example.com/releases/1.2.30",
        "1.2.3",
        "1.2.4",
        "https://example.com/releases/1.2.30"
    )]
    #[case(
        "https://example.com/v5/releases/15",
        "5",
        "6",
        "https://example.com/v6/releases/15"
    )]
    fn suggests_release_notes_url(
        #[case] previous_url: &str,
        #[case] previous_version: &str,
        #[case] new_version: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(
            suggest_release_notes_url(previous_url, previous_version, new_version),
            expected
        );
    }

    fn nested_files(paths: &[&str]) -> BTreeSet<NestedInstallerFiles> {
        paths
            .iter()
            .map(|path| NestedInstallerFiles {
                relative_file_path: Utf8PathBuf::from(*path),
                portable_command_alias: None,
            })
            .collect()
    }

    #[test]
    fn one_previous_release_date_stays_one() {
        let dated = |architecture, date: &str| Installer {
            release_date: date.parse().ok(),
            ..typed_installer(architecture, InstallerType::Zip)
        };
        let previous = InstallerManifest {
            installers: vec![dated(Architecture::X64, "2026-07-21")],
            ..InstallerManifest::default()
        };
        let mut new = [
            dated(Architecture::X64, "2026-10-16"),
            dated(Architecture::Arm64, "2026-10-08"),
        ];
        keep_one_release_date(&mut new, &previous);
        assert_eq!(new[0].release_date, "2026-10-08".parse().ok());
        assert_eq!(new[1].release_date, new[0].release_date);

        let split = InstallerManifest {
            installers: vec![
                dated(Architecture::X64, "2026-07-21"),
                dated(Architecture::Arm64, "2026-07-22"),
            ],
            ..InstallerManifest::default()
        };
        let mut new = [
            dated(Architecture::X64, "2026-10-16"),
            dated(Architecture::Arm64, "2026-10-08"),
        ];
        keep_one_release_date(&mut new, &split);
        assert_ne!(new[0].release_date, new[1].release_date);
    }

    #[test]
    fn keeps_a_stated_architecture_only_over_a_detected_x86() {
        let previous = InstallerManifest {
            installers: vec![typed_installer(Architecture::X64, InstallerType::Inno)],
            ..InstallerManifest::default()
        };
        let new = typed_installer(Architecture::X86, InstallerType::Inno);
        assert_eq!(
            stated_over_x86(&new, &previous).map(|(architecture, _)| architecture),
            Some(Architecture::X64)
        );

        let other_type = typed_installer(Architecture::X86, InstallerType::Msi);
        assert_eq!(stated_over_x86(&other_type, &previous), None);
        let detected_x64 = typed_installer(Architecture::X64, InstallerType::Inno);
        assert_eq!(stated_over_x86(&detected_x64, &previous), None);

        let both = InstallerManifest {
            installers: vec![
                typed_installer(Architecture::X64, InstallerType::Inno),
                typed_installer(Architecture::X86, InstallerType::Inno),
            ],
            ..InstallerManifest::default()
        };
        assert_eq!(stated_over_x86(&new, &both), None);
    }

    fn typed_installer(architecture: Architecture, r#type: InstallerType) -> Installer {
        Installer {
            architecture,
            r#type: Some(r#type),
            ..Installer::default()
        }
    }

    fn zip_installer(architecture: Architecture) -> Installer {
        typed_installer(architecture, InstallerType::Zip)
    }

    fn previous_manifest() -> InstallerManifest {
        InstallerManifest {
            r#type: Some(InstallerType::Zip),
            nested_installer_type: InstallerType::Portable.try_into().ok(),
            installers: vec![
                Installer {
                    nested_installer_files: nested_files(&["app-x64/app.exe", "app-x64/cli.exe"]),
                    ..zip_installer(Architecture::X64)
                },
                Installer {
                    nested_installer_files: nested_files(&[
                        "app-arm64/app.exe",
                        "app-arm64/cli.exe",
                    ]),
                    ..zip_installer(Architecture::Arm64)
                },
            ],
            ..InstallerManifest::default()
        }
    }

    #[test]
    fn carries_over_nested_files_of_same_architecture() {
        let mut installer = zip_installer(Architecture::Arm64);
        let possible_files = [
            Utf8PathBuf::from("app-arm64/app.exe"),
            Utf8PathBuf::from("app-arm64/cli.exe"),
        ];

        let previous = previous_manifest();

        carry_over_nested_installer(&mut installer, &previous, &possible_files);

        assert_eq!(
            installer.nested_installer_files,
            nested_files(&["app-arm64/app.exe", "app-arm64/cli.exe"])
        );
        assert!(previous.nested_installer_type.is_some());
        assert_eq!(
            installer.nested_installer_type,
            previous.nested_installer_type
        );
    }

    #[test]
    fn carries_over_root_nested_files() {
        let previous = InstallerManifest {
            nested_installer_files: nested_files(&["app.exe", "cli.exe"]),
            installers: vec![zip_installer(Architecture::X64)],
            ..previous_manifest()
        };
        let mut installer = zip_installer(Architecture::X64);

        carry_over_nested_installer(
            &mut installer,
            &previous,
            &[Utf8PathBuf::from("app.exe"), Utf8PathBuf::from("cli.exe")],
        );

        assert_eq!(
            installer.nested_installer_files,
            nested_files(&["app.exe", "cli.exe"])
        );
    }

    #[test]
    fn carries_over_only_previous_zip_installer_of_other_architecture() {
        let previous = InstallerManifest {
            nested_installer_type: InstallerType::Msi.try_into().ok(),
            nested_installer_files: nested_files(&["Setup.msi"]),
            installers: vec![zip_installer(Architecture::X86)],
            ..previous_manifest()
        };
        let mut installer = zip_installer(Architecture::Neutral);

        carry_over_nested_installer(
            &mut installer,
            &previous,
            &[
                Utf8PathBuf::from("Setup.msi"),
                Utf8PathBuf::from("setup.exe"),
            ],
        );

        assert_eq!(
            installer.nested_installer_files,
            nested_files(&["Setup.msi"])
        );
        assert_eq!(
            installer.nested_installer_type,
            previous.nested_installer_type
        );
    }

    #[test]
    fn ignores_previous_zip_installers_of_other_architectures() {
        let mut installer = zip_installer(Architecture::X86);

        carry_over_nested_installer(&mut installer, &previous_manifest(), &[]);

        assert!(installer.nested_installer_files.is_empty());
    }

    #[test]
    fn keeps_detected_nested_files() {
        let mut installer = Installer {
            nested_installer_files: nested_files(&["detected.exe"]),
            ..zip_installer(Architecture::X64)
        };

        carry_over_nested_installer(&mut installer, &previous_manifest(), &[]);

        assert_eq!(
            installer.nested_installer_files,
            nested_files(&["detected.exe"])
        );
    }

    #[test]
    fn ignores_non_zip_installers() {
        let mut installer = typed_installer(Architecture::X64, InstallerType::Wix);

        carry_over_nested_installer(&mut installer, &previous_manifest(), &[]);

        assert!(installer.nested_installer_files.is_empty());
        assert_eq!(installer.nested_installer_type, None);
    }

    #[rstest]
    #[case::root_exe(
        Some(InstallerType::Exe),
        None,
        InstallerType::Portable,
        InstallerType::Exe
    )]
    #[case::installer_portable(
        None,
        Some(InstallerType::Portable),
        InstallerType::Exe,
        InstallerType::Portable
    )]
    #[case::installer_overrides_root(
        Some(InstallerType::Portable),
        Some(InstallerType::Exe),
        InstallerType::Portable,
        InstallerType::Exe
    )]
    #[case::previous_inno(
        Some(InstallerType::Inno),
        None,
        InstallerType::Portable,
        InstallerType::Portable
    )]
    #[case::previous_msi(None, Some(InstallerType::Msi), InstallerType::Exe, InstallerType::Exe)]
    #[case::detected_nullsoft(
        Some(InstallerType::Exe),
        None,
        InstallerType::Nullsoft,
        InstallerType::Nullsoft
    )]
    fn carries_over_exe_or_portable_type(
        #[case] previous_root_type: Option<InstallerType>,
        #[case] previous_installer_type: Option<InstallerType>,
        #[case] analyzed_type: InstallerType,
        #[case] expected: InstallerType,
    ) {
        let previous = InstallerManifest {
            r#type: previous_root_type,
            installers: vec![Installer {
                architecture: Architecture::X64,
                r#type: previous_installer_type,
                ..Installer::default()
            }],
            ..InstallerManifest::default()
        };
        let mut installer = typed_installer(Architecture::X64, analyzed_type);

        carry_over_installer_type(&mut installer, &previous);

        assert_eq!(installer.r#type, Some(expected));
    }

    #[test]
    fn carries_over_exe_or_portable_type_of_same_architecture() {
        let previous = InstallerManifest {
            installers: vec![
                typed_installer(Architecture::X64, InstallerType::Exe),
                typed_installer(Architecture::X86, InstallerType::Portable),
            ],
            ..InstallerManifest::default()
        };
        let mut x64 = typed_installer(Architecture::X64, InstallerType::Portable);
        let mut x86 = typed_installer(Architecture::X86, InstallerType::Exe);
        let mut arm64 = typed_installer(Architecture::Arm64, InstallerType::Portable);

        carry_over_installer_type(&mut x64, &previous);
        carry_over_installer_type(&mut x86, &previous);
        carry_over_installer_type(&mut arm64, &previous);

        assert_eq!(x64.r#type, Some(InstallerType::Exe));
        assert_eq!(x86.r#type, Some(InstallerType::Portable));
        assert_eq!(arm64.r#type, Some(InstallerType::Portable));
    }

    #[rstest]
    #[case::previous_exe(InstallerType::Exe, InstallerType::Portable, InstallerType::Exe)]
    #[case::previous_msi(InstallerType::Msi, InstallerType::Portable, InstallerType::Portable)]
    #[case::detected_inno(InstallerType::Exe, InstallerType::Inno, InstallerType::Inno)]
    fn carries_over_exe_or_portable_nested_type(
        #[case] previous_nested_type: InstallerType,
        #[case] analyzed_nested_type: InstallerType,
        #[case] expected: InstallerType,
    ) {
        let previous = InstallerManifest {
            nested_installer_type: previous_nested_type.try_into().ok(),
            ..previous_manifest()
        };
        let mut installer = Installer {
            nested_installer_type: analyzed_nested_type.try_into().ok(),
            nested_installer_files: nested_files(&["app-x64/app.exe"]),
            ..zip_installer(Architecture::X64)
        };

        carry_over_nested_installer(&mut installer, &previous, &[]);

        assert_eq!(
            installer.nested_installer_type.map(InstallerType::from),
            Some(expected)
        );
        assert_eq!(
            installer.nested_installer_files,
            nested_files(&["app-x64/app.exe"])
        );
    }

    fn portable_alias(alias: &str) -> Option<winget_types::installer::PortableCommandAlias> {
        alias.parse().ok()
    }

    #[test]
    fn carries_over_upgrade_behavior_and_portable_alias() {
        let previous = InstallerManifest {
            installers: vec![Installer {
                upgrade_behavior: Some(winget_types::installer::UpgradeBehavior::UninstallPrevious),
                nested_installer_files: [NestedInstallerFiles {
                    relative_file_path: Utf8PathBuf::from("ketch.exe"),
                    portable_command_alias: portable_alias("ketch"),
                }]
                .into(),
                ..zip_installer(Architecture::X64)
            }],
            ..InstallerManifest::default()
        };
        let mut installer = Installer {
            nested_installer_files: nested_files(&["ketch.exe"]),
            ..zip_installer(Architecture::X64)
        };

        carry_over_chosen_fields(&mut installer, &previous);

        assert_eq!(
            installer.upgrade_behavior,
            Some(winget_types::installer::UpgradeBehavior::UninstallPrevious)
        );
        let alias = installer
            .nested_installer_files
            .iter()
            .next()
            .and_then(|file| file.portable_command_alias.clone());
        assert_eq!(alias, portable_alias("ketch"));
    }

    #[test]
    fn keeps_detected_values_over_previous_ones() {
        let previous = InstallerManifest {
            installers: vec![Installer {
                upgrade_behavior: Some(winget_types::installer::UpgradeBehavior::UninstallPrevious),
                ..zip_installer(Architecture::X64)
            }],
            ..InstallerManifest::default()
        };
        let mut installer = Installer {
            upgrade_behavior: Some(winget_types::installer::UpgradeBehavior::Install),
            ..zip_installer(Architecture::X64)
        };

        carry_over_chosen_fields(&mut installer, &previous);

        assert_eq!(
            installer.upgrade_behavior,
            Some(winget_types::installer::UpgradeBehavior::Install)
        );
    }

    #[test]
    fn ignores_previous_installers_of_other_architectures() {
        let previous = InstallerManifest {
            installers: vec![Installer {
                upgrade_behavior: Some(winget_types::installer::UpgradeBehavior::UninstallPrevious),
                ..zip_installer(Architecture::Arm64)
            }],
            ..InstallerManifest::default()
        };
        let mut installer = zip_installer(Architecture::X64);

        carry_over_chosen_fields(&mut installer, &previous);

        assert_eq!(installer.upgrade_behavior, None);
    }

    #[test]
    fn fixes_versioned_relative_path() {
        let possible_files = [
            Utf8PathBuf::from("app_1.1.0/app.exe"),
            Utf8PathBuf::from("app_1.1.0/cli.exe"),
        ];
        let nested_file = NestedInstallerFiles {
            relative_file_path: Utf8PathBuf::from("app_1.0.0/cli.exe"),
            portable_command_alias: None,
        };

        assert_eq!(
            fix_relative_path(&nested_file, &possible_files).relative_file_path,
            "app_1.1.0/cli.exe"
        );
    }

    #[test]
    fn a_nested_path_keeps_the_previous_separator() {
        let possible_files = [
            Utf8PathBuf::from("bin/limactl.exe"),
            Utf8PathBuf::from("app_1.1.0/cli.exe"),
        ];
        let fixed = |path: &str| {
            let nested_file = NestedInstallerFiles {
                relative_file_path: Utf8PathBuf::from(path),
                portable_command_alias: None,
            };
            fix_relative_path(&nested_file, &possible_files)
                .relative_file_path
                .to_string()
        };

        assert_eq!(fixed("bin\\limactl.exe"), "bin\\limactl.exe");
        assert_eq!(fixed("app_1.0.0\\cli.exe"), "app_1.1.0\\cli.exe");
    }
}
