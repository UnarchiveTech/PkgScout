//! `brew-sign`: check whether the macOS installers in a `brew-candidates`
//! report are signed and notarized, the way Gatekeeper judges them.
//!
//! Runs on macOS only. Each installer is downloaded from its GitHub release,
//! a `.dmg` is mounted read-only (a `.pkg` is read directly), and `codesign`,
//! `spctl` and `pkgutil` are asked about it. Nothing downloaded is ever run.

use crate::macsign::{self, Status};
use crate::*;
use anyhow::Context;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(clap::Args)]
pub struct BrewSignArgs {
    /// The report written by `brew-candidates`
    pub input: PathBuf,
    /// The report with the signing columns added
    #[arg(long, default_value = "data/brew_candidates_checked.csv")]
    pub out: PathBuf,
    /// Also write the rows that pass to this file
    #[arg(long)]
    pub passing: Option<PathBuf>,
    /// Also write a Markdown summary (a table of the passing rows)
    #[arg(long)]
    pub summary: Option<PathBuf>,
    /// Check at most N installers, in report order (most starred first)
    #[arg(long, default_value_t = 60)]
    pub limit: usize,
    /// Skip installers larger than this many megabytes
    #[arg(long, default_value_t = 700)]
    pub max_mb: u64,
}

const NEW_COLUMNS: [&str; 4] = ["signing", "team_id", "checked_file", "signing_detail"];

/// The result of checking one row.
struct Verdict {
    status: Status,
    team_id: String,
    file: String,
    detail: String,
}

impl Verdict {
    fn error(file: &str, detail: impl Into<String>) -> Self {
        Verdict {
            status: Status::Error,
            team_id: String::new(),
            file: file.to_string(),
            detail: detail.into(),
        }
    }
}

pub fn run(args: BrewSignArgs) -> Result<()> {
    if !cfg!(target_os = "macos") {
        anyhow::bail!("brew-sign needs macOS (it uses codesign, spctl, pkgutil and hdiutil)");
    }
    let mut reader = csv::Reader::from_path(&args.input)
        .with_context(|| format!("cannot read {}", args.input.display()))?;
    let mut headers: Vec<String> = reader.headers()?.iter().map(str::to_string).collect();
    let names = headers.clone();
    let column = |name: &str| names.iter().position(|header| header == name);
    let (Some(repo_at), Some(tag_at), Some(files_at)) =
        (column("repo"), column("tag"), column("files"))
    else {
        anyhow::bail!("the report needs the columns repo, tag and files");
    };
    let stars_at = column("stars");
    let rows: Vec<Vec<String>> = reader
        .records()
        .map(|record| record.map(|r| r.iter().map(str::to_string).collect()))
        .collect::<std::result::Result<_, _>>()?;
    let base_columns = headers.len();
    headers.extend(NEW_COLUMNS.iter().map(|name| name.to_string()));

    let mut counts: std::collections::BTreeMap<&'static str, usize> = Default::default();
    let mut checked: Vec<(Vec<String>, Verdict)> = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        let get = |at: usize| row.get(at).map(String::as_str).unwrap_or("");
        let verdict = if index < args.limit {
            check_row(get(repo_at), get(tag_at), get(files_at), args.max_mb)
        } else {
            Verdict::error("", "not checked: over the per-run limit")
        };
        println!(
            "{}: {} {} {}",
            get(repo_at),
            verdict.status.as_str(),
            verdict.team_id,
            verdict.detail
        );
        *counts.entry(verdict.status.as_str()).or_default() += 1;
        checked.push((row, verdict));
    }

    ensure_parent(&args.out)?;
    write_report(&args.out, &headers, base_columns, &checked, |_| true)?;
    if let Some(path) = &args.passing {
        ensure_parent(path)?;
        write_report(path, &headers, base_columns, &checked, |verdict| {
            verdict.status == Status::Pass
        })?;
    }
    if let Some(path) = &args.summary {
        ensure_parent(path)?;
        let mut text = String::from("## Homebrew candidates\n\nSigning results: ");
        text.push_str(
            &counts
                .iter()
                .map(|(status, count)| format!("{status} {count}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        text.push_str("\n\n| project | stars | cask | team id |\n|---|---|---|---|\n");
        let cask_at = column("cask_token");
        for (row, verdict) in &checked {
            if verdict.status != Status::Pass {
                continue;
            }
            let cell = |at: Option<usize>| {
                at.and_then(|at| row.get(at))
                    .map(|text| text.replace('|', "/"))
                    .unwrap_or_default()
            };
            text.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                cell(Some(repo_at)),
                cell(stars_at),
                cell(cask_at),
                verdict.team_id
            ));
        }
        std::fs::write(path, text)?;
    }
    println!(
        "summary: {}",
        counts
            .iter()
            .map(|(status, count)| format!("{status} {count}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

fn write_report(
    path: &Path,
    headers: &[String],
    base_columns: usize,
    rows: &[(Vec<String>, Verdict)],
    keep: impl Fn(&Verdict) -> bool,
) -> Result<()> {
    let mut writer = csv::Writer::from_path(tmp_sibling(path))?;
    writer.write_record(headers)?;
    for (row, verdict) in rows.iter().filter(|(_, verdict)| keep(verdict)) {
        let mut record: Vec<String> = (0..base_columns)
            .map(|at| row.get(at).cloned().unwrap_or_default())
            .collect();
        record.push(verdict.status.as_str().to_string());
        record.push(csv_cell(&verdict.team_id));
        record.push(csv_cell(&verdict.file));
        record.push(csv_cell(&verdict.detail));
        writer.write_record(&record)?;
    }
    writer.flush()?;
    drop(writer);
    commit_tmp(path)?;
    Ok(())
}

fn check_row(repo: &str, tag: &str, files: &str, max_mb: u64) -> Verdict {
    let Some(name) = macsign::pick_asset(files) else {
        return Verdict::error("", "no .dmg or .pkg in the file list");
    };
    let work = match tempfile::Builder::new().prefix("sign-").tempdir() {
        Ok(work) => work,
        Err(error) => return Verdict::error(&name, format!("no temporary folder: {error}")),
    };
    let path = work.path().join("installer");
    let url = format!(
        "https://github.com/{repo}/releases/download/{}/{}",
        releases::encode(tag),
        releases::encode(&name)
    );
    if let Err(why) = download(&url, &path, max_mb) {
        return Verdict::error(&name, why);
    }
    // The mount point and the file name keep the original extension, which
    // codesign and spctl look at.
    let named = work.path().join(&name);
    if std::fs::rename(&path, &named).is_err() {
        return Verdict::error(&name, "could not move the download");
    }
    let (status, team_id, detail) = if name.to_ascii_lowercase().ends_with(".dmg") {
        check_dmg(&named, work.path())
    } else {
        check_pkg(&named)
    };
    Verdict {
        status,
        team_id,
        file: name,
        detail,
    }
}

fn download(url: &str, path: &Path, max_mb: u64) -> std::result::Result<(), String> {
    let limit = max_mb.saturating_mul(1024 * 1024);
    let response = http::get(url)
        .set("User-Agent", "pkgscout/0.1 (+signing check)")
        .timeout(Duration::from_secs(900))
        .timeout_response(Duration::from_secs(60))
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    let mut file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    let mut source = response.into_reader().take(limit + 1);
    let written = std::io::copy(&mut source, &mut file)
        .map_err(|error| format!("download failed: {error}"))?;
    if written > limit {
        return Err(format!("skipped: larger than {max_mb} MB"));
    }
    file.flush().map_err(|error| error.to_string())
}

fn check_dmg(path: &Path, work: &Path) -> (Status, String, String) {
    let mount = work.join("mount");
    if std::fs::create_dir(&mount).is_err() {
        return (Status::Error, String::new(), "no mount folder".into());
    }
    // `Y` answers a license agreement some images show before mounting.
    let (code, output) = run_tool(
        "hdiutil",
        &[
            "attach",
            "-nobrowse",
            "-readonly",
            "-noverify",
            "-mountpoint",
            &mount.to_string_lossy(),
            &path.to_string_lossy(),
        ],
        Duration::from_secs(300),
        Some("Y\n"),
    );
    if code != Some(0) {
        return (
            Status::Error,
            String::new(),
            format!("could not mount the image: {}", tail(&output, 120)),
        );
    }
    let result = check_mounted(&mount);
    run_tool(
        "hdiutil",
        &["detach", "-force", &mount.to_string_lossy()],
        Duration::from_secs(120),
        None,
    );
    result
}

fn check_mounted(mount: &Path) -> (Status, String, String) {
    let top = list(mount);
    let mut apps: Vec<PathBuf> = top.iter().filter(|p| is_ext(p, "app")).cloned().collect();
    for folder in top.iter().filter(|p| p.is_dir() && !is_ext(p, "app")) {
        apps.extend(list(folder).into_iter().filter(|p| is_ext(p, "app")));
    }
    let Some(app) = apps.first() else {
        if let Some(package) = top.iter().find(|p| is_ext(p, "pkg")) {
            return check_pkg(package);
        }
        return (
            Status::Error,
            String::new(),
            "no .app or .pkg inside the image".into(),
        );
    };
    let app_text = app.to_string_lossy().to_string();
    let timeout = Duration::from_secs(300);
    let (verify_code, verify) = run_tool(
        "codesign",
        &["--verify", "--deep", "--strict", &app_text],
        timeout,
        None,
    );
    let (_, details) = run_tool(
        "codesign",
        &["-dv", "--verbose=4", &app_text],
        timeout,
        None,
    );
    let signature = macsign::parse_codesign(&details);
    let (_, spctl) = run_tool(
        "spctl",
        &["--assess", "--type", "execute", "-vv", &app_text],
        timeout,
        None,
    );
    let verify_ok = verify_code == Some(0);
    let status = macsign::classify_app(verify_ok, &signature, &spctl);
    let name = app
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let note = format!(
        "{name}: {}",
        macsign::explain(verify_ok, &signature, &details, &spctl, &verify)
    );
    (status, signature.team_id, note)
}

fn check_pkg(path: &Path) -> (Status, String, String) {
    let text = path.to_string_lossy().to_string();
    let timeout = Duration::from_secs(300);
    let (_, signature) = run_tool("pkgutil", &["--check-signature", &text], timeout, None);
    let (_, spctl) = run_tool(
        "spctl",
        &["--assess", "--type", "install", "-vv", &text],
        timeout,
        None,
    );
    let status = macsign::classify_pkg(&signature, &spctl);
    let mut note = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if status != Status::Pass {
        let flat: String = spctl.split_whitespace().collect::<Vec<_>>().join(" ");
        note.push_str(": ");
        note.extend(flat.chars().take(100));
    }
    (status, macsign::pkg_team(&signature), note)
}

fn list(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

fn is_ext(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|found| found.eq_ignore_ascii_case(extension))
}

fn tail(text: &str, count: usize) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    chars[chars.len().saturating_sub(count)..].iter().collect()
}

/// Run a program with a time limit; returns its exit code (`None` when it
/// could not start, timed out or was killed) and its output.
fn run_tool(
    program: &str,
    args: &[&str],
    timeout: Duration,
    input: Option<&str>,
) -> (Option<i32>, String) {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return (None, format!("{program} could not start"));
    };
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(text.as_bytes());
    }
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).to_string()
        })
    })
    .collect();
    let started = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = readers
        .into_iter()
        .map(|reader| reader.join().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("");
    (code, output)
}
