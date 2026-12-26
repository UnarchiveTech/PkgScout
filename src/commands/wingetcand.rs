//! `winget-candidates`: projects Homebrew packages that publish a Windows
//! file and have no winget package. Writes a report; submits nothing.

use crate::wingetcand::{self, Entry, Published};
use crate::*;
use anyhow::Context;
use rayon::prelude::*;

const CASK_LIST_URL: &str = "https://formulae.brew.sh/api/cask.json";
const FORMULA_LIST_URL: &str = "https://formulae.brew.sh/api/formula.json";
const CASK_COUNTS_URL: &str = "https://formulae.brew.sh/api/analytics/cask-install/365d.json";
const FORMULA_COUNTS_URL: &str =
    "https://formulae.brew.sh/api/analytics/install-on-request/365d.json";
const FLAGGED_PATH: &str = ".github/policies/flaggedPackages.yml";

#[derive(clap::Args)]
pub struct WingetCandidatesArgs {
    /// State database. Default: `db` in the config file
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// winget-pkgs clone. Default: `repo_root` in the config file
    #[arg(long)]
    pub repo_root: Option<PathBuf>,
    /// Report file
    #[arg(long, default_value = "data/winget_candidates.csv")]
    pub out: PathBuf,
    /// Look at the releases of at most N projects, most installed first
    #[arg(long, default_value_t = 600)]
    pub limit: usize,
    /// Ignore projects whose latest release is older than this many days
    #[arg(long, default_value_t = 365)]
    pub max_age_days: i64,
}

fn download(url: &str) -> Result<String> {
    Ok(http::get(url)
        .timeout(std::time::Duration::from_secs(300))
        .call()?
        .into_string()?)
}

/// Every installer link of every version in a winget-pkgs clone.
fn published(repo_root: &Path) -> Result<Published> {
    let urls: Vec<String> = vanity::list_files(&repo_root.join("manifests"))
        .into_par_iter()
        .flat_map_iter(|(_, _, path)| {
            let text = std::fs::read(path).unwrap_or_default();
            vanity::parse_installers(&String::from_utf8_lossy(&text))
                .into_iter()
                .map(|(url, _)| url)
        })
        .collect();
    anyhow::ensure!(
        !urls.is_empty(),
        "no installer links under {}; point --repo-root at a winget-pkgs clone",
        repo_root.display()
    );
    Published::new(urls.iter().map(String::as_str))
}

pub fn run(args: WingetCandidatesArgs) -> Result<()> {
    let repo_root = args
        .repo_root
        .unwrap_or_else(|| settings().repo_root.clone());
    let winget_links = published(&repo_root)?;
    let token = settings()
        .token()
        .context("winget-candidates needs a GitHub token (GITHUB_TOKEN)")?;
    let db_file = db_path(args.db);
    let state = State::open(&db_file)?;
    let index = state.cached_index()?;
    if index.is_empty() {
        anyhow::bail!(
            "the package index in {} is empty; run `pkgscout index` first",
            db_file.display()
        );
    }
    let known: std::collections::HashSet<String> = index
        .iter()
        .map(|package| package.github_repo.to_ascii_lowercase())
        .collect();
    let names = wingetcand::name_index(index.iter().map(|package| package.package_id.as_str()));

    // Packages winget-pkgs removed for a reason, and ones someone already asks for. Without
    // either list the report could propose them, so a failure stops the run.
    let target = &settings().target_repo;
    let flagged = wingetcand::flagged_words(&download(&format!(
        "https://raw.githubusercontent.com/{target}/HEAD/{FLAGGED_PATH}"
    ))?)?;
    let open_prs = prcheck::open_prs(target, &token)?;
    let requested = wingetcand::name_index(
        wingetcand::requested_ids(open_prs.iter().map(|hit| hit.title.as_str())).into_iter(),
    );

    let cask_counts = wingetcand::install_counts(&download(CASK_COUNTS_URL)?, "cask")?;
    let formula_counts = wingetcand::install_counts(&download(FORMULA_COUNTS_URL)?, "formula")?;
    let mut all = wingetcand::entries(&download(CASK_LIST_URL)?, "cask", &cask_counts)?;
    all.extend(wingetcand::entries(
        &download(FORMULA_LIST_URL)?,
        "formula",
        &formula_counts,
    )?);
    let mut open: Vec<Entry> = wingetcand::by_popularity(all)
        .into_iter()
        .filter(|entry| !known.contains(&entry.repo))
        .filter(|entry| !wingetcand::is_flagged(&flagged, entry))
        .filter(|entry| wingetcand::possible_match(&requested, entry).is_none())
        .collect();
    eprintln!(
        "winget-candidates: {} Homebrew projects with no winget package by repository; checking the first {}",
        open.len(),
        args.limit.min(open.len())
    );
    open.truncate(args.limit);

    let repos: Vec<String> = open.iter().map(|entry| entry.repo.clone()).collect();
    let info = repoinfo::get(&state, &repos, Some(&token));
    let names_of: Vec<&str> = repos.iter().map(String::as_str).collect();
    let nodes = brewcand::latest_release_nodes(&names_of, &token);
    let oldest = chrono::Utc::now() - chrono::Duration::days(args.max_age_days);

    ensure_parent(&args.out)?;
    let mut writer = csv::Writer::from_path(tmp_sibling(&args.out))?;
    writer.write_record([
        "repo",
        "installs",
        "stars",
        "homebrew",
        "tag",
        "published",
        "windows_files",
        "possible_winget_id",
        "release_url",
    ])?;
    let (mut found, mut already) = (0usize, 0usize);
    for (entry, node) in open.iter().zip(&nodes) {
        let repo_info = info.get(&entry.repo);
        let renamed = repo_info.map(|i| i.name_with_owner.to_ascii_lowercase());
        if repo_info.is_some_and(|i| i.archived) || renamed.is_some_and(|r| known.contains(&r)) {
            continue;
        }
        let text = |path: &str| node.pointer(path).and_then(|v| v.as_str()).unwrap_or("");
        let published = text("/latestRelease/publishedAt");
        let recent = chrono::DateTime::parse_from_rfc3339(published)
            .is_ok_and(|at| at.with_timezone(&chrono::Utc) >= oldest);
        let files: Vec<&str> = node
            .pointer("/latestRelease/releaseAssets/nodes")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|asset| asset.get("name")?.as_str())
            .filter(|name| wingetcand::is_windows_file(name))
            .collect();
        if !recent || files.is_empty() {
            continue;
        }
        if winget_links.has(entry, &files) {
            already += 1;
            continue;
        }
        let tag = text("/latestRelease/tagName");
        write_csv_row(
            &mut writer,
            &[
                &entry.repo,
                &entry.installs.to_string(),
                &repo_info.map_or(0, |i| i.stars).to_string(),
                &format!("{}:{}", entry.kind, entry.name),
                tag,
                published.get(..10).unwrap_or(""),
                &files.join("; "),
                wingetcand::possible_match(&names, entry).unwrap_or(""),
                &format!(
                    "https://github.com/{}/releases/tag/{}",
                    entry.repo,
                    crate::releases::encode(tag)
                ),
            ],
        )?;
        found += 1;
    }
    writer.flush()?;
    drop(writer);
    commit_tmp(&args.out)?;
    eprintln!("winget-candidates: left out {already} that winget manifests already download");
    println!(
        "winget-candidates: {found} project(s) with a Windows file and no winget package -> {}",
        args.out.display()
    );
    Ok(())
}
