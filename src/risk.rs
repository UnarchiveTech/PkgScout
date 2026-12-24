//! Risk flags: signs in a release that a package update is likely to fail
//! winget-pkgs validation, found from the file list alone (no download).
//!
//! A flag is a hint, not a verdict, so each one has an action that `[[risk]]`
//! rules in the config can change per package: `allow` plans the package,
//! `skip` leaves it out, and `verify` (the default) downloads the package and
//! reads its signature, leaving it out only when it is signed with a
//! self-signed certificate (or not signed at all).

use pkgscout_analysis::signature::Signer;
use serde::{Deserialize, Serialize};

/// One thing that makes an update risky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Flag {
    /// A certificate file ships next to an MSIX/APPX package: the package is
    /// probably signed with a self-signed certificate that users import by
    /// hand, and winget validation rejects it (`Validation-Certificate-Root`).
    SideloadCert,
}

impl Flag {
    /// The name used in config files and skip reasons.
    pub fn name(self) -> &'static str {
        match self {
            Flag::SideloadCert => "sideload-cert",
        }
    }

    /// What happens when a package has this flag and no rule says otherwise.
    pub fn default_action(self) -> Action {
        match self {
            Flag::SideloadCert => Action::Verify,
        }
    }

    fn explain(self) -> &'static str {
        match self {
            Flag::SideloadCert => {
                "the release ships a certificate file next to an MSIX package, so it is probably signed with a self-signed certificate that winget validation rejects"
            }
        }
    }
}

/// What to do with a flagged package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    /// Plan it anyway.
    Allow,
    /// Leave it out of the plan; the reason shows in `skipped.csv`.
    Skip,
    /// Download the package, read its signature, and leave it out only when
    /// the signature is self-signed or missing.
    Verify,
}

/// One `[[risk]]` entry: the action for a flag on packages matching `id`
/// (`*` matches any characters).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RiskRule {
    pub id: String,
    pub flag: Flag,
    pub action: Action,
}

/// Largest package downloaded to read its signature.
const MAX_VERIFY_BYTES: u64 = 512 * 1024 * 1024;

const CERT_EXTENSIONS: [&str; 5] = [".cer", ".crt", ".pfx", ".p7b", ".p12"];
const MSIX_EXTENSIONS: [&str; 4] = [".msixbundle", ".appxbundle", ".msix", ".appx"];

fn name_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

fn has_extension(url: &str, extensions: &[&str]) -> bool {
    let name = name_of(url);
    extensions.iter().any(|extension| name.ends_with(extension))
}

/// Whether `url` is an MSIX/APPX package or a zip (which may hold one).
pub fn is_package_or_zip(url: &str) -> bool {
    has_extension(url, &MSIX_EXTENSIONS) || has_extension(url, &[".zip"])
}

/// The flags raised by a release. `assets` is the whole file list of the
/// release; `matched` is the files the update would use.
pub fn detect(assets: &[String], matched: &[String]) -> Vec<Flag> {
    let mut flags = Vec::new();
    if matched.iter().any(|url| is_package_or_zip(url))
        && assets
            .iter()
            .any(|url| has_extension(url, &CERT_EXTENSIONS))
        && assets
            .iter()
            .any(|url| has_extension(url, &MSIX_EXTENSIONS))
    {
        flags.push(Flag::SideloadCert);
    }
    flags
}

/// The action for `flag` on `package_id`: the first matching rule, else the
/// flag's default.
pub fn action_for(rules: &[RiskRule], package_id: &str, flag: Flag) -> Action {
    rules
        .iter()
        .find(|rule| rule.flag == flag && crate::config::glob_matches(&rule.id, package_id))
        .map_or_else(|| flag.default_action(), |rule| rule.action)
}

/// The skip reason for the first flag that rules the package out, if any.
/// `signer` reads the package signature; it runs at most once, and only for
/// a flag whose action is `verify`.
pub fn skip_reason(
    rules: &[RiskRule],
    package_id: &str,
    flags: &[Flag],
    mut signer: impl FnMut() -> Result<Signer, String>,
) -> Option<String> {
    let mut read: Option<Result<Signer, String>> = None;
    for flag in flags {
        let name = flag.name();
        match action_for(rules, package_id, *flag) {
            Action::Allow => {}
            Action::Skip => {
                return Some(format!(
                    "risk: {name} ({}); allow it with a [[risk]] rule (id, flag = \"{name}\", action = \"allow\")",
                    flag.explain()
                ));
            }
            Action::Verify => match read.get_or_insert_with(&mut signer) {
                Ok(Signer::SelfSigned) => {
                    return Some(format!(
                        "risk: {name} (the package is signed with a self-signed certificate, which winget validation rejects); allow it with a [[risk]] rule (id, flag = \"{name}\", action = \"allow\")"
                    ));
                }
                Ok(Signer::Unsigned) => {
                    return Some(format!(
                        "risk: {name} (the package is not signed, which winget validation rejects); allow it with a [[risk]] rule (id, flag = \"{name}\", action = \"allow\")"
                    ));
                }
                Ok(Signer::Issued | Signer::Unknown) => {}
                Err(why) => {
                    return Some(format!(
                        "risk: {name} (could not check the signature: {why}); it is checked again on the next run"
                    ));
                }
            },
        }
    }
    None
}

/// Read the signature of the package behind `url` (an MSIX, an APPX or a
/// zip around one). The file is downloaded to a temporary file and removed
/// afterwards. `size` is the size GitHub lists for it, if known.
pub fn signer_of_url(url: &str, size: Option<u64>) -> Result<Signer, String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let limit = MAX_VERIFY_BYTES.min(
        Some(crate::settings().download.max_download_mb)
            .filter(|mb| *mb > 0)
            .map_or(u64::MAX, |mb| mb.saturating_mul(1024 * 1024)),
    );
    if size.is_some_and(|size| size > limit) {
        return Err(format!("the file is larger than {} MB", limit >> 20));
    }
    let response = crate::http::get(url)
        .set("User-Agent", "pkgscout/0.1 (+signature check)")
        .timeout(std::time::Duration::from_secs(600))
        .timeout_response(std::time::Duration::from_secs(60))
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    let mut reader = response.into_reader().take(limit + 1);
    let mut file = tempfile::tempfile().map_err(|error| format!("no temporary file: {error}"))?;
    let written = std::io::copy(&mut reader, &mut file)
        .map_err(|error| format!("download failed: {error}"))?;
    if written > limit {
        return Err(format!("the file is larger than {} MB", limit >> 20));
    }
    file.flush().map_err(|error| error.to_string())?;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| error.to_string())?;
    Ok(pkgscout_analysis::signature::signer_of(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| format!("https://github.com/o/r/releases/download/v1/{name}"))
            .collect()
    }

    #[test]
    fn cert_next_to_msix_is_flagged() {
        let assets = urls(&["App_1.0_x64.zip", "App_1.0_x64.msix", "App_1.0_x64.cer"]);
        let matched = urls(&["App_1.0_x64.zip"]);
        assert_eq!(detect(&assets, &matched), vec![Flag::SideloadCert]);
        let matched = urls(&["App_1.0_x64.msix"]);
        assert_eq!(detect(&assets, &matched), vec![Flag::SideloadCert]);
    }

    #[test]
    fn cert_without_msix_is_not_flagged() {
        let assets = urls(&["App_1.0.exe", "App_1.0.cer"]);
        assert!(detect(&assets, &urls(&["App_1.0.exe"])).is_empty());
        // An exe update is not risky because of an unrelated msix asset.
        let assets = urls(&["App_1.0.exe", "App_1.0.msix", "App_1.0.cer"]);
        assert!(detect(&assets, &urls(&["App_1.0.exe"])).is_empty());
    }

    #[test]
    fn msix_without_cert_is_not_flagged() {
        let assets = urls(&["App_1.0.msix"]);
        assert!(detect(&assets, &assets).is_empty());
    }

    #[test]
    fn query_strings_and_case_are_ignored() {
        let assets = vec![
            "https://example.com/App.MSIX?x=1".to_string(),
            "https://example.com/App.CER#frag".to_string(),
        ];
        assert_eq!(detect(&assets, &assets[..1]), vec![Flag::SideloadCert]);
    }

    fn rule(id: &str, action: Action) -> RiskRule {
        RiskRule {
            id: id.into(),
            flag: Flag::SideloadCert,
            action,
        }
    }

    const FLAGS: [Flag; 1] = [Flag::SideloadCert];

    #[test]
    fn rules_override_the_default_by_package() {
        let rules = vec![
            rule("Trusted.*", Action::Allow),
            rule("Never.*", Action::Skip),
        ];
        // Allowed packages are not even downloaded.
        assert!(skip_reason(&rules, "trusted.app", &FLAGS, || panic!("downloaded")).is_none());
        let reason = skip_reason(&rules, "Never.App", &FLAGS, || panic!("downloaded"));
        assert!(reason.is_some_and(|reason| reason.starts_with("risk: sideload-cert")));
        assert!(skip_reason(&[], "Any.App", &[], || panic!("downloaded")).is_none());
    }

    #[test]
    fn verify_skips_only_self_signed_or_unsigned_packages() {
        let check = |signer| skip_reason(&[], "Any.App", &FLAGS, move || Ok(signer));
        assert!(check(Signer::SelfSigned).is_some_and(|r| r.contains("self-signed")));
        assert!(check(Signer::Unsigned).is_some_and(|r| r.contains("not signed")));
        assert!(check(Signer::Issued).is_none());
        assert!(check(Signer::Unknown).is_none());
    }

    #[test]
    fn a_failed_check_skips_with_a_retry_note() {
        let reason = skip_reason(&[], "Any.App", &FLAGS, || Err("download failed".into()));
        assert!(
            reason.is_some_and(|r| r.contains("could not check") && r.contains("download failed"))
        );
    }

    #[test]
    fn rule_parses_from_toml() {
        let config = crate::config::Config::parse(
            "[[risk]]\nid = \"Foo.*\"\nflag = \"sideload-cert\"\naction = \"allow\"\n",
        )
        .unwrap();
        assert_eq!(config.risk.len(), 1);
        assert_eq!(config.risk[0].action, Action::Allow);
    }

    /// Reads a real package: `PKGSCOUT_SIGNATURE_URL=<url> cargo test -- --ignored real_package`.
    #[test]
    #[ignore = "needs network and PKGSCOUT_SIGNATURE_URL"]
    fn real_package_signature() {
        let url = std::env::var("PKGSCOUT_SIGNATURE_URL").expect("PKGSCOUT_SIGNATURE_URL");
        eprintln!("signer: {:?}", signer_of_url(&url, None));
    }
}
