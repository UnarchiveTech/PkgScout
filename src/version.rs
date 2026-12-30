//! WinGet's documented version ordering.
//!
//! Mirrors `winget-pkgs/doc/Authoring.md` ("Version Sorting in WinGet") and the
//! Python implementation in `src/utils/version_compare.py`: trim a non-digit
//! preamble, split on `.`, split each section into an integer and a string, and
//! compare integers first, then strings where an *empty* string wins
//! (`1.2.34` > `1.2.34-beta`).
//!
//! Integers are compared as arbitrary-precision decimals (sign, stripped
//! leading zeros, length, lexicographic) because version components routinely
//! exceed 64 bits (date+commit codes).

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    integer: String,
    string: String,
}

fn strip_preamble(text: &str) -> &str {
    let text = text.trim();
    if text.is_empty() {
        return text;
    }
    let first_dot = text.find('.').unwrap_or(text.len());
    if !text[..first_dot].chars().any(|c| c.is_ascii_digit()) {
        return text;
    }
    match text.find(|c: char| c.is_ascii_digit()) {
        Some(index) => &text[index..],
        None => text,
    }
}

fn normalize_integer(digits: &str) -> String {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn make_part(section: &str) -> Part {
    let text = section.trim();
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    if end == 0 {
        Part {
            integer: "0".to_string(),
            string: text.to_string(),
        }
    } else {
        Part {
            integer: normalize_integer(&text[..end]),
            string: text[end..].to_string(),
        }
    }
}

fn compare_integer(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

/// WinGet's comparison of two suffixes: case-insensitive, as plain text.
fn compare_suffix_text(left: &str, right: &str) -> Ordering {
    left.bytes()
        .map(|b| b.to_ascii_lowercase())
        .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
}

/// A run of digits or a run of other characters in a suffix.
enum Chunk<'a> {
    Number(&'a str),
    Text(&'a str),
}

fn chunks(text: &str) -> impl Iterator<Item = Chunk<'_>> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let digits = first.is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digits)
            .unwrap_or(rest.len());
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some(if digits {
            Chunk::Number(head)
        } else {
            Chunk::Text(head)
        })
    })
}

/// Suffix comparison that reads digit runs as numbers, so `b9` < `b12`.
/// Text runs compare as WinGet does (case-insensitive, lexicographic).
fn compare_suffix_natural(left: &str, right: &str) -> Ordering {
    let mut left = chunks(left);
    let mut right = chunks(right);
    loop {
        let ordering = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(Chunk::Number(a)), Some(Chunk::Number(b))) => {
                compare_integer(&normalize_integer(a), &normalize_integer(b))
            }
            (Some(Chunk::Text(a)), Some(Chunk::Text(b))) => compare_suffix_text(a, b),
            // Digits sort before letters, as they do byte by byte.
            (Some(Chunk::Number(_)), Some(Chunk::Text(_))) => Ordering::Less,
            (Some(Chunk::Text(_)), Some(Chunk::Number(_))) => Ordering::Greater,
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
}

fn compare_parts(left: &Part, right: &Part, suffix: fn(&str, &str) -> Ordering) -> Ordering {
    let integer = compare_integer(&left.integer, &right.integer);
    if integer != Ordering::Equal {
        return integer;
    }
    match (left.string.is_empty(), right.string.is_empty()) {
        (true, true) => Ordering::Equal,
        // An empty string component outranks a suffixed one.
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => suffix(&left.string, &right.string),
    }
}

/// WinGet's ordering. Use it to compare with what winget-pkgs holds: WinGet
/// itself sorts a suffix as text, so `1.0.3b9` ranks above `1.0.3b12`.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    compare_with(left, right, compare_suffix_text)
}

/// Like [`compare_versions`], but digit runs inside a suffix compare as
/// numbers (`1.0.3b9` < `1.0.3b12`). Use it to decide which of several
/// upstream releases is the newest.
pub fn compare_versions_natural(left: &str, right: &str) -> Ordering {
    compare_with(left, right, compare_suffix_natural)
}

fn compare_with(left: &str, right: &str, suffix: fn(&str, &str) -> Ordering) -> Ordering {
    let left_parts: Vec<Part> = strip_preamble(left).split('.').map(make_part).collect();
    let right_parts: Vec<Part> = strip_preamble(right).split('.').map(make_part).collect();

    let zero = Part {
        integer: "0".to_string(),
        string: String::new(),
    };
    for index in 0..left_parts.len().max(right_parts.len()) {
        let left_part = left_parts.get(index).unwrap_or(&zero);
        let right_part = right_parts.get(index).unwrap_or(&zero);
        let ordering = compare_parts(left_part, right_part, suffix);
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

pub fn is_newer(upstream: &str, current: &str) -> bool {
    !upstream.is_empty() && compare_versions(upstream, current) == Ordering::Greater
}

/// The newest of several upstream versions. Digits inside a suffix count as
/// numbers, so `v1.0.3b14` beats `v1.0.3b9` (WinGet's own ordering would not).
pub fn max_version<'a, I>(versions: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut best: Option<String> = None;
    for version in versions {
        if version.is_empty() {
            continue;
        }
        match &best {
            Some(current) if compare_versions_natural(version, current) != Ordering::Greater => {}
            _ => best = Some(version.to_string()),
        }
    }
    best
}

/// The pre-release channel a version names: `1.0.0-beta01` gives `beta`.
fn channel(version: &str) -> Option<&'static str> {
    const CHANNELS: [&str; 10] = [
        "alpha", "beta", "rc", "preview", "pre", "nightly", "canary", "dev", "insiders", "unstable",
    ];
    version
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphabetic())
        .find_map(|word| CHANNELS.into_iter().find(|channel| *channel == word))
}

/// Why `new` is on another pre-release channel than the package has used: another one than
/// `previous` names, or a beta or release candidate for an `.Alpha` package (and the reverse).
/// A stable version is left to the version style check.
pub fn channel_change(package_id: &str, previous: &str, new: &str) -> Option<String> {
    let now = channel(new)?;
    if channel(previous) != Some(now) {
        return Some(format!(
            "release channel changed: the previous version is {previous}, the new one {new}"
        ));
    }
    let named = package_id.rsplit('.').next()?.to_ascii_lowercase();
    (matches!(named.as_str(), "alpha" | "beta")
        && matches!(now, "alpha" | "beta" | "rc")
        && named != now)
        .then(|| format!("release channel differs: {new} is offered to {package_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmp(left: &str, right: &str) -> i32 {
        match compare_versions(left, right) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }

    #[test]
    fn matches_documented_examples() {
        // Examples from winget-pkgs/doc/Authoring.md
        assert_eq!(cmp("1.2.0", "1.2"), 0);
        assert_eq!(cmp("1.2", "1.2-rc"), 1);
        assert_eq!(cmp("1.2.3", "1.2.4-rc"), -1);
        assert_eq!(cmp("v1.2", "1.1"), 1);
        assert_eq!(cmp("1.2.3a", "1.2.3b"), -1);
        assert_eq!(cmp("1.2.34", "1.2.34-beta"), 1);
        assert_eq!(cmp("version 12", "12"), 0);
        assert_eq!(cmp("v1.0.1", "1.0.1"), 0);
        assert_eq!(cmp("2024Mar15", "2024Mar14"), 1);
        assert_eq!(cmp("1.0", "1.0.0"), 0);
    }

    #[test]
    fn is_antisymmetric() {
        let cases = [
            ("1.2.0", "1.2"),
            ("1.2", "1.2-rc"),
            ("1.2.3", "1.2.4-rc"),
            ("v1.2", "1.1"),
            ("8.2.3", "8.4.3"),
            ("v665", "v697"),
            ("34", "34-beta"),
        ];
        for (left, right) in cases {
            assert_eq!(cmp(left, right), -cmp(right, left), "{left} vs {right}");
        }
    }

    #[test]
    fn handles_huge_components() {
        assert_eq!(cmp("20240101123045000000", "20240101123045000001"), -1);
        assert_eq!(cmp("1.0000000000000000000000001", "1.2"), -1);
    }

    #[test]
    fn max_picks_numerically_largest() {
        assert_eq!(
            max_version(["v1.2.0", "v1.10.0", "v1.9.9"]).as_deref(),
            Some("v1.10.0")
        );
        assert_eq!(max_version(Vec::<&str>::new()), None);
    }

    #[test]
    fn winget_ranks_a_text_suffix_as_text() {
        // WinGet's own rule: `b9` is above `b12` because '9' > '1'.
        assert_eq!(cmp("1.0.3b9", "1.0.3b12"), 1);
        assert_eq!(cmp("1.0.3b4", "1.0.3b14"), 1);
        assert!(is_newer("1.0.3b9", "1.0.3b12"));
        // So an upstream b14 is not "newer" than a b4 already in winget-pkgs.
        assert!(!is_newer("1.0.3b14", "1.0.3b4"));
    }

    fn natural(left: &str, right: &str) -> i32 {
        match compare_versions_natural(left, right) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }

    #[test]
    fn natural_order_reads_digits_in_a_suffix_as_numbers() {
        assert_eq!(natural("1.0.3b9", "1.0.3b12"), -1);
        assert_eq!(natural("1.0.3b12", "1.0.3b14"), -1);
        assert_eq!(natural("1.0.3b14", "1.0.3b9"), 1);
        assert_eq!(natural("1.0.3B9", "1.0.3b12"), -1);
        assert_eq!(natural("2.0rc2", "2.0rc10"), -1);
        assert_eq!(natural("1.0.3b09", "1.0.3b9"), 0);
        assert_eq!(natural("1.0.3b9", "1.0.3b9"), 0);
    }

    #[test]
    fn natural_order_keeps_winget_rules_elsewhere() {
        // Every documented example gives the same answer in both orderings.
        let cases = [
            ("1.2.0", "1.2"),
            ("1.2", "1.2-rc"),
            ("1.2.3", "1.2.4-rc"),
            ("v1.2", "1.1"),
            ("1.2.3a", "1.2.3b"),
            ("1.2.34", "1.2.34-beta"),
            ("2024Mar15", "2024Mar14"),
            ("1.0.3b4", "1.0.3"),
            ("1.0.3-beta", "1.0.3-rc"),
            ("1.0.3b", "1.0.3b1"),
        ];
        for (left, right) in cases {
            assert_eq!(natural(left, right), cmp(left, right), "{left} vs {right}");
            assert_eq!(
                natural(left, right),
                -natural(right, left),
                "{left} vs {right}"
            );
        }
    }

    #[test]
    fn max_picks_the_newest_beta() {
        assert_eq!(
            max_version(["v1.0.3b9", "v1.0.3b14", "v1.0.3b12", "v1.0.3b13"]).as_deref(),
            Some("v1.0.3b14")
        );
        // A stable release still beats its own pre-releases.
        assert_eq!(
            max_version(["v1.0.3b14", "v1.0.3", "v1.0.3b9"]).as_deref(),
            Some("v1.0.3")
        );
    }

    #[test]
    fn is_newer_rejects_equal_and_lower() {
        assert!(!is_newer("1.2.3", "1.2.3"));
        assert!(!is_newer("1.2.2", "1.2.3"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(!is_newer("", "1.0.0"));
    }

    #[test]
    fn newer_handles_prereleases() {
        assert!(is_newer("1.2.3", "1.2.3-beta"));
        assert!(!is_newer("1.2.3-beta", "1.2.3"));
        assert!(is_newer("8.4.3", "8.2.3"));
        assert!(!is_newer("8.2.3", "8.4.3"));
        assert!(!is_newer("", "8.2.3"));
    }

    #[test]
    fn a_change_of_channel_is_noticed() {
        let blink = "prayag17.Blink.Alpha";
        assert!(channel_change(blink, "1.0.0-alpha04", "1.0.0-beta01").is_some());
        assert!(channel_change(blink, "1.0.0-beta01", "1.0.0-beta02").is_some());
        assert!(channel_change(blink, "1.0.0-alpha03", "1.0.0-alpha04").is_none());
        assert!(channel_change("A.B", "1.0.0-beta.1", "1.0.0-rc.1").is_some());
        assert!(channel_change("A.B", "1.2.0", "1.3.0").is_none());
        assert!(channel_change("A.B.Preview", "2.0-rc.1", "2.0-rc.2").is_none());
    }
}
