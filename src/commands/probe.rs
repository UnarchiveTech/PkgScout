//! `probe`: diagnose the feed and git sources for one repository.

use crate::*;

/// Probe: diagnose the feed and git sources for one repository.
pub fn run_probe(repo: String) -> Result<()> {
    // Full URL or host/owner/repo: Codeberg/Gitea/Forgejo check,
    // or Bitbucket tag check on bitbucket.org.
    let probe_url = if repo.contains("://") {
        Some(repo.clone())
    } else if repo.contains('/') && repo.split('/').count() >= 3 {
        Some(format!("https://{repo}"))
    } else {
        None
    };
    if let Some(url) = probe_url {
        println!(
            "latest.yml/latest.json={:?} urls={:?}",
            extra_sources::latest_yml(&url),
            extra_sources::version_file_urls(&url)
        );
        if let Some((workspace, slug)) = extra_sources::bitbucket_repo(&url) {
            let api = extra_sources::bitbucket_latest_from_api(&workspace, &slug);
            println!("bitbucket: workspace={workspace} slug={slug}");
            println!("bitbucket: refs/tags (best)={api:?}");
            println!(
                "bitbucket: latest (API, else git tags)={:?}",
                extra_sources::bitbucket_latest(&url)
            );
            return Ok(());
        }
        if extra_sources::sourcehut_project(&url).is_some() {
            println!(
                "sourcehut: repo={:?}",
                extra_sources::sourcehut_project(&url)
            );
            println!(
                "sourcehut: latest (git tags)={:?}",
                extra_sources::sourcehut_latest(&url)
            );
            return Ok(());
        }
        match extra_sources::forge_repo(&url) {
            Some((host, owner, name)) => {
                let latest = extra_sources::forge_latest_release(&host, &owner, &name);
                println!("forge: host={host} repo={owner}/{name}");
                println!("forge: releases/latest={latest:?}");
                println!(
                    "forge: latest (release, else tags)={:?}",
                    extra_sources::forge_latest(&url)
                );
            }
            None => println!("forge: not a Codeberg/Gitea/Forgejo repo URL: {url}"),
        }
        return Ok(());
    }
    let (status, versions, etag) = fetch::probe_atom(&repo);
    println!(
        "atom: status={status:?} entries={} etag={etag:?}",
        versions.len()
    );
    println!(
        "atom: max={:?}",
        version::max_version(versions.iter().map(String::as_str))
    );
    let (tags, error) = fetch::fetch_tags(&repo);
    println!("git : tags={} error={error:?}", tags.len());
    println!(
        "git : max={:?}",
        version::max_version(tags.iter().map(String::as_str))
    );
    Ok(())
}
