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

/// The words winget-pkgs flags in pull request titles: packages removed for a reason, from its
/// `.github/policies/flaggedPackages.yml`.
pub fn flagged_words(policy: &str) -> Result<Vec<String>> {
    fn collect(value: &serde_yaml::Value, words: &mut Vec<String>) {
        match value {
            serde_yaml::Value::Mapping(map) => {
                for (key, inner) in map {
                    if key.as_str() == Some("titleContains")
                        && let Some(word) = inner.get("pattern").and_then(|v| v.as_str())
                    {
                        words.push(plain(word));
                    }
                    collect(inner, words);
                }
            }
            serde_yaml::Value::Sequence(items) => {
                items.iter().for_each(|item| collect(item, words));
            }
            _ => {}
        }
    }
    let value: serde_yaml::Value =
        serde_yaml::from_str(policy).context("flagged package policy is not YAML")?;
    let mut words = Vec::new();
    collect(&value, &mut words);
    words.retain(|word| word.len() >= 4);
    anyhow::ensure!(!words.is_empty(), "flagged package policy lists no words");
    Ok(words)
}

/// Whether the project or its Homebrew name holds a flagged word. Better to leave out one
/// package too many than to propose a removed one.
pub fn is_flagged(words: &[String], entry: &Entry) -> bool {
    let (repo, name) = (plain(&entry.repo), plain(&entry.name));
    words
        .iter()
        .any(|word| repo.contains(word.as_str()) || name.contains(word.as_str()))
}

/// The package identifiers that open `New package:` pull requests ask for.
pub fn requested_ids<'a>(titles: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    titles
        .filter_map(|title| {
            let (kind, rest) = title.split_once(':')?;
            kind.trim()
                .eq_ignore_ascii_case("new package")
                .then(|| rest.split_whitespace().next())?
        })
        .collect()
}

/// What the installer links of every winget manifest already download.
#[derive(Debug, Default)]
pub struct Published {
    /// `owner/name` of the GitHub projects, lowercase.
    repos: HashSet<String>,
    /// File names, letters and digits only.
    files: HashSet<String>,
}

impl Published {
    pub fn new<'a>(urls: impl Iterator<Item = &'a str>) -> Result<Self> {
        let pattern = crate::brewcand::repo_pattern()?;
        let mut published = Published::default();
        for url in urls {
            if let Some(repo) = crate::brewcand::github_repo_in(&pattern, url) {
                published.repos.insert(repo);
            }
            let path = url.split(['?', '#']).next().unwrap_or_default();
            published
                .files
                .insert(plain(path.rsplit('/').next().unwrap_or_default()));
        }
        Ok(published)
    }

    /// Whether winget already installs from this project, or a file of the same name that
    /// carries the project's own name (a vendor's mirror of the release).
    pub fn has(&self, entry: &Entry, windows_files: &[&str]) -> bool {
        if self.repos.contains(&entry.repo) {
            return true;
        }
        let repo_name = entry.repo.rsplit('/').next().unwrap_or_default();
        let names: Vec<String> = [repo_name, entry.name.as_str()]
            .iter()
            .map(|name| plain(name))
            .filter(|name| name.len() >= 3)
            .collect();
        windows_files.iter().map(|file| plain(file)).any(|file| {
            names.iter().any(|name| file.contains(name.as_str())) && self.files.contains(&file)
        })
    }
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

    #[test]
    fn flagged_and_requested_packages_are_recognised() {
        let policy = "a:\n- or:\n  - titleContains:\n      pattern: GhostScript\n      isRegex: False\n  - bodyContains:\n      pattern: Other\n";
        let words = flagged_words(policy).unwrap();
        assert_eq!(words, ["ghostscript"]);
        let entry = |repo: &str, name: &str| Entry {
            repo: repo.to_string(),
            kind: "formula",
            name: name.to_string(),
            installs: 0,
        };
        assert!(is_flagged(
            &words,
            &entry("artifexsoftware/ghostpdl-downloads", "ghostscript")
        ));
        assert!(!is_flagged(&words, &entry("me/tool", "tool")));
        assert!(flagged_words("a: 1").is_err());

        let titles = [
            "New package: rustdesk.rustdesk version 1.5.0",
            "New version: A.B version 2",
        ];
        assert_eq!(requested_ids(titles.into_iter()), ["rustdesk.rustdesk"]);
    }

    #[test]
    fn a_project_winget_already_downloads_is_recognised() {
        let published = Published::new(
            [
                "https://github.com/Azure/azure-cli/releases/download/v1/az.msi",
                "https://vendor.test/dl/micro-2.0-win64.zip?x=1",
                "https://vendor.test/Setup-x64.exe",
            ]
            .into_iter(),
        )
        .unwrap();
        let entry = |repo: &str| Entry {
            repo: repo.to_string(),
            kind: "formula",
            name: repo.rsplit('/').next().unwrap_or_default().to_string(),
            installs: 0,
        };
        assert!(published.has(&entry("azure/azure-cli"), &[]));
        assert!(published.has(&entry("me/micro"), &["micro-2.0-win64.zip"]));
        assert!(!published.has(&entry("me/micro"), &["micro-2.1-win64.zip"]));
        // A file name that does not say which program it is proves nothing.
        assert!(!published.has(&entry("me/tool"), &["Setup-x64.exe"]));
    }
}
