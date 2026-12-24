//! `stats`: counts and timings of recent sweep and plan runs.

use crate::*;

/// Stats: counts and timings of recent sweep and plan runs.
pub fn run_stats(db: Option<PathBuf>, last: usize, json: bool) -> Result<()> {
    let state = State::open_read_only(&db_path(db))?;
    if json {
        let sweep_runs: Vec<serde_json::Value> = state
            .recent_runs("sweep", last)
            .into_iter()
            .map(|(at, stats)| serde_json::json!({ "run_at": at, "stats": stats }))
            .collect();
        let plan_runs: Vec<serde_json::Value> = state
            .recent_runs("plan", last)
            .into_iter()
            .map(|(at, stats)| serde_json::json!({ "run_at": at, "stats": stats }))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "sweep": sweep_runs,
                "plan": plan_runs,
            }))?
        );
        return Ok(());
    }
    for (kind, columns) in [
        (
            "sweep",
            [
                "repos",
                "fetched",
                "behind",
                "new",
                "filtered",
                "pattern_review",
                "failed",
                "ssrf_blocks",
                "rate_limits",
                "seconds",
            ]
            .as_slice(),
        ),
        (
            "plan",
            [
                "candidates",
                "planned",
                "new",
                "skipped",
                "deferred",
                "ssrf_blocks",
                "incomplete_results",
                "rate_limits",
                "seconds",
            ]
            .as_slice(),
        ),
    ] {
        let runs = state.recent_runs(kind, last);
        println!("{kind} (last {}):", runs.len());
        let width = |name: &str| name.len().max(8) + 1;
        println!(
            "  {:<20}{}",
            "run",
            columns
                .iter()
                .map(|c| format!("{c:>w$}", w = width(c)))
                .collect::<String>()
        );
        for (at, stats) in runs {
            let cells: String = columns
                .iter()
                .map(|c| {
                    let value = stats.get(*c).map(|v| v.to_string()).unwrap_or_default();
                    format!("{value:>w$}", w = width(c))
                })
                .collect();
            println!(
                "  {:<20}{cells}",
                at.replace('T', " ").trim_end_matches('Z')
            );
        }
    }
    Ok(())
}
