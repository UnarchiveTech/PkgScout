//! Homebrew cask candidates: popular GitHub projects that already have a
//! winget package, publish a macOS installer and have no cask yet.
//!
//! Only reads public data and writes a report. Nothing is submitted to
//! Homebrew; adding a cask is a manual, reviewed step.

use anyhow::{Context, Result};
use std::collections::HashSet;

/// A release file that looks like a macOS installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacAsset {
    pub name: String,
    /// `dmg` or `pkg`
    pub kind: &'static str,
    /// `arm64`, `intel`, `universal` or `unspecified`
    pub arch: &'static str,
}

/// Classify a release file name. Source archives and files for other
/// systems are left out.
pub fn mac_asset(name: &str) -> Option<MacAsset> {
    let lower = name.to_ascii_lowercase();
    let parts: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let has_word = |words: &[&str]| words.iter().any(|word| parts.contains(word));
    if has_word(&[
        "source", "src", "win", "win32", "win64", "windows", "linux", "android", "ios", "bsd",
        "freebsd", "openbsd", "netbsd",
    ]) && !has_word(&["darwin", "macos", "osx", "mac"])
    {
        return None;
    }
    let kind = if lower.ends_with(".dmg") {
        "dmg"
    } else if lower.ends_with(".pkg") {
        "pkg"
    } else {
        return None;
    };
    let arch = if has(&["universal"]) {
        "universal"
    } else if has(&["arm64", "aarch64", "apple-silicon", "applesilicon"]) {
        "arm64"
    } else if has(&["x64", "x86_64", "x86-64", "intel", "amd64"]) {
        "intel"
    } else {
        "unspecified"
    };
    Some(MacAsset {
        name: name.to_string(),
        kind,
        arch,
    })
}

/// Whether a winget package id is a pre-release channel
/// (`Publisher.App.Beta`, `UniGetUI.Pre-Release`, `.Nightly`, ...).
pub fn is_prerelease_id(package_id: &str) -> bool {
    package_id.to_ascii_lowercase().split('.').any(|part| {
        matches!(
            part,
            "beta"
                | "alpha"
                | "pre-release"
                | "prerelease"
                | "preview"
                | "nightly"
                | "canary"
                | "dev"
                | "insider"
                | "insiders"
                | "unstable"
                | "rc"
        )
    })
}

/// For rows that would get the same cask token, the index of the one to
/// keep: a stable package over a pre-release one, then the first (most
/// starred). `rows` holds `(token, is_prerelease)` in report order; the
/// result is the kept indices, in the same order.
pub fn keep_one_per_token(rows: &[(String, bool)]) -> Vec<usize> {
    let mut best: std::collections::HashMap<&str, usize> = Default::default();
    for (index, (token, pre)) in rows.iter().enumerate() {
        match best.get(token.as_str()) {
            Some(&kept) if !(rows[kept].1 && !pre) => {}
            _ => {
                best.insert(token, index);
            }
        }
    }
    let mut kept: Vec<usize> = best.into_values().collect();
    kept.sort_unstable();
    kept
}

/// What Homebrew's cask list already covers.
#[derive(Debug, Default)]
pub struct CaskIndex {
    pub tokens: HashSet<String>,
    /// `owner/name` of every GitHub project a cask points at, lowercase.
    pub repos: HashSet<String>,
}

impl CaskIndex {
    /// Whether Homebrew already has this name, or a closely related one:
    /// `obs` and `obs-studio`, `dbeaver-community` and `dbeaver`. Related
    /// means one name is the other plus whole hyphen-separated words, and
    /// the shorter one has at least 3 letters.
    pub fn has_name(&self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        self.tokens.contains(token)
            || self.tokens.iter().any(|existing| {
                let (short, long) = if existing.len() <= token.len() {
                    (existing.as_str(), token)
                } else {
                    (token, existing.as_str())
                };
                short.len() >= 3
                    && long.len() > short.len()
                    && long.starts_with(short)
                    && long.as_bytes()[short.len()] == b'-'
            })
    }
}

/// Read Homebrew's `cask.json` (`https://formulae.brew.sh/api/cask.json`).
pub fn cask_index(json: &str) -> Result<CaskIndex> {
    let list: Vec<serde_json::Value> =
        serde_json::from_str(json).context("cask list is not a JSON array")?;
    let pattern = repo_pattern()?;
    let mut index = CaskIndex::default();
    for cask in &list {
        if let Some(token) = cask.get("token").and_then(|v| v.as_str()) {
            index.tokens.insert(token.to_ascii_lowercase());
        }
        for field in ["homepage", "url"] {
            let Some(text) = cask.get(field).and_then(|v| v.as_str()) else {
                continue;
            };
            if let Some(repo) = github_repo_in(&pattern, text) {
                index.repos.insert(repo);
            }
        }
    }
    Ok(index)
}

/// Add Homebrew's formulae (`https://formulae.brew.sh/api/formula.json`) to
/// the index: a command-line tool that is a formula needs no cask.
pub fn add_formulae(index: &mut CaskIndex, json: &str) -> Result<()> {
    let list: Vec<serde_json::Value> =
        serde_json::from_str(json).context("formula list is not a JSON array")?;
    let pattern = repo_pattern()?;
    for formula in &list {
        if let Some(name) = formula.get("name").and_then(|v| v.as_str()) {
            index.tokens.insert(name.to_ascii_lowercase());
        }
        for text in [
            formula.get("homepage").and_then(|v| v.as_str()),
            formula.pointer("/urls/stable/url").and_then(|v| v.as_str()),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(repo) = github_repo_in(&pattern, text) {
                index.repos.insert(repo);
            }
        }
    }
    Ok(())
}

pub(crate) fn repo_pattern() -> Result<regex::Regex> {
    Ok(regex::Regex::new(r"github\.com/([^/\s]+)/([^/\s?#]+)")?)
}

pub(crate) fn github_repo_in(pattern: &regex::Regex, text: &str) -> Option<String> {
    let found = pattern.captures(text)?;
    let name = found[2].trim_end_matches(".git");
    Some(format!("{}/{}", &found[1], name).to_ascii_lowercase())
}

/// The cask token a project would get: lowercase words joined by hyphens.
pub fn token_for(repo_name: &str) -> String {
    let mut token = String::new();
    for ch in repo_name.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            token.push(ch);
        } else if !token.ends_with('-') && !token.is_empty() {
            token.push('-');
        }
    }
    token.trim_end_matches('-').to_string()
}

/// A project's latest release: tag, publish date and its macOS files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacRelease {
    pub tag: String,
    pub published: String,
    pub assets: Vec<MacAsset>,
}

/// Read one `latestRelease` GraphQL node. `None` when there is no release
/// or it has no macOS installer.
pub fn mac_release(node: &serde_json::Value) -> Option<MacRelease> {
    let release = node.get("latestRelease").filter(|r| !r.is_null())?;
    let assets: Vec<MacAsset> = release
        .pointer("/releaseAssets/nodes")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|asset| mac_asset(asset.get("name")?.as_str()?))
        .collect();
    if assets.is_empty() {
        return None;
    }
    Some(MacRelease {
        tag: release.get("tagName")?.as_str()?.to_string(),
        published: release
            .get("publishedAt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        assets,
    })
}

/// The latest release (tag, date, first 60 file names) of each GitHub
/// project, read in GraphQL batches of 25. One node per repository, in the
/// same order; a repository whose batch failed or was not found is `Null`.
pub fn latest_release_nodes(repos: &[&str], token: &str) -> Vec<serde_json::Value> {
    let mut nodes = Vec::with_capacity(repos.len());
    for chunk in repos.chunks(25) {
        let mut query = String::from("query{");
        for (index, repo) in chunk.iter().enumerate() {
            let (owner, name) = repo.split_once('/').unwrap_or(("", ""));
            let quote = |text: &str| serde_json::to_string(text).unwrap_or_default();
            query.push_str(&format!(
                "r{index}:repository(owner:{},name:{}){{latestRelease{{tagName publishedAt releaseAssets(first:60){{nodes{{name}}}}}}}}",
                quote(owner),
                quote(name)
            ));
        }
        query.push('}');
        match crate::prcheck::graphql(&query, serde_json::Value::Null, token) {
            Ok(data) => {
                for index in 0..chunk.len() {
                    nodes.push(
                        data.get(format!("r{index}"))
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                    );
                }
            }
            Err(error) => {
                eprintln!("  release batch failed ({error})");
                nodes.extend(std::iter::repeat_n(serde_json::Value::Null, chunk.len()));
            }
        }
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_installers_are_told_from_other_files() {
        let arch = |name: &str| mac_asset(name).map(|a| (a.kind, a.arch));
        assert_eq!(arch("App-1.2.0-arm64.dmg"), Some(("dmg", "arm64")));
        assert_eq!(arch("App_1.2.0_x64.dmg"), Some(("dmg", "intel")));
        assert_eq!(arch("App-universal.pkg"), Some(("pkg", "universal")));
        assert_eq!(arch("App.dmg"), Some(("dmg", "unspecified")));
        // A zip is usually a bare command-line binary, which is a formula.
        assert_eq!(arch("app-macos-arm64.zip"), None);
        assert_eq!(arch("app-windows-x64.zip"), None);
        assert_eq!(arch("app-linux-x64.tar.gz"), None);
        assert_eq!(arch("app-1.0-source.zip"), None);
        assert_eq!(arch("App-Win64.dmg"), None);
        assert_eq!(arch("App-darwin-arm64.dmg"), Some(("dmg", "arm64")));
    }

    #[test]
    fn casks_are_matched_by_token_and_by_repository() {
        let json = r#"[
            {"token":"Foo-App","homepage":"https://github.com/Acme/Foo","url":"https://example.com/foo.dmg"},
            {"token":"bar","homepage":"https://bar.dev","url":"https://github.com/acme/bar.git/releases/x.dmg"}
        ]"#;
        let index = cask_index(json).unwrap();
        assert!(index.tokens.contains("foo-app"));
        assert!(index.repos.contains("acme/foo"));
        assert!(index.repos.contains("acme/bar"));
        assert!(!index.repos.contains("acme/baz"));
    }

    #[test]
    fn formulae_count_as_already_in_homebrew() {
        let mut index = cask_index("[]").unwrap();
        add_formulae(
            &mut index,
            r#"[{"name":"hugo","homepage":"https://gohugo.io","urls":{"stable":{"url":"https://github.com/gohugoio/hugo/archive/v1.tar.gz"}}}]"#,
        )
        .unwrap();
        assert!(index.tokens.contains("hugo"));
        assert!(index.repos.contains("gohugoio/hugo"));
    }

    #[test]
    fn related_names_count_as_present() {
        let mut index = CaskIndex::default();
        index.tokens.insert("obs".into());
        index.tokens.insert("dbeaver-community".into());
        index.tokens.insert("go".into());
        assert!(index.has_name("obs-studio"));
        assert!(index.has_name("dbeaver"));
        assert!(index.has_name("obs"));
        assert!(!index.has_name("go-tool"));
        assert!(!index.has_name("observer"));
        assert!(!index.has_name(""));
    }

    #[test]
    fn prerelease_ids_and_duplicates() {
        assert!(is_prerelease_id("Hiddify.Next.Beta"));
        assert!(is_prerelease_id("MartiCliment.UniGetUI.Pre-Release"));
        assert!(!is_prerelease_id("Hiddify.Next"));
        assert!(!is_prerelease_id("Devtools.App"));
        let rows = vec![
            ("a".to_string(), true),
            ("b".to_string(), false),
            ("a".to_string(), false),
            ("b".to_string(), false),
        ];
        // `a`: the stable second row beats the pre-release first one;
        // `b`: the first (most starred) stays.
        assert_eq!(keep_one_per_token(&rows), vec![1, 2]);
    }

    #[test]
    fn bsd_installers_are_not_macos() {
        assert!(mac_asset("Sunshine-FreeBSD-15.1-amd64.pkg").is_none());
        assert!(mac_asset("Sunshine-macOS-arm64.dmg").is_some());
    }

    #[test]
    fn tokens_are_lowercase_words_with_hyphens() {
        assert_eq!(token_for("My_Cool.App"), "my-cool-app");
        assert_eq!(token_for("--Odd--"), "odd");
    }

    #[test]
    fn release_without_a_mac_file_is_not_a_candidate() {
        let node = serde_json::json!({"latestRelease": {
            "tagName": "v1", "publishedAt": "2026-01-01T00:00:00Z",
            "releaseAssets": {"nodes": [{"name": "app-win-x64.exe"}, {"name": "App-arm64.dmg"}]}
        }});
        let release = mac_release(&node).unwrap();
        assert_eq!(release.tag, "v1");
        assert_eq!(release.assets.len(), 1);
        let none = serde_json::json!({"latestRelease": {
            "tagName": "v1", "releaseAssets": {"nodes": [{"name": "app.exe"}]}
        }});
        assert!(mac_release(&none).is_none());
        assert!(mac_release(&serde_json::json!({"latestRelease": null})).is_none());
    }
}
