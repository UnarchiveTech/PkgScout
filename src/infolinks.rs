//! Dead information links in a generated manifest. They are copied from the
//! previous version, and winget-pkgs refuses a manifest whose link is gone.
//! A moved GitHub license link is pointed at the current file; any other dead
//! link is left out, as every such field is optional.

use std::time::Duration;

/// Top-level locale fields that hold an optional link.
const LINK_KEYS: [&str; 8] = [
    "PublisherUrl",
    "PublisherSupportUrl",
    "PrivacyUrl",
    "PackageUrl",
    "LicenseUrl",
    "CopyrightUrl",
    "ReleaseNotesUrl",
    "PurchaseUrl",
];

/// The key and link of a top-level link line.
fn link_of(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(": ")?;
    let url = value.trim().trim_matches(['\'', '"']);
    (LINK_KEYS.contains(&key) && url.starts_with("http")).then_some((key, url))
}

/// The manifest with its dead links replaced or left out, and one note for
/// each change. `replacement` gives the new address for a dead link.
fn repair(
    manifest: &str,
    is_dead: &mut dyn FnMut(&str) -> bool,
    replacement: &mut dyn FnMut(&str, &str) -> Option<String>,
) -> (String, Vec<String>) {
    let mut out = String::with_capacity(manifest.len());
    let mut notes = Vec::new();
    for line in manifest.split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        match link_of(text) {
            Some((key, url)) if is_dead(url) => match replacement(key, url) {
                Some(new) => {
                    out.push_str(&format!("{key}: {new}{}", &line[text.len()..]));
                    notes.push(format!("{key} moved to {new}"));
                }
                None => notes.push(format!("dead {key} left out ({url})")),
            },
            _ => out.push_str(line),
        }
    }
    (out, notes)
}

/// Gone for certain. A timeout, a refusal or a server error says nothing
/// about the page, so the link stays. A server may answer `HEAD` wrongly,
/// so `GET` confirms.
fn is_dead(url: &str) -> bool {
    let gone = |request: crate::http::Request| {
        matches!(
            request.timeout(Duration::from_secs(20)).call(),
            Err(crate::http::Error::Status(404 | 410, _))
        )
    };
    gone(crate::http::head(url)) && gone(crate::http::get(url))
}

/// `owner/repo` of a link to a file in a GitHub repository.
fn github_repo(url: &str) -> Option<String> {
    let path = url.strip_prefix("https://github.com/")?;
    let mut parts = path.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    (parts.next() == Some("blob")).then(|| format!("{owner}/{repo}"))
}

/// Where the repository's license file is now, for a dead license link.
fn current_license(key: &str, url: &str, token: Option<&str>) -> Option<String> {
    if !matches!(key, "LicenseUrl" | "CopyrightUrl") {
        return None;
    }
    let repo = github_repo(url)?;
    let mut request = crate::http::get(&format!("https://api.github.com/repos/{repo}/license"))
        .set("User-Agent", "pkgscout/0.1 (+link check)")
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20));
    if let Some(token) = token {
        request = request.set("Authorization", &format!("Bearer {token}"));
    }
    let answer: serde_json::Value = request.call().ok()?.into_json().ok()?;
    answer["html_url"].as_str().map(str::to_string)
}

/// Repair the dead links of every manifest about to be submitted.
pub fn repair_changes(
    changes: &mut crate::engine::github::utils::pull_request::Changes,
    token: Option<&str>,
) -> Vec<String> {
    let mut checked = std::collections::HashMap::new();
    let mut notes = Vec::new();
    for change in changes.iter_mut() {
        let (manifest, found) = repair(
            change.manifest(),
            &mut |url| {
                *checked
                    .entry(url.to_string())
                    .or_insert_with(|| is_dead(url))
            },
            &mut |key, url| current_license(key, url, token),
        );
        if !found.is_empty() {
            change.set_manifest(&manifest);
            notes.extend(found);
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_links_are_moved_or_left_out() {
        let manifest = "PackageName: A\r\n\
            LicenseUrl: https://github.com/o/r/blob/main/License.txt\r\n\
            PrivacyUrl: https://e.com/privacy\r\n\
            PackageUrl: https://e.com/\r\n\
            Documentations:\r\n  DocumentUrl: https://e.com/privacy\r\n";
        let (out, notes) = repair(
            manifest,
            &mut |url| url != "https://e.com/",
            &mut |key, _| (key == "LicenseUrl").then(|| "https://e.com/LICENCE".to_string()),
        );
        assert_eq!(
            out,
            "PackageName: A\r\n\
            LicenseUrl: https://e.com/LICENCE\r\n\
            PackageUrl: https://e.com/\r\n\
            Documentations:\r\n  DocumentUrl: https://e.com/privacy\r\n"
        );
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn only_github_files_have_a_repository_to_ask() {
        assert_eq!(
            github_repo("https://github.com/o/r/blob/main/LICENSE").as_deref(),
            Some("o/r")
        );
        assert_eq!(github_repo("https://github.com/o/r/issues"), None);
        assert_eq!(github_repo("https://e.com/o/r/blob/main/LICENSE"), None);
    }
}
