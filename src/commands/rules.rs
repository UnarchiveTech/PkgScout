//! `import-rules` and `rules-check`: bring in and test source rules.

use crate::*;

/// Import-rules: turn other rule collections into pkgscout rules.
pub fn run_import_rules(
    dirs: Vec<PathBuf>,
    label: Option<String>,
    out: Option<PathBuf>,
) -> Result<()> {
    let mut by_id: std::collections::BTreeMap<String, rules::Rule> = Default::default();
    let mut skipped = Vec::new();
    for dir in &dirs {
        let (found, mut left_out) = ruleimport::import_dir(dir, label.as_deref());
        for rule in found {
            by_id.insert(rule.id.to_ascii_lowercase(), rule);
        }
        skipped.append(&mut left_out);
    }
    let rules: Vec<rules::Rule> = by_id.into_values().collect();
    let out = out.unwrap_or_else(|| settings().rules_dir.join("imported.toml"));
    ensure_parent(&out)?;
    let header = "Written by `pkgscout import-rules`; regenerated on each import.\n\
                  Put your own rules in another file: files later by name win\n\
                  (for example manual.toml).";
    write_file_atomic(&out, ruleimport::to_toml(&rules, header))?;
    let mut reasons: HashMap<String, usize> = HashMap::new();
    for (_, why) in &skipped {
        let key = why.split(':').next().unwrap_or(why).to_string();
        *reasons.entry(key).or_default() += 1;
    }
    let mut reasons: Vec<(String, usize)> = reasons.into_iter().collect();
    reasons.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    println!(
        "import-rules: {} rules written to {}, {} shards skipped",
        rules.len(),
        out.display(),
        skipped.len()
    );
    for (why, count) in reasons.iter().take(12) {
        println!("  {count:5}  {why}");
    }
    Ok(())
}

/// Rules-check: test source rules and report found versions and URL reachability.
pub fn run_rules_check(
    only: Option<String>,
    files: bool,
    db: Option<PathBuf>,
    out: PathBuf,
) -> Result<()> {
    let patterns: Vec<String> = only
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let mut list: Vec<&rules::Rule> = rules::all()
        .values()
        .filter(|rule| {
            patterns.is_empty() || patterns.iter().any(|p| config::glob_matches(p, &rule.id))
        })
        .collect();
    list.sort_by_key(|rule| rule.id.to_ascii_lowercase());
    let winget: HashMap<String, String> = State::open_read_only(&db_path(db))
        .ok()
        .and_then(|state| state.cached_index().ok())
        .unwrap_or_default()
        .into_iter()
        .map(|package| {
            (
                package.package_id.to_ascii_lowercase(),
                package.winget_version,
            )
        })
        .collect();
    eprintln!(
        "rules-check: {} rules, {} WinGet packages known",
        list.len(),
        winget.len()
    );
    let pool = rayon::ThreadPoolBuilder::new().num_threads(16).build()?;
    let started = std::time::Instant::now();
    let results: Vec<(String, String, String, String, String, String, String)> =
        pool.install(|| {
            list.par_iter()
                .map(|rule| {
                    let current = winget
                        .get(&rule.id.to_ascii_lowercase())
                        .cloned()
                        .unwrap_or_default();
                    let (status, version, detail) = match rules::found(rule) {
                        Err(error) => ("failed".to_string(), String::new(), error),
                        Ok(found) => {
                            let missing: Vec<&String> = if files {
                                found
                                    .urls
                                    .iter()
                                    .filter(|url| filecheck::remote_size(url).is_err())
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let status = if found.urls.is_empty() {
                                "no-urls"
                            } else if !missing.is_empty() {
                                "file-missing"
                            } else if current.is_empty() {
                                "not-in-winget"
                            } else if version::is_newer(&found.version, &current) {
                                "newer"
                            } else if found.version == current {
                                "same"
                            } else {
                                "older-or-other"
                            };
                            let detail = if missing.is_empty() {
                                found.urls.join(" ")
                            } else {
                                format!(
                                    "missing: {}",
                                    missing
                                        .iter()
                                        .map(|u| u.as_str())
                                        .collect::<Vec<_>>()
                                        .join(" ")
                                )
                            };
                            (status.to_string(), found.version, detail)
                        }
                    };
                    (
                        rule.id.clone(),
                        rule.kind.clone(),
                        rule.from.clone().unwrap_or_default(),
                        status,
                        version,
                        current,
                        detail.chars().take(400).collect(),
                    )
                })
                .collect()
        });
    ensure_parent(&out)?;
    let mut writer = csv::Writer::from_path(tmp_sibling(&out))?;
    writer.write_record([
        "package_id",
        "kind",
        "from",
        "status",
        "found",
        "winget",
        "detail",
    ])?;
    let mut by_status: std::collections::BTreeMap<(String, String), usize> = Default::default();
    for row in &results {
        write_csv_row(
            &mut writer,
            &[&row.0, &row.1, &row.2, &row.3, &row.4, &row.5, &row.6],
        )?;
        *by_status.entry((row.3.clone(), row.1.clone())).or_default() += 1;
    }
    writer.flush()?;
    drop(writer);
    commit_tmp(&out)?;
    println!(
        "rules-check: {} rules in {:.0}s, written to {}",
        results.len(),
        started.elapsed().as_secs_f64(),
        out.display()
    );
    let mut totals: std::collections::BTreeMap<String, usize> = Default::default();
    for ((status, _), count) in &by_status {
        *totals.entry(status.clone()).or_default() += count;
    }
    for (status, count) in &totals {
        let kinds: Vec<String> = by_status
            .iter()
            .filter(|((s, _), _)| s == status)
            .map(|((_, kind), n)| format!("{kind} {n}"))
            .collect();
        println!("  {count:5}  {status:<15} ({})", kinds.join(", "));
    }
    Ok(())
}
