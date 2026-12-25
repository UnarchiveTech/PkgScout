//! WinGet candidates: popular projects that Homebrew packages, publish a
//! Windows file and have no winget package.
//!
//! Only reads public data and writes a report. Creating a package is a
//! separate, reviewed step.

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};

/// A GitHub project that Homebrew packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `owner/name`, lowercase.
    pub repo: String,
    /// `cask` or `formula`.
    pub kind: &'static str,
    pub name: String,
    /// Installs Homebrew counted in the last year.
    pub installs: u64,
}

/// Install counts by name from one of Homebrew's analytics files.
pub fn install_counts(json: &str, key: &str) -> Result<HashMap<String, u64>> {
    let value: serde_json::Value = serde_json::from_str(json).context("analytics is not JSON")?;
    let items = value
        .get("items")
        .and_then(|v| v.as_array())
        .context("analytics has no items")?;
    Ok(items
        .iter()
        .filter_map(|item| {
            let name = item.get(key)?.as_str()?;
            let count = item.get("count")?.as_str()?.replace(',', "").parse().ok()?;
            Some((name.to_string(), count))
        })
        .collect())
}

/// The GitHub projects of a `cask.json` (`kind` = `cask`) or `formula.json`.
pub fn entries(
    json: &str,
    kind: &'static str,
    installs: &HashMap<String, u64>,
) -> Result<Vec<Entry>> {
    let list: Vec<serde_json::Value> =
        serde_json::from_str(json).context("Homebrew list is not a JSON array")?;
    let pattern = crate::brewcand::repo_pattern()?;
    let (name_key, urls): (&str, [&str; 2]) = if kind == "cask" {
        ("token", ["/url", "/homepage"])
    } else {
        ("name", ["/urls/stable/url", "/homepage"])
    };
    Ok(list
        .iter()
        .filter_map(|item| {
            let name = item.get(name_key)?.as_str()?;
            let repo = urls.iter().find_map(|path| {
                crate::brewcand::github_repo_in(&pattern, item.pointer(path)?.as_str()?)
            })?;
            Some(Entry {
                repo,
                kind,
                name: name.to_string(),
                installs: installs.get(name).copied().unwrap_or(0),
            })
        })
        .collect())
}

/// One entry per project (its most installed one), most installed first.
pub fn by_popularity(mut all: Vec<Entry>) -> Vec<Entry> {
    all.sort_by(|a, b| b.installs.cmp(&a.installs).then(a.repo.cmp(&b.repo)));
    let mut seen = HashSet::new();
    all.retain(|entry| seen.insert(entry.repo.clone()));
    all
}

/// Whether a release file is something a winget manifest could install.
pub fn is_windows_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| lower.ends_with(suffix));
    if ends(&[
        ".msi",
        ".msix",
        ".msixbundle",
        ".appx",
        ".appxbundle",
        ".exe",
    ]) {
        return true;
    }
    lower.ends_with(".zip")
        && lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| matches!(word, "windows" | "win" | "win32" | "win64"))
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Package identifiers by the names in them: `Publisher.App.CLI` is found as
/// `app`, `cli` and `appcli`.
pub fn name_index<'a>(ids: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for id in ids {
        let parts: Vec<&str> = id.split('.').skip(1).collect();
        for name in parts
            .iter()
            .map(|part| plain(part))
            .chain([plain(&parts.concat())])
        {
            if name.len() >= 2 {
                index.entry(name).or_insert_with(|| id.to_string());
            }
        }
    }
    index
}

/// A winget package that may be this project under another address.
pub fn possible_match<'a>(index: &'a HashMap<String, String>, entry: &Entry) -> Option<&'a str> {
    let repo_name = entry.repo.rsplit('/').next().unwrap_or_default();
    [repo_name, entry.name.as_str()]
        .iter()
        .find_map(|name| index.get(&plain(name)))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_files_are_told_from_others() {
        for name in [
            "a.exe",
            "a.msi",
            "tool-x86_64-pc-windows-msvc.zip",
            "t_win64.zip",
        ] {
            assert!(is_windows_file(name), "{name}");
        }
        for name in ["a.dmg", "tool-darwin-arm64.zip", "source.zip", "a.tar.gz"] {
            assert!(!is_windows_file(name), "{name}");
        }
    }

    #[test]
    fn homebrew_entries_are_ranked_once_per_project() {
        let counts = install_counts(
            r#"{"items":[{"formula":"tool","count":"1,200"}]}"#,
            "formula",
        )
        .unwrap();
        let formulae = r#"[
            {"name":"tool","homepage":"https://x.test","urls":{"stable":{"url":"https://github.com/Me/Tool/archive/v1.tar.gz"}}},
            {"name":"tool@1","homepage":"https://github.com/me/tool","urls":{}},
            {"name":"elsewhere","homepage":"https://x.test","urls":{}}
        ]"#;
        let found = by_popularity(entries(formulae, "formula", &counts).unwrap());
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].repo.as_str(), found[0].installs),
            ("me/tool", 1200)
        );
    }

    #[test]
    fn a_package_with_the_same_name_is_pointed_out() {
        let index = name_index(["Vendor.Obsidian", "Other.Git.LFS"].into_iter());
        let entry = |repo: &str, name: &str| Entry {
            repo: repo.to_string(),
            kind: "cask",
            name: name.to_string(),
            installs: 0,
        };
        assert_eq!(
            possible_match(&index, &entry("obsidianmd/obsidian-releases", "obsidian")),
            Some("Vendor.Obsidian")
        );
        assert_eq!(
            possible_match(&index, &entry("a/git-lfs", "git-lfs")),
            Some("Other.Git.LFS")
        );
        assert_eq!(possible_match(&index, &entry("a/zzz", "zzz")), None);
    }
}
