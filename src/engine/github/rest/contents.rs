//! Reading a directory's files through public endpoints, which need no token.

use futures_util::StreamExt;
use reqwest::Method;
use serde::Deserialize;

use super::{
    super::{
        GitHubError,
        client::{GitHub, GitHubFile},
        utils::PackagePath,
    },
    transport::SendJson,
};

#[derive(Deserialize)]
struct ContentEntry {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    download_url: Option<String>,
}

impl GitHub {
    /// Returns the name and text of every file directly inside `path`.
    ///
    /// Uses the REST contents endpoint for the listing and the raw download URLs for the text, so
    /// it works without a token (subject to GitHub's lower anonymous rate limit).
    pub async fn get_directory_texts_public(
        &self,
        owner: &str,
        repo: &str,
        path: &PackagePath,
    ) -> Result<Vec<GitHubFile>, GitHubError> {
        let entries = self
            .rest(
                Method::GET,
                &format!("repos/{owner}/{repo}/contents/{path}"),
            )
            .send_json::<Vec<ContentEntry>>()
            .await?;

        let mut files = Vec::new();
        for entry in entries {
            let (true, Some(url)) = (entry.kind == "file", entry.download_url) else {
                continue;
            };
            // The client carries the user's token: only send it to GitHub's own file host.
            if !is_github_file_host(&url) {
                continue;
            }
            let response = self.0.get(url).send().await?.error_for_status()?;
            if response
                .content_length()
                .is_some_and(|len| len > MAX_MANIFEST_BYTES as u64)
            {
                continue;
            }
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            let mut too_large = false;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                if bytes.len().saturating_add(chunk.len()) > MAX_MANIFEST_BYTES {
                    too_large = true;
                    break;
                }
                bytes.extend_from_slice(&chunk);
            }
            if too_large {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            files.push(GitHubFile::new(entry.name, text));
        }
        Ok(files)
    }
}

/// A manifest file is a few kilobytes; anything past this is not one.
const MAX_MANIFEST_BYTES: usize = 4 << 20;

fn is_github_file_host(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("raw.githubusercontent.com" | "api.github.com")
            )
    })
}

#[cfg(test)]
mod tests {
    use super::ContentEntry;

    #[test]
    fn only_github_file_hosts_get_the_token() {
        assert!(super::is_github_file_host(
            "https://raw.githubusercontent.com/microsoft/winget-pkgs/master/a.yaml"
        ));
        assert!(!super::is_github_file_host("https://evil.example/a.yaml"));
        assert!(!super::is_github_file_host(
            "http://raw.githubusercontent.com/a.yaml"
        ));
    }

    #[test]
    fn parses_a_contents_listing() {
        let json = r#"[
            {"name":"Microsoft.PowerToys.installer.yaml","type":"file","download_url":"https://raw.githubusercontent.com/microsoft/winget-pkgs/master/a.yaml"},
            {"name":"sub","type":"dir","download_url":null}
        ]"#;
        let entries = serde_json::from_str::<Vec<ContentEntry>>(json).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, "file");
        assert!(entries[0].download_url.is_some());
        assert_eq!(entries[1].kind, "dir");
        assert!(entries[1].download_url.is_none());
    }
}
