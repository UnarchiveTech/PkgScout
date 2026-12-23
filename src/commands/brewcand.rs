//! `brew-candidates`: popular GitHub projects with a winget package and a
//! macOS installer but no Homebrew cask. Writes a report; submits nothing.

use crate::brewcand::{self, MacRelease};
use crate::*;
use anyhow::Context;

const CASK_LIST_URL: &str = "https://formulae.brew.sh/api/cask.json";
const FORMULA_LIST_URL: &str = "https://formulae.brew.sh/api/formula.json";

#[derive(clap::Args)]
pub struct BrewCandidatesArgs {
    /// State database. Default: `db` in the config file
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// Report file
    #[arg(long, default_value = "data/brew_candidates.csv")]
    pub out: PathBuf,
    /// Homebrew's cask.json from a file instead of the website
    #[arg(long)]
    pub casks: Option<PathBuf>,
    /// Fewest GitHub stars (Homebrew's usual bar for a new cask is 75)
    #[arg(long, default_value_t = 75)]
    pub min_stars: u64,
    /// Look at the releases of at most N projects, most starred first
    #[arg(long, default_value_t = 400)]
    pub limit: usize,
    /// Ignore projects whose latest release is older than this many days
    #[arg(long, default_value_t = 730)]
    pub max_age_days: i64,
}

pub fn run(args: BrewCandidatesArgs) -> Result<()> {
    let config = settings();
    let token = config
        .token()
        .context("brew-candidates needs a GitHub token (GITHUB_TOKEN)")?;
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
        "brew-candidates: {} GitHub projects in the index",
        repos.len()
    );
    let info = repoinfo::get(&state, &repos, Some(&token));

    let cask_json = match &args.casks {
        Some(path) => std::fs::read_to_string(path)?,
        None => http::get(CASK_LIST_URL)
            .timeout(std::time::Duration::from_secs(180))
            .call()?
            .into_string()?,
    };
    let mut casks = brewcand::cask_index(&cask_json)?;
    let formula_json = http::get(FORMULA_LIST_URL)
        .timeout(std::time::Duration::from_secs(300))
        .call()?
        .into_string()?;
    brewcand::add_formulae(&mut casks, &formula_json)?;
    eprintln!(
        "brew-candidates: {} casks and formulae in Homebrew",
        casks.tokens.len()
    );

    // Popular, active and not in Homebrew yet, most starred first.
    let mut open: Vec<(&String, u64, String)> = Vec::new();
    for repo in &repos {
        let Some(found) = info.get(repo) else {
            continue;
        };
        let current = found.name_with_owner.to_ascii_lowercase();
        let name = current.rsplit('/').next().unwrap_or("");
        let token_name = brewcand::token_for(name);
        if found.archived
            || found.stars < args.min_stars
            || casks.repos.contains(repo)
            || casks.repos.contains(&current)
            || casks.has_name(&token_name)
        {
            continue;
        }
        open.push((repo, found.stars, token_name));
    }
    open.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    eprintln!(
        "brew-candidates: {} projects with {}+ stars and no cask; checking the first {}",
        open.len(),
        args.min_stars,
        args.limit.min(open.len())
    );
    open.truncate(args.limit);

    let oldest = chrono::Utc::now() - chrono::Duration::days(args.max_age_days);
    let mut found: Vec<(&String, u64, String, MacRelease)> = Vec::new();
    let names: Vec<&str> = open.iter().map(|(repo, _, _)| repo.as_str()).collect();
    let nodes = brewcand::latest_release_nodes(&names, &token);
    for ((repo, stars, token_name), node) in open.iter().zip(&nodes) {
        let Some(release) = brewcand::mac_release(node) else {
            continue;
        };
        let recent = chrono::DateTime::parse_from_rfc3339(&release.published)
            .map(|at| at.with_timezone(&chrono::Utc) >= oldest)
            .unwrap_or(false);
        if recent {
            found.push((repo, *stars, token_name.clone(), release));
        }
    }

    // One row per cask name: the same app listed under several winget
    // packages (a beta channel, a renamed repository) is reported once.
    let winget_id = |repo: &String| projects.get(repo).cloned().unwrap_or_default();
    let keys: Vec<(String, bool)> = found
        .iter()
        .map(|(repo, _, token_name, _)| {
            (
                token_name.clone(),
                brewcand::is_prerelease_id(&winget_id(repo)),
            )
        })
        .collect();
    let kept = brewcand::keep_one_per_token(&keys);
    let found: Vec<_> = kept.iter().map(|&i| found[i].clone()).collect();

    ensure_parent(&args.out)?;
    let mut writer = csv::Writer::from_path(tmp_sibling(&args.out))?;
    writer.write_record([
        "repo",
        "stars",
        "winget_id",
        "cask_token",
        "tag",
        "published",
        "architectures",
        "files",
        "release_url",
        "note",
    ])?;
    for (repo, stars, token_name, release) in &found {
        let mut arches: Vec<&str> = release.assets.iter().map(|a| a.arch).collect();
        arches.sort_unstable();
        arches.dedup();
        let stars_text = stars.to_string();
        let arches_text = arches.join(" ");
        let assets_text = release
            .assets
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        let release_url = format!(
            "https://github.com/{repo}/releases/tag/{}",
            crate::releases::encode(&release.tag)
        );
        writer.write_record([
            crate::csv_cell(repo),
            stars_text,
            crate::csv_cell(projects.get(*repo).map(String::as_str).unwrap_or("")),
            crate::csv_cell(token_name),
            crate::csv_cell(&release.tag),
            release.published.get(..10).unwrap_or("").into(),
            crate::csv_cell(&arches_text),
            crate::csv_cell(&assets_text),
            crate::csv_cell(&release_url),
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
        "brew-candidates: {} project(s) with a macOS installer and no cask -> {}",
        found.len(),
        args.out.display()
    );
    Ok(())
}
