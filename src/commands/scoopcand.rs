//! `scoop-candidates`: popular GitHub projects with a winget package and a
//! Windows release but no manifest in the main Scoop buckets. Writes a
//! report; submits nothing.

use crate::brewcand::{self, CaskIndex};
use crate::scoopcand::{self, WinRelease};
use crate::*;
use anyhow::Context;

/// Buckets whose apps count as already in Scoop: (owner/repository).
const BUCKETS: [&str; 5] = [
    "ScoopInstaller/Main",
    "ScoopInstaller/Extras",
    "ScoopInstaller/Versions",
    "ScoopInstaller/Nonportable",
    "ScoopInstaller/Games",
];

#[derive(clap::Args)]
pub struct ScoopCandidatesArgs {
    /// State database. Default: `db` in the config file
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// Report file
    #[arg(long, default_value = "data/scoop_candidates.csv")]
    pub out: PathBuf,
    /// Fewest GitHub stars
    #[arg(long, default_value_t = 100)]
    pub min_stars: u64,
    /// Look at the releases of at most N projects, most starred first
    #[arg(long, default_value_t = 400)]
    pub limit: usize,
    /// Ignore projects whose latest release is older than this many days
    #[arg(long, default_value_t = 730)]
    pub max_age_days: i64,
    /// Only list projects that publish a zip or 7z archive (no installer)
    #[arg(long)]
    pub portable_only: bool,
}

fn bucket_listing(bucket: &str, token: &str) -> Result<Vec<String>> {
    let url = format!("https://api.github.com/repos/{bucket}/git/trees/HEAD?recursive=1");
    let body = http::get(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "pkgscout/0.1 (+scoop candidates)")
        .timeout(std::time::Duration::from_secs(120))
        .call()
        .with_context(|| format!("cannot list the {bucket} bucket"))?
        .into_string()?;
    scoopcand::bucket_names(&body).with_context(|| format!("bucket {bucket}"))
}

pub fn run(args: ScoopCandidatesArgs) -> Result<()> {
    let config = settings();
    let token = config
        .token()
        .context("scoop-candidates needs a GitHub token (GITHUB_TOKEN)")?;
    let db_file = db_path(args.db);
    let state = State::open(&db_file)?;

    // One winget package per GitHub project (the first id, alphabetically).
    let mut projects: std::collections::BTreeMap<String, String> = Default::default();
    for package in state.cached_index()? {
        if package.github_repo.contains('/') {
            projects
                .entry(package.github_repo.to_ascii_lowercase())
                .or_insert(package.package_id);
        }
    }
    if projects.is_empty() {
        anyhow::bail!(
            "the package index in {} has no GitHub projects; run `pkgscout index` first",
            db_file.display()
        );
    }
    let repos: Vec<String> = projects.keys().cloned().collect();
    eprintln!(
        "scoop-candidates: {} GitHub projects in the index",
        repos.len()
    );
    let info = repoinfo::get(&state, &repos, Some(&token));

    // Names of the apps Scoop already has.
    let mut scoop = CaskIndex::default();
    for bucket in BUCKETS {
        let names = bucket_listing(bucket, &token)?;
        eprintln!("scoop-candidates: {} apps in {bucket}", names.len());
        scoop.tokens.extend(names);
    }

    let mut open: Vec<(&String, u64, String)> = Vec::new();
    for repo in &repos {
        let Some(found) = info.get(repo) else {
            continue;
        };
        let current = found.name_with_owner.to_ascii_lowercase();
        let repo_name = current.rsplit('/').next().unwrap_or("");
        let repo_token = brewcand::token_for(repo_name);
        // The app name winget uses: the last part of the package id.
        let id_token = projects
            .get(repo)
            .and_then(|id| id.rsplit('.').next())
            .map(brewcand::token_for)
            .unwrap_or_default();
        if found.archived
            || found.stars < args.min_stars
            || scoop.has_name(&repo_token)
            || scoop.has_name(&id_token)
        {
            continue;
        }
        open.push((repo, found.stars, repo_token));
    }
    open.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    eprintln!(
        "scoop-candidates: {} projects with {}+ stars and no Scoop app; checking the first {}",
        open.len(),
        args.min_stars,
        args.limit.min(open.len())
    );
    open.truncate(args.limit);

    let names: Vec<&str> = open.iter().map(|(repo, _, _)| repo.as_str()).collect();
    let nodes = brewcand::latest_release_nodes(&names, &token);
    let oldest = chrono::Utc::now() - chrono::Duration::days(args.max_age_days);
    let mut found: Vec<(&String, u64, String, WinRelease)> = Vec::new();
    for ((repo, stars, name), node) in open.iter().zip(&nodes) {
        let Some(release) = scoopcand::win_release(node) else {
            continue;
        };
        let recent = chrono::DateTime::parse_from_rfc3339(&release.published)
            .map(|at| at.with_timezone(&chrono::Utc) >= oldest)
            .unwrap_or(false);
        let portable = release.assets.iter().any(|asset| asset.portable());
        if recent && (portable || !args.portable_only) {
            found.push((repo, *stars, name.clone(), release));
        }
    }

    // One row per app name: the same app listed under several winget
    // packages (a beta channel, a renamed repository) is reported once.
    let winget_id = |repo: &String| projects.get(repo).cloned().unwrap_or_default();
    let keys: Vec<(String, bool)> = found
        .iter()
        .map(|(repo, _, name, _)| (name.clone(), brewcand::is_prerelease_id(&winget_id(repo))))
        .collect();
    let kept = brewcand::keep_one_per_token(&keys);
    let found: Vec<_> = kept.iter().map(|&i| found[i].clone()).collect();

    ensure_parent(&args.out)?;
    let mut writer = csv::Writer::from_path(tmp_sibling(&args.out))?;
    writer.write_record([
        "repo",
        "stars",
        "winget_id",
        "scoop_name",
        "tag",
        "published",
        "portable",
        "architectures",
        "files",
        "release_url",
        "note",
    ])?;
    for (repo, stars, name, release) in &found {
        let mut arches: Vec<&str> = release.assets.iter().map(|a| a.arch).collect();
        arches.sort_unstable();
        arches.dedup();
        let arches_text = arches.join(" ");
        let files_text = release
            .assets
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        let release_url = format!(
            "https://github.com/{repo}/releases/tag/{}",
            releases::encode(&release.tag)
        );
        let portable = release.assets.iter().any(|asset| asset.portable());
        writer.write_record([
            csv_cell(repo),
            stars.to_string(),
            csv_cell(projects.get(*repo).map(String::as_str).unwrap_or("")),
            csv_cell(name),
            csv_cell(&release.tag),
            release.published.get(..10).unwrap_or("").into(),
            if portable { "yes" } else { "no" }.into(),
            csv_cell(&arches_text),
            csv_cell(&files_text),
            csv_cell(&release_url),
            if brewcand::is_prerelease_id(&winget_id(repo)) {
                "winget package is a pre-release channel".to_string()
            } else {
                String::new()
            },
        ])?;
    }
    writer.flush()?;
    drop(writer);
    commit_tmp(&args.out)?;
    println!(
        "scoop-candidates: {} project(s) with a Windows release and no Scoop app -> {}",
        found.len(),
        args.out.display()
    );
    Ok(())
}
