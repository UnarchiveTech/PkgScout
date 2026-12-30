//! `plan`: turn sweep results into update commands after the shared candidate checks.

use crate::*;

#[derive(clap::Args)]
pub struct PlanArgs {
    #[arg(long, default_value = "data/UpstreamNewer.csv")]
    pub csv: PathBuf,
    #[arg(long, default_value = "data")]
    pub out: PathBuf,
    /// winget-pkgs clone. Default: `repo_root` in the config file, else ../winget-pkgs
    #[arg(long)]
    pub repo_root: Option<PathBuf>,
    /// Resolve installer URLs from the GitHub API (spends quota)
    #[arg(long)]
    pub urls: bool,
    #[arg(long)]
    pub limit: Option<usize>,
    /// Include packages flagged for a vanity URL
    #[arg(long)]
    pub allow_vanity: bool,
    /// Do not compare new URLs with the current URLs
    #[arg(long)]
    pub no_current_check: bool,
    /// Environment variable with the GitHub token. Default: `token_env`
    /// in the config file, else GITHUB_TOKEN
    #[arg(long)]
    pub token_env: Option<String>,
    /// Allow releases GitHub marks as prerelease
    #[arg(long)]
    pub allow_prerelease: bool,
    /// Do not search winget-pkgs for an existing PR with this version
    #[arg(long)]
    pub no_pr_check: bool,
    /// State database, for saved plan results. Default: `db` in the config file
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// Check at most N candidates over the network; the rest wait for the next run
    #[arg(long)]
    pub max_checks: Option<usize>,
    /// Skip releases younger than this (overrides plan.min_release_age_hours)
    #[arg(long)]
    pub min_release_age_hours: Option<f64>,
    /// Ignore saved plan results and check every candidate again
    #[arg(long)]
    pub force: bool,
}

pub fn run(args: PlanArgs) -> Result<()> {
    let PlanArgs {
        csv,
        out,
        repo_root,
        urls,
        limit,
        allow_vanity,
        no_current_check,
        token_env,
        allow_prerelease,
        no_pr_check,
        db,
        max_checks,
        min_release_age_hours,
        force,
    } = args;
    let repo_root = root(repo_root);
    let config = settings();
    let token_env = token_env.unwrap_or_else(|| config.token_env.clone());
    let candidates = planner::read_candidates(&csv)?;
    let token = std::env::var(&token_env)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| config.token());
    if urls && token.is_none() {
        eprintln!("warning: {token_env} is not set; GitHub API calls will be unauthenticated");
    }
    if !urls {
        eprintln!(
            "warning: without --urls the commands have no installer URLs; update needs --urls, so apply will skip them"
        );
    }
    // Saved results only matter when URLs are resolved.
    let cache = if urls {
        Some(State::open(&db_path(db))?)
    } else {
        None
    };
    if let Some(state) = &cache {
        let retired = state.retire_plan_results(env!("PKGSCOUT_GIT_HASH"))?;
        if retired > 0 {
            eprintln!("plan: {retired} saved result(s) from another build are checked again");
        }
    }
    // Fresh validation labels of our open PRs, so a failing package is not
    // updated again.
    if let Some(state) = &cache
        && token.is_some()
    {
        let refreshed = applyrun::refresh_pending(state, token.as_deref());
        if refreshed > 0 {
            eprintln!("plan: refreshed {refreshed} open PR(s) of ours");
        }
    }
    let cached_packages = match &cache {
        Some(state) => Some(state.cached_index()?),
        None => None,
    };
    let current = match &cached_packages {
        // The index already knows each package's newest manifest.
        Some(packages) => {
            let from_index = candidate::current_from_index(packages);
            if from_index.is_empty() {
                current_manifests_for(&repo_root)
            } else {
                from_index
            }
        }
        None => HashMap::new(),
    };
    // Non-GitHub sources come from the index (`gitlab:<url>` etc.).
    let extra_sources: HashMap<String, String> = match cached_packages {
        Some(mut packages) => {
            crate::rules::apply(&mut packages);
            packages
        }
        .into_iter()
        .filter(|package| !package.extra_source.is_empty())
        .map(|package| {
            (
                package.package_id.to_ascii_lowercase(),
                package.extra_source,
            )
        })
        .collect(),
        None => HashMap::new(),
    };
    // All open PRs once per run, for local duplicate checks.
    // Fetched inside the plan, and only when a candidate needs a
    // check: a run with nothing new makes no network calls.
    let open_prs = None;
    let fetch_open_prs = urls && config.plan.pr_check && !no_pr_check && token.is_some();
    let mut plan_settings = config.plan.clone();
    plan_settings.allow_prerelease |= allow_prerelease;
    plan_settings.pr_check &= !no_pr_check;
    if let Some(hours) = min_release_age_hours {
        plan_settings.min_release_age_hours = hours;
    }
    let plan_started = std::time::Instant::now();
    let (items, skipped, new_items) = planner::build_plan_with_options(
        &candidates,
        token.as_deref(),
        planner::PlanOptions {
            resolve_urls: urls,
            limit,
            allow_vanity,
            check_current_urls: !no_current_check,
            current,
            settings: plan_settings,
            target_repo: config.target_repo.clone(),
            max_checks,
            force,
            extra_sources,
            my_login: config.my_login(),
            fixed_releases: HashMap::new(),
            open_prs,
            fetch_open_prs,
            pacer: Default::default(),
        },
        cache.as_ref(),
    );
    let (json_path, text_path) = planner::write_plan(&items, &out)?;
    let skipped_path = planner::write_skipped(&skipped, &out)?;
    let new_path = planner::write_new(&new_items, &out)?;
    if let Some(state) = &cache {
        let deferred = skipped
            .iter()
            .filter(|row| row.reason.starts_with("deferred"))
            .count();
        let (ssrf_blocks, incomplete_results, rate_limits) = crate::http::metrics_snapshot();
        let _ = state.record_run(
            "plan",
            &serde_json::json!({
                "candidates": candidates.len(),
                "planned": items.len(),
                "new": new_items.len(),
                "skipped": skipped.len() - deferred,
                "deferred": deferred,
                "ssrf_blocks": ssrf_blocks,
                "incomplete_results": incomplete_results,
                "rate_limits": rate_limits,
                "seconds": plan_started.elapsed().as_secs_f64().round(),
            }),
        );
    }
    println!(
        "plan: {} candidates -> {} planned, {} skipped",
        candidates.len(),
        items.len(),
        skipped.len()
    );
    println!("      plan    : {}", json_path.display());
    println!("      commands: {}", text_path.display());
    println!(
        "      skipped : {} (reason per package)",
        skipped_path.display()
    );
    println!(
        "      new     : {} ({} new since the last run)",
        new_path.display(),
        new_items.len()
    );
    let unreachable = skipped
        .iter()
        .filter(|row| github_unreachable(&row.reason))
        .count();
    if items.is_empty() && unreachable >= UNREACHABLE_LIMIT {
        anyhow::bail!(
            "GitHub could not be reached for {unreachable} candidate(s); nothing planned"
        );
    }
    Ok(())
}

/// This many failed connections to GitHub with nothing planned means the
/// run did not work, rather than that there was nothing to do.
const UNREACHABLE_LIMIT: usize = 10;

fn github_unreachable(reason: &str) -> bool {
    reason.contains("error sending request for url (https://api.github.com/")
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_failed_connections_to_github_count() {
        let failed = |url: &str| {
            super::github_unreachable(&format!(
                "release lookup failed: error sending request for url ({url})"
            ))
        };
        assert!(failed("https://api.github.com/repos/a/b/releases/tags/v1"));
        assert!(!failed("https://gitlab.com/api/v4/projects/1"));
    }
}
