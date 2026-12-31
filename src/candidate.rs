//! The shared candidate step: every check a row must pass before submission.
//! `plan` runs [`check`] once per candidate and records the result in
//! [`Checks`]; `apply` runs [`verify_before_submit`] right before each
//! submission, so an unchecked or stale row never reaches submission.
//!
//! Checks, in order: vanity flag, tag filter and version clean-up
//! (`tagpick`), GitHub release (draft, prerelease, age), one-to-one asset
//! match (`assets`), current-URL reuse, existing update PR (`prcheck`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

/// What the shared step verified for one plan item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Checks {
    pub tag: bool,
    pub release: bool,
    /// Matched over needed installers, for example `3/3`.
    pub assets: String,
    pub current_urls: bool,
    /// New files exist, are fully uploaded and have a plausible size.
    /// Missing in plans made before this check: such plans must be redone.
    #[serde(default)]
    pub files: bool,
    /// The version matches the style WinGet uses for this package.
    #[serde(default)]
    pub version_style: bool,
    /// When the update-PR search ran; `None` when it was turned off.
    pub pr_checked_at: Option<String>,
    pub checked_at: String,
}

impl Checks {
    /// Every check that decides whether a submission is safe passed.
    pub fn complete(&self) -> bool {
        let assets_ok = self
            .assets
            .split_once('/')
            .map(|(got, need)| got == need && need != "0")
            .unwrap_or(false);
        self.tag && self.release && assets_ok && self.files && self.version_style
    }
}

/// Last check before manifest generation runs: the item went through [`check`],
/// and no open or merged PR has appeared since. A failed search blocks the item.
pub fn verify_before_submit(
    item: &crate::planner::PlanItem,
    token: Option<&str>,
    settings: &crate::config::PlanConfig,
    target_repo: &str,
) -> Result<(), String> {
    let Some(checks) = &item.checks else {
        return Err(
            "unchecked: plan was made without --urls or by an older version; run plan --urls again"
                .into(),
        );
    };
    if !checks.complete() {
        return Err(format!(
            "checks incomplete ({checks:?}); run plan --urls again"
        ));
    }
    if item.urls.is_empty() {
        return Err("no installer URLs".into());
    }
    if settings.file_check {
        crate::filecheck::still_available(&item.urls)?;
    }
    if settings.pr_check {
        let login = crate::settings().my_login();
        let hits = crate::prcheck::update_prs(
            target_repo,
            &item.package_id,
            &item.version,
            token,
            login.as_deref(),
        )
        .map_err(|error| format!("PR check failed (not submitting blind): {error}"))?;
        if let Some(hit) = hits.first() {
            return Err(format!("{} PR already exists: {}", hit.status(), hit.url));
        }
        established(target_repo, &item.package_id, token)?;
    }
    Ok(())
}

/// How long a package must have been in the repository before an update is
/// sent. The validator treats an update of a package it has not published yet as
/// a new package, which waits for weeks instead of hours.
const NEW_PACKAGE_DAYS: i64 = 3;

/// The API address listing the commits of the package's folder made before `until`.
fn older_commit_url(target_repo: &str, package_id: &str, until: &str) -> Option<String> {
    let first = package_id.chars().next()?.to_ascii_lowercase();
    let folder = format!("manifests/{first}/{}", package_id.replace('.', "/"));
    let mut url = url::Url::parse(&format!(
        "https://api.github.com/repos/{target_repo}/commits"
    ))
    .ok()?;
    url.query_pairs_mut()
        .append_pair("path", &folder)
        .append_pair("until", until)
        .append_pair("per_page", "100");
    Some(url.into())
}

/// Refuses a package whose folder has no commit older than `NEW_PACKAGE_DAYS`.
fn established(target_repo: &str, package_id: &str, token: Option<&str>) -> Result<(), String> {
    let until = (chrono::Utc::now() - chrono::Duration::days(NEW_PACKAGE_DAYS))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let url = older_commit_url(target_repo, package_id, &until)
        .ok_or("package age check failed: no address for this package")?;
    let mut request = crate::http::get(&url)
        .set("User-Agent", "pkgscout/0.1 (+package age)")
        .set("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(30));
    if let Some(token) = token {
        request = request.set("Authorization", &format!("Bearer {token}"));
    }
    let commits: serde_json::Value = request
        .call()
        .map_err(|error| format!("package age check failed (not submitting blind): {error}"))?
        .into_json()
        .map_err(|error| format!("package age check failed (not submitting blind): {error}"))?;
    judge_age(package_id, &commits)
}

fn judge_age(package_id: &str, commits: &serde_json::Value) -> Result<(), String> {
    match commits.as_array() {
        Some(list)
            if list
                .iter()
                .any(|commit| !names_sub_package(commit, package_id)) =>
        {
            Ok(())
        }
        Some(_) => Err(format!(
            "the package was added less than {NEW_PACKAGE_DAYS} days ago; waiting until it is published"
        )),
        None => Err("package age check failed: unexpected answer".into()),
    }
}

/// Whether the commit title names a package stored inside this package's folder,
/// such as `A.B.C` for `A.B`. Its history says nothing about the age of `A.B`.
fn names_sub_package(commit: &serde_json::Value, package_id: &str) -> bool {
    let message = commit["commit"]["message"].as_str().unwrap_or_default();
    let title = message
        .lines()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let prefix = format!("{}.", package_id.to_ascii_lowercase());
    title.match_indices(&prefix).any(|(at, found)| {
        title[at + found.len()..].starts_with(|next: char| next.is_ascii_alphanumeric())
    })
}

#[cfg(test)]
mod package_age_tests {
    use super::{judge_age, older_commit_url};

    #[test]
    fn the_package_folder_is_asked_for_an_older_commit() {
        let url = older_commit_url("o/r", "Pdm-project.pdm", "2026-01-01T00:00:00Z").unwrap();
        assert_eq!(
            url,
            "https://api.github.com/repos/o/r/commits?path=manifests%2Fp%2FPdm-project%2Fpdm&until=2026-01-01T00%3A00%3A00Z&per_page=100"
        );
        assert_eq!(older_commit_url("o/r", "", "x"), None);
    }

    #[test]
    fn a_package_without_an_older_commit_waits() {
        assert!(judge_age("A.B", &serde_json::json!([{ "sha": "a" }])).is_ok());
        assert!(
            judge_age("A.B", &serde_json::json!([]))
                .unwrap_err()
                .contains("less than 3 days")
        );
        assert!(judge_age("A.B", &serde_json::json!({ "message": "rate limit" })).is_err());
    }

    #[test]
    fn the_history_of_a_sub_package_does_not_count() {
        let commit = |title: &str| serde_json::json!({ "commit": { "message": title } });
        let sub = commit("New version: XGo.LLGo.MSVC version 1.0.6 (#1)");
        assert!(judge_age("XGo.LLGo", &serde_json::json!([sub])).is_err());
        let own = commit("New version: XGo.LLGo version 1.0.10 (#2)");
        assert!(judge_age("XGo.LLGo", &serde_json::json!([sub, own])).is_ok());
        let full_stop = commit("Remove XGo.LLGo.");
        assert!(judge_age("XGo.LLGo", &serde_json::json!([full_stop])).is_ok());
    }
}

/// Age in hours of an ISO-8601 UTC time such as `2024-05-01T12:00:00Z`.
fn age_hours(published_at: &str) -> Option<f64> {
    let published = crate::rfc3339_epoch(published_at)?;
    Some((crate::now_epoch() - published) / 3600.0)
}

/// Newest WinGet version of a package and its installer entries.
pub type CurrentManifest = (String, Vec<crate::assets::CurrentInstaller>);

/// The newest manifest of every indexed package, keyed by lower-case
/// identifier. Every package, not only the update candidates: the check for
/// a renamed project reads the packages that have nothing to update.
pub fn current_from_index(
    packages: &[crate::index::PackageRef],
) -> HashMap<String, CurrentManifest> {
    packages
        .iter()
        .filter_map(|package| {
            let text = std::fs::read_to_string(&package.manifest_path).ok()?;
            Some((
                package.package_id.to_ascii_lowercase(),
                (
                    package.winget_version.clone(),
                    crate::assets::parse_current(&text),
                ),
            ))
        })
        .collect()
}

pub struct PlanOptions {
    pub resolve_urls: bool,
    pub limit: Option<usize>,
    pub allow_vanity: bool,
    pub check_current_urls: bool,
    /// Keyed by lower-case package identifier.
    pub current: HashMap<String, CurrentManifest>,
    pub settings: crate::config::PlanConfig,
    pub target_repo: String,
    /// Check at most this many candidates over the network this run; the
    /// rest wait for the next run. Reused results do not count.
    pub max_checks: Option<usize>,
    /// Ignore saved plan results and check everything again.
    pub force: bool,
    /// Non-GitHub source per lower-case package id (`gitlab:<url>` etc.),
    /// from the index.
    pub extra_sources: HashMap<String, String>,
    /// Your GitHub login, to tell your PRs from others' in the history.
    pub my_login: Option<String>,
    /// Releases by `repo@tag`, used instead of a REST lookup when present:
    /// filled by the batched GraphQL lookup, or saved data in tests.
    pub fixed_releases: HashMap<String, crate::planner::Release>,
    /// Every open PR of the target repository, fetched once per run.
    /// `None` when it could not be fetched (then each package is searched).
    pub open_prs: Option<Vec<crate::prcheck::PrHit>>,
    /// Fetch the open-PR list inside the plan when `open_prs` is empty and
    /// at least one candidate needs checking.
    pub fetch_open_prs: bool,
    /// Shared pacing for parallel checks.
    pub pacer: Pacer,
}

pub fn update_command(
    package_id: &str,
    version: &str,
    urls: &[String],
    release_notes_url: Option<&str>,
) -> String {
    use crate::commands::checks::shell_quote;
    let mut command = format!(
        "pkgscout update {} --version {}",
        shell_quote(package_id),
        shell_quote(version)
    );
    if !urls.is_empty() {
        // pkgscout update takes `--urls <URLS>...` as separate arguments, not a list.
        let quoted_urls: Vec<String> = urls.iter().map(|url| shell_quote(url)).collect();
        command.push_str(&format!(" --urls {}", quoted_urls.join(" ")));
    }
    if let Some(url) = release_notes_url {
        command.push_str(&format!(" --release-notes-url {}", shell_quote(url)));
    }
    command.push_str(" --submit");
    command
}

/// Spaces out GitHub calls across parallel checks: each kind of call waits
/// for its own turn, at least `gap` after the previous one.
#[derive(Debug, Default)]
pub struct Pacer {
    rest: std::sync::Mutex<Option<std::time::Instant>>,
    search: std::sync::Mutex<Option<std::time::Instant>>,
}

impl Pacer {
    fn wait(slot: &std::sync::Mutex<Option<std::time::Instant>>, gap: Duration) {
        let now = std::time::Instant::now();
        let start = {
            let mut next = slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let start = next.map(|at| at.max(now)).unwrap_or(now);
            *next = Some(start + gap);
            start
        };
        if start > now {
            std::thread::sleep(start - now);
        }
    }

    pub fn rest(&self, gap: Duration) {
        Self::wait(&self.rest, gap);
    }

    pub fn search(&self, gap: Duration) {
        Self::wait(&self.search, gap);
    }
}

/// Looks the release up and rejects drafts, disallowed prereleases and releases that are
/// too fresh.
fn fetch_and_vet_release(
    candidate: &crate::planner::Candidate,
    tag: &str,
    version: &str,
    token: Option<&str>,
    options: &PlanOptions,
) -> std::result::Result<crate::planner::Release, String> {
    let is_github = candidate.repo.contains('/');
    let delay = Duration::from_millis(options.settings.rest_delay_ms);
    let fixed = options
        .fixed_releases
        .get(&format!("{}@{tag}", candidate.repo))
        .cloned();
    let release = if let Some(release) = fixed {
        Ok(release)
    } else if is_github {
        options.pacer.rest(delay);
        crate::planner::fetch_release(&candidate.repo, tag, token, delay)
    } else {
        let source = options
            .extra_sources
            .get(&candidate.package_id.to_ascii_lowercase())
            .ok_or_else(|| format!("{} source: package not in the index", candidate.repo))?;
        let (kind, url) = source.split_once(':').unwrap_or(("", ""));
        crate::releases::fetch(kind, url, tag, version)
    }
    .map_err(|error| format!("release lookup failed: {error}"))?;
    if release.draft {
        return Err("release is a draft".into());
    }
    if release.prerelease && !options.settings.allow_prerelease {
        return Err("GitHub marks the release as a prerelease".into());
    }
    if is_stale_release(release.published_at.as_deref()) {
        return Err("stale: release is older than 2.5 years".into());
    }
    if options.settings.min_release_age_hours > 0.0
        && let Some(age) = release.published_at.as_deref().and_then(age_hours)
        && age < options.settings.min_release_age_hours
    {
        return Err(format!(
            "release is {age:.1}h old, younger than min_release_age_hours"
        ));
    }
    Ok(release)
}

/// A new file of another installer kind (Inno -> NSIS, MSI -> EXE) causes manifest generation
/// to fail or produce a wrong manifest.
fn check_installer_types(
    matched: &crate::assets::MatchResult,
    installers: &[crate::assets::CurrentInstaller],
) -> std::result::Result<(), String> {
    for (new_url, old_url) in matched.urls.iter().zip(matched.replaces.iter()) {
        let current_type = installers
            .iter()
            .find(|installer| installer.url.eq_ignore_ascii_case(old_url))
            .and_then(|installer| installer.installer_type.as_deref());
        if crate::filecheck::comparable(current_type.unwrap_or("")).is_none() {
            continue;
        }
        if let Some(sniffed) = crate::filecheck::sniff_type(new_url)
            && let Some((was, now)) = crate::filecheck::type_change(current_type, sniffed)
        {
            return Err(format!(
                "review: installer type changed from {was} to {now}: {new_url}"
            ));
        }
    }

    Ok(())
}

/// Repos whose latest release is older than ~2.5 years are considered stale.
pub const STALE_RELEASE_HOURS: f64 = 912.0 * 24.0;

/// True when a release timestamp is older than [`STALE_RELEASE_HOURS`] (~2.5 years).
pub fn is_stale_release(published_at: Option<&str>) -> bool {
    published_at
        .and_then(age_hours)
        .is_some_and(|hours| hours >= STALE_RELEASE_HOURS)
}

/// Checks the package's PR history; returns the time of the check.
fn check_pr_history(
    candidate: &crate::planner::Candidate,
    version: &str,
    release: &crate::planner::Release,
    token: Option<&str>,
    options: &PlanOptions,
) -> std::result::Result<String, String> {
    options
        .pacer
        .search(Duration::from_millis(options.settings.search_delay_ms));
    // One search gives the package's whole PR history: a PR for this
    // version, someone else keeping the package updated, or your own
    // PRs being closed again and again.
    let hits = crate::prcheck::package_prs(&options.target_repo, &candidate.package_id, token)
        .map_err(|error| format!("PR check failed (not submitting blind): {error}"))?;
    let rules = crate::prcheck::HistoryRules {
        my_login: options.my_login.as_deref(),
        maintainer_prs: options.settings.maintainer_prs,
        maintainer_grace_hours: options.settings.maintainer_grace_hours,
        release_age_hours: release.published_at.as_deref().and_then(age_hours),
    };
    match crate::prcheck::judge_history(&hits, &candidate.package_id, version, &rules) {
        crate::prcheck::History::Clear => {}
        crate::prcheck::History::Duplicate(hit) => {
            return Err(format!("{} PR already exists: {}", hit.status(), hit.url));
        }
        crate::prcheck::History::Maintained { author, count } => {
            return Err(format!(
                "maintained by @{author}: the last {count} updates were all theirs (publisher bot or maintainer); planned only if they have not submitted after {}h",
                options.settings.maintainer_grace_hours
            ));
        }
        crate::prcheck::History::YoursRejected { closed, of, latest } => {
            return Err(format!(
                "review: {closed} of your last {of} PRs for this package were closed without merge (latest {latest})"
            ));
        }
    }
    Ok(crate::now_iso())
}

/// Check one candidate and, when it passes, build its plan item.
pub fn check(
    candidate: &crate::planner::Candidate,
    token: Option<&str>,
    options: &PlanOptions,
) -> std::result::Result<crate::planner::PlanItem, String> {
    if candidate.vanity_url && !options.allow_vanity {
        return Err("vanity URL: one installer URL is reused across versions with different hashes (use --allow-vanity)".into());
    }
    let tag = candidate.tag().to_string();
    // A sweep CSV keeps the raw tag next to the version it chose, using the package's learned
    // tag pattern and its sibling packages. Judging the tag again here without those would
    // reject tags the sweep rightly accepted, so the chosen version stands.
    let version = if candidate.upstream_tag.is_empty() || candidate.upstream_version.is_empty() {
        crate::tagpick::judge(
            &tag,
            &candidate.package_id,
            &candidate.winget_version,
            false,
        )
        .map_err(|reason| format!("tag filter: {reason:?}"))?
    } else {
        candidate.upstream_version.clone()
    };
    let version = crate::tagpick::fit_style(&version, &candidate.winget_version)
        .map_err(|why| format!("review: {why}"))?;

    if !options.resolve_urls {
        return Ok(crate::planner::PlanItem {
            package_id: candidate.package_id.clone(),
            repo: candidate.repo.clone(),
            command: update_command(&candidate.package_id, &version, &[], None),
            version,
            tag,
            urls: Vec::new(),
            vanity_url: candidate.vanity_url,
            published_at: None,
            // Nothing beyond the tag was checked: apply refuses this item.
            checks: None,
            release_notes_url: None,
        });
    }

    let is_github = candidate.repo.contains('/');
    // Duplicate check against the open-PR list first: it costs nothing and
    // saves the release lookup for packages that already have a PR.
    if let Some(open) = &options.open_prs
        && let Some(hit) = crate::prcheck::open_duplicate(open, &candidate.package_id, &version)
    {
        return Err(format!("open PR already exists: {}", hit.url));
    }
    if let Some(open) = &options.open_prs
        && let Some(login) = options.my_login.as_deref()
        && let Some(hit) = crate::prcheck::open_by_others(open, &candidate.package_id, login)
    {
        return Err(format!(
            "someone else has an open PR for this package: {}",
            hit.url
        ));
    }
    let Some((current_version, installers)) = options
        .current
        .get(&candidate.package_id.to_ascii_lowercase())
    else {
        return Err("current manifest not found in winget-pkgs".into());
    };
    if installers.is_empty() {
        return Err("current manifest has no InstallerUrl entries".into());
    }

    let release = fetch_and_vet_release(candidate, &tag, &version, token, options)?;

    // SourceForge lists files for a whole project, where another product
    // can share an extension and architecture: only exact name templates.
    let matched = if candidate.repo == "sourceforge" {
        crate::assets::match_assets_exact(installers, &release.assets, current_version, &version)
    } else if candidate.repo == "rule" {
        crate::assets::match_by_url(installers, &release.assets, current_version, &version)
    } else {
        crate::assets::match_assets(installers, &release.assets, current_version, &version)
    };
    if !matched.complete() {
        let windows_assets = release
            .assets
            .iter()
            .filter(|url| crate::assets::extension_of(url).is_some())
            .count();
        return Err(format!(
            "assets: matched {} of {} installers ({} installer-type assets in release); unmatched: {}",
            matched.urls.len(),
            matched.needed,
            windows_assets,
            matched.unmatched.join(" ")
        ));
    }

    if let Some(other) = file_of_another_package(
        &options.current,
        &candidate.package_id,
        &version,
        &matched.urls,
    ) {
        return Err(format!("these files are the ones of {other}"));
    }

    if let Some(other) = same_files_elsewhere(
        &options.current,
        &candidate.package_id,
        &version,
        &matched.urls,
    ) {
        return Err(format!(
            "another package already publishes these files: {other} (renamed project?)"
        ));
    }

    if options.check_current_urls
        && let Some(url) = matched.urls.iter().find(|url| {
            installers
                .iter()
                .any(|old| old.url.eq_ignore_ascii_case(url))
        })
    {
        return Err(format!(
            "new installer URL equals the current one (vanity URL, hash would change): {url}"
        ));
    }

    // Signs of a likely validation failure, from the file list; a
    // certificate next to an MSIX package also gets its signature read.
    let flags = crate::risk::detect(&release.assets, &matched.urls);
    if let Some(reason) = crate::risk::skip_reason(
        &crate::settings().risk,
        &candidate.package_id,
        &flags,
        || {
            let url = matched
                .urls
                .iter()
                .find(|url| crate::risk::is_package_or_zip(url))
                .ok_or("no package file to read")?;
            crate::risk::signer_of_url(url, release.asset_info.get(url).map(|info| info.0))
        },
    ) {
        return Err(reason);
    }

    if options.settings.file_check {
        let pairs: Vec<(String, String)> = matched
            .urls
            .iter()
            .cloned()
            .zip(matched.replaces.iter().cloned())
            .collect();
        crate::filecheck::check(
            &pairs,
            &release.asset_info,
            options.settings.max_size_change,
        )
        .map_err(|why| format!("file check: {why}"))?;
    }
    if options.settings.type_check {
        check_installer_types(&matched, installers)?;
    }

    let (matched_count, matched_needed) = (matched.urls.len(), matched.needed);
    // GitHub: the engine fills release notes itself; other hosts need it given.
    let release_notes_url = if is_github {
        None
    } else {
        release.page_url.clone()
    };
    let pr_checked_at = if options.settings.pr_check {
        Some(check_pr_history(
            candidate, &version, &release, token, options,
        )?)
    } else {
        None
    };

    Ok(crate::planner::PlanItem {
        package_id: candidate.package_id.clone(),
        repo: candidate.repo.clone(),
        command: update_command(
            &candidate.package_id,
            &version,
            &matched.urls,
            release_notes_url.as_deref(),
        ),
        version,
        tag,
        urls: matched.urls,
        vanity_url: candidate.vanity_url,
        published_at: release.published_at,
        checks: Some(Checks {
            tag: true,
            release: true,
            assets: format!("{}/{}", matched_count, matched_needed),
            current_urls: options.check_current_urls,
            // Off by config counts as accepted, like pr_check.
            files: true,
            version_style: true,
            pr_checked_at,
            checked_at: crate::now_iso(),
        }),
        release_notes_url,
    })
}

/// A URL with its version replaced by `{v}`, lower case, so the same release
/// files of two versions compare equal. `None` when the version is not in it.
fn url_template(url: &str, version: &str) -> Option<String> {
    let url = url.to_ascii_lowercase();
    let version = version.to_ascii_lowercase();
    (!version.is_empty() && url.contains(&version)).then(|| url.replace(&version, "{v}"))
}

/// Another package that already offers these files at this version or a
/// newer one: its current installer URLs are the new URLs with another
/// version. This is a project that was renamed (the old package stays in
/// winget-pkgs, a new one carries the updates), where an update of the old
/// package duplicates the new one. Returns `package version`.
///
/// Packages of another version line (`Python.Python.3.11` next to `3.12`,
/// an LTS next to the current major) name their files the same way and are
/// not counted.
fn same_files_elsewhere(
    current: &HashMap<String, CurrentManifest>,
    package_id: &str,
    new_version: &str,
    new_urls: &[String],
) -> Option<String> {
    let wanted: Vec<String> = new_urls
        .iter()
        .filter_map(|url| url_template(url, new_version))
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let own = package_id.to_ascii_lowercase();
    current
        .iter()
        .filter(|(id, _)| **id != own)
        .filter(|(_, (version, _))| {
            crate::version::compare_versions_natural(version, new_version)
                != std::cmp::Ordering::Less
        })
        .filter(|(_, (version, installers))| {
            installers.iter().any(|installer| {
                url_template(&installer.url, version).is_some_and(|t| wanted.contains(&t))
            })
        })
        // The first by name, so the reason does not change between runs.
        .filter(|(id, (version, _))| same_line(&own, new_version, id, version))
        .min_by_key(|(id, _)| *id)
        .map(|(id, (version, _))| format!("{id} {version}"))
}

/// A new file that this package never listed under that name but another
/// package does, such as the main program's installer offered for its
/// helper. Returns `package version`.
fn file_of_another_package(
    current: &HashMap<String, CurrentManifest>,
    package_id: &str,
    new_version: &str,
    new_urls: &[String],
) -> Option<String> {
    let own = package_id.to_ascii_lowercase();
    let (own_version, own_installers) = current.get(&own)?;
    let listed: Vec<String> = own_installers
        .iter()
        .filter_map(|installer| url_template(&installer.url, own_version))
        .collect();
    let unfamiliar: Vec<String> = new_urls
        .iter()
        .filter_map(|url| url_template(url, new_version))
        .filter(|template| !listed.contains(template))
        .collect();
    if unfamiliar.is_empty() {
        return None;
    }
    current
        .iter()
        .filter(|(id, _)| **id != own)
        .filter(|(_, (version, installers))| {
            installers.iter().any(|installer| {
                url_template(&installer.url, version).is_some_and(|t| unfamiliar.contains(&t))
            })
        })
        .min_by_key(|(id, _)| *id)
        .map(|(id, (version, _))| format!("{id} {version}"))
}

/// Whether two packages' versions are on one version line: the same major,
/// or as many leading numbers as either identifier pins.
fn same_line(id: &str, version: &str, other_id: &str, other_version: &str) -> bool {
    let kept = crate::tagpick::pinned_parts(id, version, false)
        .max(crate::tagpick::pinned_parts(other_id, other_version, false))
        .max(1);
    let line = |version: &str| -> Vec<String> {
        crate::tagpick::leading_numbers(version)
            .into_iter()
            .take(kept)
            .collect()
    };
    line(version) == line(other_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::CurrentInstaller;

    fn installer(url: &str) -> CurrentInstaller {
        CurrentInstaller {
            url: url.to_string(),
            architecture: Some("x64".into()),
            portable: false,
            installer_type: Some("nullsoft".into()),
        }
    }

    fn manifests(entries: &[(&str, &str, &str)]) -> HashMap<String, CurrentManifest> {
        entries
            .iter()
            .map(|(id, version, url)| {
                (
                    id.to_ascii_lowercase(),
                    (version.to_string(), vec![installer(url)]),
                )
            })
            .collect()
    }

    const NEW: &str = "https://github.com/nextai-translator/nextai-translator/releases/download/v0.6.85/NextAI.Translator_0.6.85_x64-setup.exe";

    #[test]
    fn a_renamed_project_is_found_by_its_file_names() {
        let current = manifests(&[
            // The old package, abandoned long ago.
            (
                "yetone.OpenAITranslator",
                "0.6.43",
                "https://github.com/nextai-translator/nextai-translator/releases/download/v0.6.43/NextAI.Translator_0.6.43_x64-setup.exe",
            ),
            // The new package, already one version ahead.
            (
                "yetone.NextAITranslator",
                "0.6.86",
                "https://github.com/nextai-translator/nextai-translator/releases/download/v0.6.86/NextAI.Translator_0.6.86_x64-setup.exe",
            ),
        ]);
        let urls = [NEW.to_string()];
        assert_eq!(
            same_files_elsewhere(&current, "yetone.OpenAITranslator", "0.6.85", &urls).as_deref(),
            Some("yetone.nextaitranslator 0.6.86")
        );
        // The new package itself is not blocked by the old one: the old
        // package is older than the version it offers.
        assert_eq!(
            same_files_elsewhere(&current, "yetone.NextAITranslator", "0.6.85", &urls),
            None
        );
    }

    #[test]
    fn packages_with_nothing_to_update_are_loaded_and_block() {
        let root = std::env::temp_dir().join(format!("pkgscout-renamed-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let package = |id: &str, version: &str| {
            let path = root.join(format!("{id}.installer.yaml"));
            let url = NEW.replace("0.6.85", version);
            std::fs::write(
                &path,
                format!("Installers:\n- Architecture: x64\n  InstallerUrl: {url}\n"),
            )
            .unwrap();
            crate::index::PackageRef {
                package_id: id.to_string(),
                winget_version: version.to_string(),
                github_repo: "nextai-translator/nextai-translator".into(),
                manifest_path: path,
                extra_source: String::new(),
                versions: vec![version.to_string()],
            }
        };
        // Only the first is a candidate; the second is up to date.
        let current = current_from_index(&[
            package("yetone.OpenAITranslator", "0.6.43"),
            package("yetone.NextAITranslator", "0.6.85"),
        ]);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            same_files_elsewhere(
                &current,
                "yetone.OpenAITranslator",
                "0.6.85",
                &[NEW.to_string()]
            )
            .as_deref(),
            Some("yetone.nextaitranslator 0.6.85")
        );
    }

    #[test]
    fn other_version_lines_do_not_block() {
        let url = |version: &str| format!("https://e.com/v{version}/tool-{version}.exe");
        let blocked = |own: &str, new: &str, other: &str, version: &str| {
            let current = manifests(&[(other, version, &url(version))]);
            same_files_elsewhere(&current, own, new, &[url(new)]).is_some()
        };
        // Lines named in the identifier.
        assert!(!blocked(
            "Foo.Tool.3.11",
            "3.11.10",
            "Foo.Tool.3.12",
            "3.12.1"
        ));
        // Lines on different majors, without a number in the identifier.
        assert!(!blocked("Foo.Tool.LTS", "20.1.0", "Foo.Tool", "22.0.0"));
        // A renamed project on the same line.
        assert!(blocked("Foo.Old", "1.2.0", "Foo.New", "1.3.0"));
    }

    #[test]
    fn another_packages_file_is_refused_at_any_version() {
        let url =
            |name: &str, version: &str| format!("https://e.com/v{version}/{name}_{version}.exe");
        let current = manifests(&[
            (
                "gittuf.git-remote-gittuf",
                "0.16.0",
                &url("git-remote-gittuf", "0.16.0"),
            ),
            ("gittuf.gittuf", "0.18.0", &url("gittuf", "0.18.0")),
        ]);
        let found = |id: &str, name: &str| {
            file_of_another_package(&current, id, "0.19.0", &[url(name, "0.19.0")])
        };
        assert_eq!(
            found("gittuf.git-remote-gittuf", "gittuf").as_deref(),
            Some("gittuf.gittuf 0.18.0")
        );
        assert_eq!(found("gittuf.git-remote-gittuf", "git-remote-gittuf"), None);
        assert_eq!(found("gittuf.gittuf", "gittuf"), None);
    }

    #[test]
    fn older_packages_and_other_files_do_not_block() {
        let current = manifests(&[
            (
                "Other.Package",
                "0.6.80",
                "https://github.com/nextai-translator/nextai-translator/releases/download/v0.6.80/NextAI.Translator_0.6.80_x64-setup.exe",
            ),
            (
                "Other.Tool",
                "9.0.0",
                "https://example.com/tool/9.0.0/tool-9.0.0.exe",
            ),
        ]);
        let urls = [NEW.to_string()];
        // The other package is older than 0.6.85, so ours is the newer one.
        assert_eq!(
            same_files_elsewhere(&current, "yetone.OpenAITranslator", "0.6.85", &urls),
            None
        );
        // A URL without the version in it cannot be compared.
        assert_eq!(
            same_files_elsewhere(
                &current,
                "A.B",
                "1.0",
                &["https://example.com/latest.exe".to_string()]
            ),
            None
        );
    }
}
