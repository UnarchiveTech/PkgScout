//! Settings of the current installer manifest that the generated one lost,
//! such as dependencies or silent switches. They are copied over only when the
//! installers are otherwise of the same shape, so each new installer has a
//! current counterpart to take them from. Anything unclear is left alone, and
//! the shape check then holds the update.

use serde_yaml::{Mapping, Value};
use std::path::Path;

/// Settings that stay true from one version to the next. File paths inside an
/// archive are not among them: they often change with the version.
const CARRIED: [&str; 22] = [
    "ArchiveBinariesDependOnPath",
    "Capabilities",
    "Commands",
    "Dependencies",
    "DisplayInstallWarnings",
    "ElevationRequirement",
    "ExpectedReturnCodes",
    "FileExtensions",
    "InstallLocationRequired",
    "InstallModes",
    "InstallerAbortsTerminal",
    "InstallerSuccessCodes",
    "InstallerSwitches",
    "MinimumOSVersion",
    "Platform",
    "Protocols",
    "RepairBehavior",
    "RestrictedCapabilities",
    "UnsupportedArguments",
    "UnsupportedOSArchitectures",
    "UpgradeBehavior",
    "RequireExplicitUpgrade",
];

/// An installer's own value, or the one stated for all at the top.
fn effective<'a>(top: &'a Mapping, entry: &'a Mapping, key: &str) -> Option<&'a Value> {
    entry.get(key).or_else(|| top.get(key))
}

/// What tells installers of one manifest apart.
fn identity(top: &Mapping, entry: &Mapping) -> [String; 3] {
    ["Architecture", "InstallerType", "Scope"].map(|key| {
        let value = effective(top, entry, key)
            .and_then(Value::as_str)
            .unwrap_or_default();
        match value {
            "wix" => "msi".to_string(),
            "appx" => "msix".to_string(),
            other => other.to_string(),
        }
    })
}

fn entries(manifest: &Mapping) -> Option<Vec<Mapping>> {
    manifest
        .get("Installers")?
        .as_sequence()?
        .iter()
        .map(|entry| entry.as_mapping().cloned())
        .collect()
}

/// `current` added to `new`: a missing value, or the missing keys of a
/// mapping such as `InstallerSwitches`. `None` when nothing is missing.
fn merged(current: &Value, new: Option<&Value>) -> Option<Value> {
    let Some(new) = new else {
        return Some(current.clone());
    };
    let (current, mut out) = (current.as_mapping()?, new.as_mapping()?.clone());
    let mut added = false;
    for (key, value) in current {
        let Some(existing) = out.get_mut(key) else {
            out.insert(key.clone(), value.clone());
            added = true;
            continue;
        };
        added |= add_missing_items(value, existing);
    }
    added.then_some(Value::Mapping(out))
}

/// Adds the entries of a list such as `PackageDependencies` that `new` lost.
/// An update can keep the list stated for all installers and drop the longer
/// one an installer had of its own. Reports whether anything was added.
fn add_missing_items(current: &Value, new: &mut Value) -> bool {
    let (Some(current), Some(new)) = (current.as_sequence(), new.as_sequence_mut()) else {
        return false;
    };
    let name = |item: &Value| item.get("PackageIdentifier").unwrap_or(item).clone();
    let before = new.len();
    for item in current {
        if !new.iter().any(|other| name(other) == name(item)) {
            new.push(item.clone());
        }
    }
    new.len() > before
}

/// The `new` installer manifest with the lost settings of `current`, and the
/// names of the settings copied. `None` when there is nothing to copy or no
/// safe way to do it.
fn carry(current: &str, new: &str) -> Option<(String, Vec<&'static str>)> {
    let shape = |text| {
        crate::manifest::parse(text)
            .ok()
            .map(|list| crate::shape::shape_of(&list))
    };
    if !crate::shape::changes(&shape(current)?, &shape(new)?).is_empty() {
        return None;
    }
    let old: Mapping = serde_yaml::from_str(current).ok()?;
    let mut top: Mapping = serde_yaml::from_str(new).ok()?;
    let old_version = old.get("PackageVersion").and_then(Value::as_str)?;
    let old_entries = entries(&old)?;
    let mut new_entries = entries(&top)?;

    let mut copied = Vec::new();
    for key in CARRIED {
        let mut additions = Vec::new();
        for entry in &new_entries {
            let wanted = identity(&top, entry);
            let mut found = old_entries
                .iter()
                .filter(|other| identity(&old, other) == wanted)
                .map(|other| effective(&old, other, key));
            // No counterpart, or counterparts that disagree: not safe.
            let first = found.next()?;
            if found.any(|other| other != first) {
                return None;
            }
            additions.push(first.and_then(|value| merged(value, effective(&top, entry, key))));
        }
        // A value that names the old version would be wrong for the new one.
        let names_old_version = additions
            .iter()
            .flatten()
            .any(|value| serde_yaml::to_string(value).is_ok_and(|text| text.contains(old_version)));
        if names_old_version || additions.iter().all(Option::is_none) {
            continue;
        }
        let same_for_all = additions.windows(2).all(|pair| pair[0] == pair[1])
            && !new_entries.iter().any(|entry| entry.contains_key(key));
        if same_for_all {
            let value = additions.swap_remove(0)?;
            // `Installers` and what follows it stay at the end.
            let mut ordered = Mapping::new();
            let mut pending = Some(value);
            for (name, existing) in std::mem::take(&mut top) {
                if name.as_str() == Some(key) {
                    ordered.insert(name, pending.take()?);
                    continue;
                }
                if name.as_str() == Some("Installers")
                    && let Some(value) = pending.take()
                {
                    ordered.insert(Value::from(key), value);
                }
                ordered.insert(name, existing);
            }
            top = ordered;
        } else {
            for (entry, value) in new_entries.iter_mut().zip(additions) {
                if let Some(value) = value {
                    entry.insert(Value::from(key), value);
                }
            }
            top.insert(
                Value::from("Installers"),
                Value::Sequence(new_entries.iter().cloned().map(Value::Mapping).collect()),
            );
        }
        copied.push(key);
    }
    if copied.is_empty() {
        return None;
    }
    // The comment lines at the top name the tool and the schema.
    let header: String = new
        .split_inclusive('\n')
        .take_while(|line| line.starts_with('#') || line.trim().is_empty())
        .collect();
    Some((header + &serde_yaml::to_string(&top).ok()?, copied))
}

/// Carry the lost settings into the manifests about to be submitted and into
/// the written copy the checks read. Returns a note naming what was copied.
pub fn carry_settings(
    changes: &mut crate::engine::github::utils::pull_request::Changes,
    written: &Path,
    current: &Path,
) -> Option<String> {
    let current = std::fs::read_to_string(current).ok()?;
    let change = changes
        .iter_mut()
        .find(|change| change.path().ends_with(".installer.yaml"))?;
    let (manifest, copied) = carry(&current, change.manifest())?;
    change.set_manifest(&manifest);
    std::fs::write(written, change.manifest()).ok()?;
    Some(format!(
        "settings kept from the current manifest: {}",
        copied.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: &str = "PackageIdentifier: A.B
PackageVersion: 1.0.0
InstallerType: inno
Dependencies:
  PackageDependencies:
  - PackageIdentifier: Git.Git
Installers:
- Architecture: x64
  InstallerSwitches:
    Custom: /x64
  InstallerUrl: https://e.com/1.0.0/x64.exe
  InstallerSha256: AA
- Architecture: x86
  InstallerSwitches:
    Custom: /x86
  InstallerUrl: https://e.com/1.0.0/x86.exe
  InstallerSha256: BB
ManifestType: installer
ManifestVersion: 1.10.0
";

    const NEW: &str = "# Created with a tool\r
\r
PackageIdentifier: A.B\r
PackageVersion: 2.0.0\r
InstallerType: inno\r
Installers:\r
- Architecture: x86\r
  InstallerUrl: https://e.com/2.0.0/x86.exe\r
  InstallerSha256: CC\r
- Architecture: x64\r
  InstallerSwitches:\r
    Silent: /S\r
  InstallerUrl: https://e.com/2.0.0/x64.exe\r
  InstallerSha256: DD\r
ManifestType: installer\r
ManifestVersion: 1.10.0\r
";

    #[test]
    fn lost_settings_go_to_the_matching_installer() {
        let (out, copied) = carry(CURRENT, NEW).unwrap();
        assert_eq!(copied, ["Dependencies", "InstallerSwitches"]);
        assert!(out.starts_with("# Created with a tool"));
        assert!(crate::shape::lost_fields(CURRENT, &out).is_empty());
        let top: Mapping = serde_yaml::from_str(&out).unwrap();
        assert!(top.contains_key("Dependencies"));
        let new = entries(&top).unwrap();
        let switches = |index: usize| serde_yaml::to_string(&new[index]["InstallerSwitches"]);
        assert_eq!(switches(0).unwrap(), "Custom: /x86\n");
        assert_eq!(switches(1).unwrap(), "Silent: /S\nCustom: /x64\n");
    }

    #[test]
    fn a_shorter_shared_list_does_not_replace_an_installers_own() {
        let current = "PackageIdentifier: A.B
PackageVersion: 1.0.0
InstallerType: wix
Dependencies:
  PackageDependencies:
  - PackageIdentifier: Git.Git
Installers:
- Architecture: x64
  Dependencies:
    PackageDependencies:
    - PackageIdentifier: Git.Git
    - PackageIdentifier: Microsoft.VCRedist.2015+.x64
  InstallerUrl: https://e.com/1.0.0/x64.msi
  InstallerSha256: AA
- Architecture: arm64
  Dependencies:
    PackageDependencies:
    - PackageIdentifier: Git.Git
    - PackageIdentifier: Microsoft.VCRedist.2015+.arm64
  InstallerUrl: https://e.com/1.0.0/arm64.msi
  InstallerSha256: BB
ManifestType: installer
ManifestVersion: 1.10.0
";
        let new = "PackageIdentifier: A.B
PackageVersion: 2.0.0
InstallerType: wix
Dependencies:
  PackageDependencies:
  - PackageIdentifier: Git.Git
Installers:
- Architecture: x64
  InstallerUrl: https://e.com/2.0.0/x64.msi
  InstallerSha256: CC
- Architecture: arm64
  InstallerUrl: https://e.com/2.0.0/arm64.msi
  InstallerSha256: DD
ManifestType: installer
ManifestVersion: 1.10.0
";
        let (out, copied) = carry(current, new).unwrap();
        assert_eq!(copied, ["Dependencies"]);
        let top: Mapping = serde_yaml::from_str(&out).unwrap();
        for (entry, arch) in entries(&top).unwrap().iter().zip(["x64", "arm64"]) {
            let own = serde_yaml::to_string(&entry["Dependencies"]).unwrap();
            assert!(own.contains("Git.Git"), "{own}");
            assert!(
                own.contains(&format!("Microsoft.VCRedist.2015+.{arch}")),
                "{own}"
            );
        }
    }

    #[test]
    fn another_shape_or_an_old_version_in_a_value_is_left_alone() {
        let other_type = NEW.replace("InstallerType: inno", "InstallerType: nullsoft");
        assert_eq!(carry(CURRENT, &other_type), None);
        let versioned = "PackageIdentifier: A.B
PackageVersion: 1.0.0
InstallerType: inno
Commands:
- tool-1.0.0
Installers:
- Architecture: x64
  InstallerUrl: https://e.com/1
  InstallerSha256: AA
ManifestType: installer
ManifestVersion: 1.10.0
";
        let new = versioned
            .replace("Commands:\n- tool-1.0.0\n", "")
            .replace("PackageVersion: 1.0.0", "PackageVersion: 2.0.0");
        assert_eq!(carry(versioned, &new), None);
    }
}
