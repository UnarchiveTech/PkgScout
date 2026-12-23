//! `coverage`: classify packages by who updates them, from merged PR history.

use crate::*;

/// Coverage: classify packages by who updates them.
pub fn run_coverage(db: Option<PathBuf>, offline: bool, out: PathBuf) -> Result<()> {
    let config = settings();
    let state = State::open(&db_path(db))?;
    if !offline {
        let token = config
            .token()
            .context("coverage needs a GitHub token (GITHUB_TOKEN)")?;
        let started = std::time::Instant::now();
        let added = coverage::refresh(&state, &config.target_repo, config.coverage.days, &token)?;
        eprintln!(
            "coverage: {added} new merged PRs fetched in {:.0}s",
            started.elapsed().as_secs_f64()
        );
    }
    let my_login = config.my_login();
    let rules = coverage::Rules {
        automated_prs: config.coverage.automated_prs,
        automated_packages: config.coverage.automated_packages,
        my_login: my_login.as_deref(),
    };
    let map = coverage::load(&state, &rules);
    let index = state.cached_index()?;
    ensure_parent(&out)?;
    let mut writer = csv::Writer::from_path(tmp_sibling(&out))?;
    writer.write_record(["package_id", "winget_version", "coverage", "source"])?;
    let mut counts: std::collections::BTreeMap<(&str, String), usize> = Default::default();
    for package in &index {
        let class = map
            .get(&package.package_id.to_ascii_lowercase())
            .copied()
            .unwrap_or(coverage::Coverage::None);
        let source = if !package.github_repo.is_empty() {
            "github".to_string()
        } else if rules::for_package(&package.package_id).is_some() {
            "rule".to_string()
        } else {
            match package.extra_source.split(':').next().unwrap_or("") {
                // latest.yml is only a guess for any website.
                "" | "latestyml" => "website (no source)".to_string(),
                other => other.to_string(),
            }
        };
        *counts.entry((class.as_str(), source.clone())).or_default() += 1;
        writer.write_record([
            &package.package_id,
            &package.winget_version,
            class.as_str(),
            &source,
        ])?;
    }
    writer.flush()?;
    drop(writer);
    commit_tmp(&out)?;
    println!(
        "coverage: {} packages, {} merged PRs in the last {} days (written to {})",
        index.len(),
        state.merged_prs().len(),
        config.coverage.days,
        out.display()
    );
    for class in ["none", "people", "automated"] {
        let total: usize = counts
            .iter()
            .filter(|((c, _), _)| *c == class)
            .map(|(_, n)| n)
            .sum();
        let parts: Vec<String> = counts
            .iter()
            .filter(|((c, _), _)| *c == class)
            .map(|((_, source), n)| format!("{source} {n}"))
            .collect();
        println!("  {total:6}  {class:<9} ({})", parts.join(", "));
    }
    Ok(())
}
