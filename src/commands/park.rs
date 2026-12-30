//! `park`: close pull requests stuck on a validation error, and list them for a later look.

use crate::*;

/// How long a closed pull request stays on the review list.
const REVIEW_DAYS: i64 = 30;

#[derive(clap::Args)]
pub struct ParkArgs {
    /// The account whose pull requests are looked at
    #[arg(long)]
    pub login: String,
    /// Hours a validation error must have been there
    #[arg(long, default_value_t = 24)]
    pub hours: i64,
    /// Pull request numbers never to close, comma-separated
    #[arg(long, value_delimiter = ',')]
    pub keep: Vec<u64>,
    /// Really close them (without it they are only listed)
    #[arg(long)]
    pub yes: bool,
    /// Write the list of closed pull requests to review (Markdown)
    #[arg(long)]
    pub list: Option<PathBuf>,
}

pub fn run(args: ParkArgs) -> Result<()> {
    let settings = settings();
    let token = settings
        .token()
        .context("park needs a GitHub token (GITHUB_TOKEN)")?;
    let mut prs = prcheck::own_prs(&settings.target_repo, &args.login, REVIEW_DAYS, &token)?;
    let now = chrono::Utc::now();
    let numbers: Vec<u64> = prcheck::stuck(&prs, now, args.hours, &args.keep)
        .iter()
        .map(|pr| pr.number)
        .collect();
    for pr in prs.iter_mut().filter(|pr| numbers.contains(&pr.number)) {
        let action = if args.yes { "closing" } else { "would close" };
        println!(
            "{action} #{} {} [{}]",
            pr.number,
            pr.title,
            pr.failures.join(", ")
        );
        if args.yes {
            prcheck::close_pr(&settings.target_repo, pr.number, &token)?;
            pr.state = "CLOSED".to_string();
            pr.closed_at = Some(now.to_rfc3339());
        }
    }
    println!("park: {} stuck pull request(s)", numbers.len());
    if let Some(path) = args.list {
        let mut text = String::new();
        for pr in prcheck::review_list(&prs, now, REVIEW_DAYS) {
            text.push_str(&format!(
                "- {} {} ({})\n",
                pr.url,
                pr.title,
                pr.failures.join(", ")
            ));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(tmp_sibling(&path), text)?;
        commit_tmp(&path)?;
    }
    Ok(())
}
