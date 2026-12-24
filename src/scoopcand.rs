//! Scoop candidates: popular GitHub projects that already have a winget
//! package, publish a Windows release and have no manifest in the main Scoop
//! buckets yet.
//!
//! Only reads public data and writes a report. Nothing is submitted to
//! Scoop; adding a manifest is a manual, reviewed step.

use anyhow::{Context, Result};

/// A release file that looks like a Windows installer or portable archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinAsset {
    pub name: String,
    /// `zip`, `7z`, `exe` or `msi`
    pub kind: &'static str,
    /// `x64`, `arm64`, `x86` or `unspecified`
    pub arch: &'static str,
}

impl WinAsset {
    /// An archive Scoop can unpack without running an installer.
    pub fn portable(&self) -> bool {
        matches!(self.kind, "zip" | "7z")
    }
}

/// Classify a release file name. Source archives and files for other
/// systems are left out.
pub fn win_asset(name: &str) -> Option<WinAsset> {
    let lower = name.to_ascii_lowercase();
    let parts: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    let has_word = |words: &[&str]| words.iter().any(|word| parts.contains(word));
    if has_word(&[
        "source", "src", "linux", "macos", "mac", "osx", "darwin", "android", "ios", "bsd",
        "freebsd", "openbsd", "netbsd", "symbols", "debug", "pdb",
    ]) {
        return None;
    }
    let kind = [
        (".zip", "zip"),
        (".7z", "7z"),
        (".exe", "exe"),
        (".msi", "msi"),
    ]
    .into_iter()
    .find(|(extension, _)| lower.ends_with(extension))?
    .1;
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let arch = if has(&["arm64", "aarch64"]) {
        "arm64"
    } else if has(&[
        "x64", "x86_64", "x86-64", "amd64", "win64", "64bit", "64-bit",
    ]) {
        "x64"
    } else if has(&["x86", "i386", "i686", "win32", "32bit", "32-bit", "ia32"]) {
        "x86"
    } else {
        "unspecified"
    };
    Some(WinAsset {
        name: name.to_string(),
        kind,
        arch,
    })
}

/// A project's latest release: tag, publish date and its Windows files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinRelease {
    pub tag: String,
    pub published: String,
    pub assets: Vec<WinAsset>,
}

/// Read one `latestRelease` GraphQL node. `None` when there is no release
/// or it has no Windows file.
pub fn win_release(node: &serde_json::Value) -> Option<WinRelease> {
    let release = node.get("latestRelease").filter(|r| !r.is_null())?;
    let assets: Vec<WinAsset> = release
        .pointer("/releaseAssets/nodes")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|asset| win_asset(asset.get("name")?.as_str()?))
        .collect();
    if assets.is_empty() {
        return None;
    }
    Some(WinRelease {
        tag: release.get("tagName")?.as_str()?.to_string(),
        published: release
            .get("publishedAt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        assets,
    })
}

/// App names in a Scoop bucket, from GitHub's recursive tree listing of the
/// bucket repository (`bucket/<name>.json`).
pub fn bucket_names(tree_json: &str) -> Result<Vec<String>> {
    let tree: serde_json::Value =
        serde_json::from_str(tree_json).context("bucket listing is not JSON")?;
    if tree.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
        anyhow::bail!("the bucket listing is too large for one request");
    }
    let entries = tree
        .get("tree")
        .and_then(|v| v.as_array())
        .context("bucket listing has no tree")?;
    Ok(entries
        .iter()
        .filter_map(|entry| entry.get("path")?.as_str())
        .filter_map(|path| path.strip_prefix("bucket/")?.strip_suffix(".json"))
        .filter_map(|name| name.rsplit('/').next())
        .filter(|name| !name.is_empty() && !name.starts_with('.'))
        .map(|name| name.to_ascii_lowercase())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_files_are_told_from_other_files() {
        let found = |name: &str| win_asset(name).map(|a| (a.kind, a.arch));
        assert_eq!(found("App-1.2.0-win-x64.zip"), Some(("zip", "x64")));
        assert_eq!(found("App_Setup_arm64.exe"), Some(("exe", "arm64")));
        assert_eq!(found("app-i686.7z"), Some(("7z", "x86")));
        assert_eq!(found("App.msi"), Some(("msi", "unspecified")));
        assert_eq!(found("app-linux-x64.zip"), None);
        assert_eq!(found("app-macos-arm64.zip"), None);
        assert_eq!(found("app-1.0-source.zip"), None);
        assert_eq!(found("app-x64.dmg"), None);
        assert_eq!(found("app.exe.sha256"), None);
        assert!(win_asset("a.zip").unwrap().portable());
        assert!(!win_asset("a.exe").unwrap().portable());
    }

    #[test]
    fn a_release_node_is_read() {
        let node: serde_json::Value = serde_json::from_str(
            r#"{"latestRelease":{"tagName":"v1.0","publishedAt":"2026-01-02T03:04:05Z",
                "releaseAssets":{"nodes":[{"name":"app-win-x64.zip"},{"name":"app.tar.gz"}]}}}"#,
        )
        .unwrap();
        let release = win_release(&node).unwrap();
        assert_eq!(release.tag, "v1.0");
        assert_eq!(release.assets.len(), 1);
        assert!(win_release(&serde_json::json!({"latestRelease": null})).is_none());
        assert!(win_release(&serde_json::Value::Null).is_none());
    }

    #[test]
    fn bucket_names_come_from_the_tree() {
        let json = r#"{"truncated":false,"tree":[
            {"path":"README.md"},{"path":"bucket"},{"path":"bucket/7zip.json"},
            {"path":"bucket/Obs-Studio.json"},{"path":"bucket/sub/deep.json"},
            {"path":"bucket/.hidden.json"},{"path":"scripts/x.json"}]}"#;
        assert_eq!(
            bucket_names(json).unwrap(),
            vec!["7zip", "obs-studio", "deep"]
        );
        assert!(bucket_names(r#"{"truncated":true,"tree":[]}"#).is_err());
        assert!(bucket_names("[]").is_err());
    }
}
