//! Dead information links in a generated manifest. They are copied from the
//! previous version, and winget-pkgs refuses a manifest whose link is broken.
//! A moved GitHub license link is pointed at the current file; any other gone
//! link is left out, as every such field is optional. A link answering with a
//! server error is switched to or from `www.` when that form loads.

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

/// What to do with one link.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Keep,
    /// Gone, with no other address: the field is left out.
    Drop,
    /// Another address for the same page.
    Use(String),
}

/// The manifest with its broken links replaced or left out, and one note for
/// each change.
fn repair(manifest: &str, check: &mut dyn FnMut(&str, &str) -> Verdict) -> (String, Vec<String>) {
    let mut out = String::with_capacity(manifest.len());
    let mut notes = Vec::new();
    for line in manifest.split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        let Some((key, url)) = link_of(text) else {
            out.push_str(line);
            continue;
        };
        match check(key, url) {
            Verdict::Keep => out.push_str(line),
            Verdict::Use(new) => {
                out.push_str(&format!("{key}: {new}{}", &line[text.len()..]));
                notes.push(format!("{key} moved to {new}"));
            }
            Verdict::Drop => notes.push(format!("dead {key} left out ({url})")),
        }
    }
    (out, notes)
}

/// How a link answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Loads,
    /// 404 or 410.
    Gone,
    ServerError,
    /// A timeout or a refusal says nothing about the page.
    Unknown,
}

/// A server may answer `HEAD` wrongly, so `GET` confirms a failure.
fn answer(url: &str) -> Answer {
    let ask = |request: crate::http::Request| match request.timeout(Duration::from_secs(20)).call()
    {
        Ok(_) => Answer::Loads,
        Err(crate::http::Error::Status(404 | 410, _)) => Answer::Gone,
        Err(crate::http::Error::Status(500.., _)) => Answer::ServerError,
        Err(_) => Answer::Unknown,
    };
    match ask(crate::http::head(url)) {
        Answer::Loads => Answer::Loads,
        _ => ask(crate::http::get(url)),
    }
}

/// The same address with `www.` added or removed.
fn other_www(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    Some(match rest.strip_prefix("www.") {
        Some(bare) => format!("{scheme}://{bare}"),
        None => format!("{scheme}://www.{rest}"),
    })
}

/// A gone link is replaced if possible, else left out. A link answering with a
/// server error is only changed when its other `www` form loads.
fn judge(
    url: &str,
    answer: &mut dyn FnMut(&str) -> Answer,
    replacement: &mut dyn FnMut() -> Option<String>,
) -> Verdict {
    match answer(url) {
        Answer::Gone => replacement().map_or(Verdict::Drop, Verdict::Use),
        Answer::ServerError => other_www(url)
            .filter(|other| answer(other) == Answer::Loads)
            .map_or(Verdict::Keep, Verdict::Use),
        Answer::Loads | Answer::Unknown => Verdict::Keep,
    }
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

/// Repair the broken links of every manifest about to be submitted.
pub fn repair_changes(
    changes: &mut crate::engine::github::utils::pull_request::Changes,
    token: Option<&str>,
) -> Vec<String> {
    let mut checked = std::collections::HashMap::new();
    let mut notes = Vec::new();
    for change in changes.iter_mut() {
        let (manifest, found) = repair(change.manifest(), &mut |key, url| {
            checked
                .entry((key.to_string(), url.to_string()))
                .or_insert_with(|| {
                    judge(url, &mut answer, &mut || current_license(key, url, token))
                })
                .clone()
        });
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
        let (out, notes) = repair(manifest, &mut |key, url| match (key, url) {
            (_, "https://e.com/") => Verdict::Keep,
            ("LicenseUrl", _) => Verdict::Use("https://e.com/LICENCE".to_string()),
            _ => Verdict::Drop,
        });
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
    fn a_server_error_is_fixed_only_by_a_working_www_form() {
        let mut only_bare = |url: &str| {
            if url == "https://e.com/l" {
                Answer::Loads
            } else {
                Answer::ServerError
            }
        };
        assert_eq!(
            judge("https://www.e.com/l", &mut only_bare, &mut || None),
            Verdict::Use("https://e.com/l".to_string())
        );
        assert_eq!(
            judge("https://f.com/l", &mut only_bare, &mut || None),
            Verdict::Keep
        );
        assert_eq!(
            judge("https://e.com/l", &mut |_| Answer::Unknown, &mut || None),
            Verdict::Keep
        );
        assert_eq!(
            judge("https://e.com/l", &mut |_| Answer::Gone, &mut || None),
            Verdict::Drop
        );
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
