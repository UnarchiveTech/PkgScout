//! Packages winget-pkgs removed for a reason, from its
//! `.github/policies/flaggedPackages.yml`.

use anyhow::{Context, Result};
use std::path::Path;

pub const POLICY_PATH: &str = ".github/policies/flaggedPackages.yml";

/// One `titleContains` condition.
#[derive(Debug)]
pub struct Condition {
    pub pattern: String,
    regex: regex::Regex,
}

/// The title rules of the policy: a rule matches when all its conditions do.
#[derive(Debug)]
pub struct Rules(pub Vec<Vec<Condition>>);

fn condition(value: &serde_yaml::Value) -> Option<Result<Condition>> {
    let inner = value.get("titleContains")?;
    let pattern = inner.get("pattern")?.as_str()?.to_string();
    let is_regex = inner.get("isRegex").and_then(|v| v.as_bool()) == Some(true);
    // `(?in)` is .NET for "ignore case, explicit captures only".
    let source = if is_regex {
        pattern.trim_start_matches("(?in)").to_string()
    } else {
        regex::escape(&pattern)
    };
    Some(
        regex::Regex::new(&format!("(?i){source}"))
            .map(|regex| Condition { pattern, regex })
            .context("flagged package pattern is not a regular expression"),
    )
}

fn collect(value: &serde_yaml::Value, rules: &mut Vec<Vec<Condition>>) -> Result<()> {
    if let Some(found) = condition(value) {
        rules.push(vec![found?]);
        return Ok(());
    }
    match value {
        serde_yaml::Value::Mapping(map) => {
            for (key, inner) in map {
                if key.as_str() == Some("and")
                    && let Some(items) = inner.as_sequence()
                {
                    let all: Result<Vec<Condition>> = items.iter().filter_map(condition).collect();
                    let all = all?;
                    if !all.is_empty() {
                        rules.push(all);
                    }
                } else {
                    collect(inner, rules)?;
                }
            }
        }
        serde_yaml::Value::Sequence(items) => {
            for item in items {
                collect(item, rules)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn parse(policy: &str) -> Result<Rules> {
    let value: serde_yaml::Value =
        serde_yaml::from_str(policy).context("flagged package policy is not YAML")?;
    let mut rules = Vec::new();
    collect(&value, &mut rules)?;
    anyhow::ensure!(!rules.is_empty(), "flagged package policy lists no titles");
    Ok(Rules(rules))
}

impl Rules {
    /// The words of the rule a pull request title falls under.
    pub fn matching(&self, title: &str) -> Option<String> {
        let rule = self
            .0
            .iter()
            .find(|rule| rule.iter().all(|c| c.regex.is_match(title)))?;
        let words: Vec<&str> = rule.iter().map(|c| c.pattern.as_str()).collect();
        Some(words.join(" + "))
    }
}

/// Why this update must not be submitted, by the policy in the winget-pkgs
/// clone. A clone without the policy passes; an unreadable policy does not.
pub fn reason(repo_root: &Path, package_id: &str, version: &str) -> Option<String> {
    let text = std::fs::read_to_string(repo_root.join(POLICY_PATH)).ok()?;
    match parse(&text) {
        Ok(rules) => rules
            .matching(&format!("New version: {package_id} version {version}"))
            .map(|words| format!("winget-pkgs flags this package ({words})")),
        Err(error) => Some(format!("cannot read the flagged package list: {error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: &str = r#"
a:
  - or:
      - titleContains:
          pattern: CheatEngine
          isRegex: False
      - and:
          - titleContains:
              pattern: Mozilla
          - titleContains:
              pattern: MaintenanceService
      - titleContains:
          pattern: "(?in)[Uμ]torrent"
          isRegex: True
      - bodyContains:
          pattern: Firefox
"#;

    #[test]
    fn title_rules_need_all_their_words() {
        let rules = parse(POLICY).unwrap();
        assert!(
            rules
                .matching("New version: a.cheatengine version 1")
                .is_some()
        );
        assert!(
            rules
                .matching("New version: BitTorrent.uTorrent version 1")
                .is_some()
        );
        assert!(
            rules
                .matching("New version: Mozilla.MaintenanceService version 1")
                .is_some()
        );
        assert!(
            rules
                .matching("New version: Mozilla.Firefox version 1")
                .is_none()
        );
        assert!(parse("a: 1").is_err());
    }
}
