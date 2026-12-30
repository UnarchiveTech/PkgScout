//! Judging a macOS installer the way Gatekeeper does: signed with a Developer
//! ID and notarized. This file holds the parts that read the output of
//! `codesign`, `spctl` and `pkgutil`; the command that runs them is in
//! `commands/macsign.rs`.

use regex::Regex;
use std::sync::LazyLock;

/// The verdict for one installer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Signed with a Developer ID and notarized.
    Pass,
    /// Signed, but Gatekeeper does not accept it.
    SignedNotNotarized,
    /// No signature, or an ad-hoc one.
    Unsigned,
    /// It could not be checked (the detail says why).
    Error,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::SignedNotNotarized => "signed-not-notarized",
            Status::Unsigned => "unsigned",
            Status::Error => "error",
        }
    }
}

/// What `codesign -dv` says about a bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature {
    pub team_id: String,
    pub adhoc: bool,
    pub developer_id: bool,
}

static ADHOC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Signature=adhoc|flags=0x[0-9a-f]+\([^)]*adhoc").unwrap());
static TEAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^TeamIdentifier=(\S+)").unwrap());
static PKG_TEAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([A-Z0-9]{10})\)").unwrap());
static PATH_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S*\.(app|pkg):?").unwrap());
static AUTHORITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Authority=(.+)$").unwrap());
static SILICON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"arm64|aarch64|apple|silicon|universal").unwrap());

/// The installer to check: an Apple Silicon `.dmg` first, then any `.dmg`,
/// then a `.pkg`. `files` is the report's `;`-separated file list.
pub fn pick_asset(files: &str) -> Option<String> {
    files
        .split(';')
        .map(str::trim)
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".dmg") || lower.ends_with(".pkg")
        })
        .min_by_key(|name| {
            let lower = name.to_ascii_lowercase();
            (
                !lower.ends_with(".dmg"),
                !SILICON.is_match(&lower),
                name.to_string(),
            )
        })
        .map(str::to_string)
}

/// Team id, ad-hoc flag and Developer ID authority from `codesign -dv`.
pub fn parse_codesign(text: &str) -> Signature {
    let team_id = TEAM
        .captures(text)
        .map(|found| found[1].to_string())
        // "TeamIdentifier=not set"
        .filter(|team| team != "not")
        .unwrap_or_default();
    Signature {
        team_id,
        adhoc: ADHOC.is_match(text),
        developer_id: text.contains("Authority=Developer ID Application"),
    }
}

fn accepted(spctl: &str) -> bool {
    spctl.contains("accepted") && !spctl.contains("rejected")
}

/// Verdict for one app bundle.
pub fn classify_app(verify_ok: bool, signature: &Signature, spctl: &str) -> Status {
    if !verify_ok || signature.adhoc || !signature.developer_id {
        Status::Unsigned
    } else if accepted(spctl) && spctl.contains("Notarized Developer ID") {
        Status::Pass
    } else {
        Status::SignedNotNotarized
    }
}

/// Verdict for an installer package, from `pkgutil --check-signature` and
/// `spctl --type install`.
pub fn classify_pkg(check_signature: &str, spctl: &str) -> Status {
    if check_signature
        .to_ascii_lowercase()
        .contains("no signature")
    {
        Status::Unsigned
    } else if check_signature.contains("trusted by the Apple notary service") && accepted(spctl) {
        Status::Pass
    } else {
        Status::SignedNotNotarized
    }
}

/// Team id from `pkgutil --check-signature` (`Developer ID Installer: X (ABCDE12345)`).
pub fn pkg_team(check_signature: &str) -> String {
    PKG_TEAM
        .captures(check_signature)
        .map(|found| found[1].to_string())
        .unwrap_or_default()
}

/// `spctl` output without the temporary path: `accepted, source=...`.
pub fn gatekeeper_verdict(spctl: &str) -> String {
    let cleaned = PATH_WORD.replace_all(spctl, "");
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(100)
        .collect()
}

/// One line saying what `codesign` and `spctl` found, whatever the verdict.
pub fn explain(
    verify_ok: bool,
    signature: &Signature,
    details: &str,
    spctl: &str,
    verify_text: &str,
) -> String {
    let verdict = gatekeeper_verdict(spctl);
    let mut parts = vec![if verify_ok {
        "signature valid".to_string()
    } else {
        "signature invalid or missing".to_string()
    }];
    if signature.adhoc {
        parts.push("ad-hoc".into());
    }
    parts.push(match AUTHORITY.captures(details) {
        Some(found) => format!("signed by {}", &found[1]),
        None => "no certificate authority".into(),
    });
    parts.push(format!(
        "Gatekeeper: {}",
        if verdict.is_empty() {
            "no answer"
        } else {
            &verdict
        }
    ));
    if !verify_ok && let Some(last) = verify_text.trim().lines().last() {
        let chars: Vec<char> = last.chars().collect();
        parts.push(chars[chars.len().saturating_sub(80)..].iter().collect());
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installer_to_check_is_picked() {
        assert_eq!(
            pick_asset("App-1.0-x64.dmg; App-1.0-arm64.dmg; App-1.0.pkg").as_deref(),
            Some("App-1.0-arm64.dmg")
        );
        assert_eq!(
            pick_asset("App-1.0.pkg; App-1.0.dmg").as_deref(),
            Some("App-1.0.dmg")
        );
        assert_eq!(pick_asset("App-1.0.pkg").as_deref(), Some("App-1.0.pkg"));
        assert_eq!(pick_asset("App.zip; "), None);
        assert_eq!(pick_asset(""), None);
    }

    #[test]
    fn codesign_output_is_read() {
        let signed = "Authority=Developer ID Application: Wizards of OBS LLC (2MMRE5MTB8)\nTeamIdentifier=2MMRE5MTB8\n";
        let found = parse_codesign(signed);
        assert_eq!(found.team_id, "2MMRE5MTB8");
        assert!(found.developer_id && !found.adhoc);
        let adhoc = parse_codesign(
            "CodeDirectory flags=0x2(adhoc)\nSignature=adhoc\nTeamIdentifier=not set\n",
        );
        assert!(adhoc.adhoc && !adhoc.developer_id);
        assert_eq!(adhoc.team_id, "");
    }

    #[test]
    fn apps_are_judged_like_gatekeeper() {
        let good = Signature {
            team_id: "ABCDE12345".into(),
            adhoc: false,
            developer_id: true,
        };
        let notarized = "App.app: accepted\nsource=Notarized Developer ID";
        assert_eq!(classify_app(true, &good, notarized), Status::Pass);
        assert_eq!(
            classify_app(true, &good, "App.app: accepted\nsource=Developer ID"),
            Status::SignedNotNotarized
        );
        assert_eq!(
            classify_app(true, &good, "App.app: rejected"),
            Status::SignedNotNotarized
        );
        assert_eq!(classify_app(false, &good, notarized), Status::Unsigned);
        assert_eq!(
            classify_app(true, &Signature::default(), notarized),
            Status::Unsigned
        );
    }

    #[test]
    fn packages_are_judged_like_gatekeeper() {
        let notarized = "Status: signed by a developer certificate issued by Apple (trusted by the Apple notary service)\n  1. Developer ID Installer: Acme (ABCDE12345)";
        assert_eq!(classify_pkg(notarized, "x.pkg: accepted"), Status::Pass);
        assert_eq!(pkg_team(notarized), "ABCDE12345");
        assert_eq!(
            classify_pkg("Status: signed Developer ID", "x.pkg: accepted"),
            Status::SignedNotNotarized
        );
        assert_eq!(
            classify_pkg("Status: no signature", "x.pkg: rejected"),
            Status::Unsigned
        );
    }

    #[test]
    fn the_explanation_hides_temporary_paths() {
        assert_eq!(
            gatekeeper_verdict("/tmp/x/App.app: rejected\nsource=no usable signature"),
            "rejected source=no usable signature"
        );
        assert_eq!(gatekeeper_verdict(""), "");
        let line = explain(
            false,
            &Signature::default(),
            "",
            "/tmp/App.app: rejected",
            "App.app: code object is not signed at all",
        );
        assert!(line.starts_with(
            "signature invalid or missing; no certificate authority; Gatekeeper: rejected"
        ));
        assert!(line.ends_with("code object is not signed at all"));
    }
}
