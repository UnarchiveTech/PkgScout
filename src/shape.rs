//! Installer shape: the architectures, installer types and scopes a
//! manifest offers.
//!
//! An update should change versions, URLs and hashes, not what kind of
//! installers the package has. When the newly generated manifest
//! has another installer type (Inno -> NSIS, MSI -> EXE), loses or gains an
//! architecture, or switches scope (user -> machine), the update needs a
//! person to look at it: `apply` holds it for review instead of submitting.
//! The same goes for a setting of the current manifest (an upgrade behavior, a
//! portable command alias, ...) that the new manifest no longer has.

use crate::manifest::Installer;
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The three sets compared between the current and the new manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shape {
    pub architectures: BTreeSet<String>,
    /// Installer type, with the nested type for archives: `zip/portable`.
    pub types: BTreeSet<String>,
    /// Scopes the manifest states; entries without a scope add nothing.
    pub scopes: BTreeSet<String>,
}

/// Types that are the same installer to a user: WiX builds MSI files and
/// AppX is the older name of MSIX.
fn same_kind(installer_type: &str) -> &str {
    match installer_type {
        "wix" => "msi",
        "appx" => "msix",
        other => other,
    }
}

pub fn shape_of(installers: &[Installer]) -> Shape {
    let mut shape = Shape::default();
    for installer in installers {
        if let Some(architecture) = &installer.architecture {
            shape.architectures.insert(architecture.clone());
        }
        if let Some(installer_type) = &installer.installer_type {
            let kind = same_kind(installer_type).to_string();
            let kind = match &installer.nested_installer_type {
                Some(nested) => format!("{kind}/{}", same_kind(nested)),
                None => kind,
            };
            shape.types.insert(kind);
        }
        if let Some(scope) = &installer.scope {
            shape.scopes.insert(scope.clone());
        }
    }
    shape
}

fn list(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "none".to_string()
    } else {
        set.iter().cloned().collect::<Vec<_>>().join(",")
    }
}

/// What changed from `current` to `new`, one phrase per changed set. Empty
/// when the shape is the same. A set the current manifest leaves empty (no
/// scope stated, say) is not compared: the engine only adds what it detects.
pub fn changes(current: &Shape, new: &Shape) -> Vec<String> {
    let mut found = Vec::new();
    for (name, old, now) in [
        ("installer type", &current.types, &new.types),
        ("architecture", &current.architectures, &new.architectures),
        ("scope", &current.scopes, &new.scopes),
    ] {
        if !old.is_empty() && old != now {
            found.push(format!("{name} {} -> {}", list(old), list(now)));
        }
    }
    found
}

/// Keys that are expected to change or disappear with a new version.
const VOLATILE_KEYS: &[&str] = &[
    "PackageVersion",
    "InstallerUrl",
    "InstallerSha256",
    "SignatureSha256",
    "ReleaseDate",
    "ProductCode",
    "AppsAndFeaturesEntries",
    "InstallationMetadata",
    "PackageFamilyName",
    "ManifestVersion",
    "ManifestType",
];

/// The names of the settings a manifest states, wherever they are stated (at the top or in an
/// installer entry): `UpgradeBehavior`, `NestedInstallerFiles.PortableCommandAlias`, ... Keys
/// that change with every version are left out.
pub fn field_names(text: &str) -> Result<BTreeSet<String>, String> {
    let value: serde_yaml::Value = serde_yaml::from_str(text).map_err(|error| error.to_string())?;
    let mut names = BTreeSet::new();
    collect_names(&value, &mut names);
    Ok(names)
}

fn collect_names(value: &serde_yaml::Value, names: &mut BTreeSet<String>) {
    let Some(map) = value.as_mapping() else {
        return;
    };
    for (key, inner) in map {
        let Some(key) = key.as_str() else {
            continue;
        };
        if key == "Installers" {
            for entry in inner.as_sequence().into_iter().flatten() {
                collect_names(entry, names);
            }
            continue;
        }
        if VOLATILE_KEYS.contains(&key) {
            continue;
        }
        names.insert(key.to_string());
        let nested: Vec<&serde_yaml::Value> = match inner {
            serde_yaml::Value::Mapping(_) => vec![inner],
            serde_yaml::Value::Sequence(items) => items.iter().collect(),
            _ => Vec::new(),
        };
        for item in nested {
            for sub in item
                .as_mapping()
                .into_iter()
                .flatten()
                .filter_map(|(k, _)| k.as_str())
            {
                names.insert(format!("{key}.{sub}"));
            }
        }
    }
}

/// The first `x.y.z` number in `name`.
fn triple(name: &str) -> Option<[u64; 3]> {
    name.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find_map(|token| {
            let mut parts = token.split('.').filter(|part| !part.is_empty());
            let numbers = [parts.next()?, parts.next()?, parts.next()?];
            let mut out = [0; 3];
            for (slot, number) in out.iter_mut().zip(numbers) {
                *slot = number.parse().ok()?;
            }
            Some(out)
        })
}

/// A file named for an older release of the same major version, such as `App_v6.6.1.exe`
/// attached to the 6.7.0 release.
fn stale_file_version(manifest: &str) -> Option<String> {
    let value: serde_yaml::Value = serde_yaml::from_str(manifest).ok()?;
    let version = value.get("PackageVersion")?.as_str()?;
    let wanted = triple(version)?;
    value
        .get("Installers")?
        .as_sequence()?
        .iter()
        .filter_map(|entry| entry.get("InstallerUrl")?.as_str()?.rsplit('/').next())
        .find(|name| {
            !name.contains(version)
                && triple(name).is_some_and(|found| found[0] == wanted[0] && found < wanted)
        })
        .map(|name| format!("the file {name} is named for an older version than {version}"))
}

/// Settings the current manifest has and the new one lacks.
pub fn lost_fields(current: &str, new: &str) -> Vec<String> {
    let (Ok(old), Ok(now)) = (field_names(current), field_names(new)) else {
        return Vec::new();
    };
    old.difference(&now).cloned().collect()
}

/// The newest version folder of a package in a winget-pkgs clone, and its
/// installer manifest. Versions are compared the way WinGet orders them.
pub fn newest_installer_manifest(repo_root: &Path, package_id: &str) -> Option<PathBuf> {
    let first = package_id.chars().next()?.to_ascii_lowercase();
    let mut folder = repo_root.join("manifests").join(first.to_string());
    for part in package_id.split('.') {
        folder.push(part);
    }
    let file_name = format!("{package_id}.installer.yaml");
    let mut best: Option<(String, PathBuf)> = None;
    for entry in std::fs::read_dir(&folder).ok()?.flatten() {
        let path = entry.path().join(&file_name);
        if !path.is_file() {
            // Not a version folder: a sub-package such as Foo.Bar.Beta.
            continue;
        }
        let version = entry.file_name().to_string_lossy().to_string();
        let newer = best.as_ref().is_none_or(|(current, _)| {
            crate::version::compare_versions(&version, current) == std::cmp::Ordering::Greater
        });
        if newer {
            best = Some((version, path));
        }
    }
    best.map(|(_, path)| path)
}

/// The `InstallerSha256` values of an installer manifest, lower case.
pub fn installer_hashes(manifest: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(manifest)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (key, value) = line.trim_start_matches(['-', ' ']).split_once(':')?;
            (key.trim() == "InstallerSha256")
                .then(|| value.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
        })
        .filter(|hash| !hash.is_empty())
        .collect()
}

/// Which packages list each installer hash, for one winget-pkgs clone.
type HashOwners = HashMap<String, Vec<(String, String)>>;

/// Read once per clone and kept: every installer manifest of winget-pkgs.
fn hash_owners(repo_root: &Path) -> Arc<HashOwners> {
    static CACHE: Mutex<Option<(PathBuf, Arc<HashOwners>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((root, owners)) = cache.as_ref()
        && root == repo_root
    {
        return owners.clone();
    }
    let found: Vec<(String, String, String)> =
        crate::filelist::list_files(&repo_root.join("manifests"), "same-file")
            .into_par_iter()
            .flat_map_iter(|(id, version, path)| {
                installer_hashes(&path)
                    .into_iter()
                    .map(move |hash| (hash, id.clone(), version.clone()))
            })
            .collect();
    let mut owners = HashOwners::new();
    for (hash, id, version) in found {
        owners.entry(hash).or_default().push((id, version));
    }
    let owners = Arc::new(owners);
    *cache = Some((repo_root.to_path_buf(), owners.clone()));
    owners
}

/// Another package, under any publisher, that already lists one of `hashes`
/// in any of its versions. Returns `package version`. WinGet flags such a
/// pull request as a possible duplicate, because two packages then offer the
/// same file.
pub fn other_package_with_hash(
    repo_root: &Path,
    package_id: &str,
    hashes: &BTreeSet<String>,
) -> Option<String> {
    if hashes.is_empty() {
        return None;
    }
    let owners = hash_owners(repo_root);
    hashes
        .iter()
        .filter_map(|hash| owners.get(hash))
        .flatten()
        .filter(|(id, _)| !id.eq_ignore_ascii_case(package_id))
        .min()
        .map(|(id, version)| format!("{id} {version}"))
}

/// The generated installer manifest somewhere below `dir`.
pub fn find_installer_manifest(dir: &Path) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let file_type = entry.file_type().ok()?;
        let path = entry.path();
        if file_type.is_dir() {
            if let Some(found) = find_installer_manifest(&path) {
                return Some(found);
            }
        } else if file_type.is_file()
            && path
                .file_name()
                .map(|name| {
                    name.to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".installer.yaml")
                })
                .unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

/// Compare the generated manifest with the current one. `Ok(None)`:
/// same shape; `Ok(Some(why))`: hold for review; `Err`: could not compare.
pub fn check(current_manifest: &Path, generated_manifest: &Path) -> Result<Option<String>, String> {
    let read = |path: &Path| -> Result<Vec<Installer>, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        crate::manifest::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
    };
    let current = shape_of(&read(current_manifest)?);
    let new = shape_of(&read(generated_manifest)?);
    let mut found = changes(&current, &new);
    if let (Ok(old_text), Ok(new_text)) = (
        std::fs::read_to_string(current_manifest),
        std::fs::read_to_string(generated_manifest),
    ) {
        let lost = lost_fields(&old_text, &new_text);
        if !lost.is_empty() {
            found.push(format!(
                "settings of the current manifest are missing: {}",
                lost.join(", ")
            ));
        }
        if let Some(note) = stale_file_version(&new_text) {
            found.push(note);
        }
        if let Some(note) = dotnet_runtime_note(current_manifest, &new_text) {
            found.push(note);
        }
    }
    Ok((!found.is_empty()).then(|| format!("review: {}", found.join("; "))))
}

/// The first number in a version: `2.9.7.1` gives 2.
fn major_of(version: &str) -> Option<u64> {
    let digits: String = version
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// A .NET runtime listed in the dependencies of a manifest, such as
/// `Microsoft.DotNet.DesktopRuntime.8`.
fn dotnet_dependency(manifest_text: &str) -> Option<String> {
    manifest_text.lines().find_map(|line| {
        let id = line.trim().strip_prefix("- PackageIdentifier:")?.trim();
        id.to_ascii_lowercase()
            .starts_with("microsoft.dotnet.")
            .then(|| id.trim_matches(['"', '\'']).to_string())
    })
}

/// A new major version of a program that depends on a .NET runtime: the new
/// release may need another runtime, and the dependency copied from the
/// current manifest then names the wrong one. The installer asks for the
/// missing runtime and winget's installation test fails. Nothing in an
/// installer says which runtime it needs, so a person has to look.
fn dotnet_runtime_note(current_manifest: &Path, new_text: &str) -> Option<String> {
    let dependency = dotnet_dependency(new_text)?;
    let current_version = current_manifest.parent()?.file_name()?.to_string_lossy();
    let new_version = new_text.lines().find_map(|line| {
        line.strip_prefix("PackageVersion:")
            .map(|value| value.trim().trim_matches(['"', '\'']).to_string())
    })?;
    let (old_major, new_major) = (major_of(&current_version)?, major_of(&new_version)?);
    (old_major != new_major).then(|| {
        format!(
            "major version {old_major} -> {new_major} of a program that depends on {dependency}: check which .NET version the new release needs"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installer(arch: &str, kind: &str, nested: Option<&str>, scope: Option<&str>) -> Installer {
        Installer {
            url: format!("https://e.com/{arch}"),
            sha256: String::new(),
            architecture: Some(arch.into()),
            installer_type: Some(kind.into()),
            nested_installer_type: nested.map(str::to_string),
            scope: scope.map(str::to_string),
        }
    }

    #[test]
    fn same_shape_has_no_changes() {
        let old = shape_of(&[installer("x64", "wix", None, Some("machine"))]);
        let new = shape_of(&[installer("x64", "msi", None, Some("machine"))]);
        assert!(changes(&old, &new).is_empty());
    }

    #[test]
    fn type_architecture_and_scope_changes_are_named() {
        let old = shape_of(&[
            installer("x64", "inno", None, Some("user")),
            installer("x86", "inno", None, Some("user")),
        ]);
        let new = shape_of(&[installer("x64", "nullsoft", None, Some("machine"))]);
        assert_eq!(
            changes(&old, &new),
            vec![
                "installer type inno -> nullsoft".to_string(),
                "architecture x64,x86 -> x64".to_string(),
                "scope user -> machine".to_string(),
            ]
        );
    }

    #[test]
    fn nested_type_counts_and_unstated_scope_is_not_compared() {
        let old = shape_of(&[installer("x64", "zip", Some("portable"), None)]);
        let new = shape_of(&[installer("x64", "zip", Some("exe"), Some("user"))]);
        assert_eq!(
            changes(&old, &new),
            vec!["installer type zip/portable -> zip/exe".to_string()]
        );
    }

    const OLD: &str = "PackageIdentifier: A.B
PackageVersion: 1.0.0
InstallerType: zip
Installers:
- Architecture: x64
  NestedInstallerType: portable
  NestedInstallerFiles:
  - RelativeFilePath: a.exe
    PortableCommandAlias: a
  UpgradeBehavior: uninstallPrevious
  InstallerUrl: https://e.com/1
  InstallerSha256: AA
ManifestType: installer
";

    #[test]
    fn dropped_settings_are_named() {
        let new = "PackageIdentifier: A.B
PackageVersion: 2.0.0
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: a.exe
Installers:
- Architecture: x64
  InstallerUrl: https://e.com/2
  InstallerSha256: BB
ManifestType: installer
";
        assert_eq!(
            lost_fields(OLD, new),
            vec![
                "NestedInstallerFiles.PortableCommandAlias".to_string(),
                "UpgradeBehavior".to_string()
            ]
        );
    }

    #[test]
    fn settings_moved_to_the_top_level_or_changed_are_not_lost() {
        let new = "PackageIdentifier: A.B
PackageVersion: 2.0.0
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: b.exe
  PortableCommandAlias: a
UpgradeBehavior: install
ReleaseDate: 2026-01-01
Installers:
- Architecture: x64
  InstallerUrl: https://e.com/2
  InstallerSha256: BB
ManifestType: installer
";
        assert!(lost_fields(OLD, new).is_empty());
    }

    #[test]
    fn unreadable_manifests_report_nothing() {
        assert!(lost_fields("a: [", OLD).is_empty());
    }

    #[test]
    fn finds_the_same_file_in_any_other_package() {
        let root = std::env::temp_dir().join(format!("pkgscout-hash-{}", std::process::id()));
        let write = |id: &str, version: &str, hash: &str| {
            let mut dir = root.join("manifests").join(id[..1].to_lowercase());
            dir.extend(id.split('.'));
            let dir = dir.join(version);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{id}.installer.yaml")),
                format!("Installers:\n- Architecture: x64\n  InstallerSha256: {hash}\n"),
            )
            .unwrap();
        };
        write("Foo.Bar", "1.0", "AAAA");
        write("Foo.Bar", "1.1", "BBBB");
        write("Foo.Bar.Beta", "2.0", "CCCC");
        write("Other.Tool", "1.0", "AAAA");
        let set = |hash: &str| BTreeSet::from([hash.to_string()]);

        // The beta package submits the stable package's file.
        assert_eq!(
            other_package_with_hash(&root, "Foo.Bar.Beta", &set("bbbb")).as_deref(),
            Some("Foo.Bar 1.1")
        );
        // The stable package submits the beta package's file.
        assert_eq!(
            other_package_with_hash(&root, "Foo.Bar", &set("cccc")).as_deref(),
            Some("Foo.Bar.Beta 2.0")
        );
        // The same app under another publisher.
        assert_eq!(
            other_package_with_hash(&root, "Foo.Bar", &set("aaaa")).as_deref(),
            Some("Other.Tool 1.0")
        );
        // A new file, no hashes.
        assert_eq!(
            other_package_with_hash(&root, "Foo.Bar.Beta", &set("dddd")),
            None
        );
        assert_eq!(
            other_package_with_hash(&root, "Foo.Bar", &BTreeSet::new()),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_major_version_with_a_dotnet_dependency_is_held() {
        let root = std::env::temp_dir().join(format!("pkgscout-dotnet-{}", std::process::id()));
        let folder = root.join("manifests/r/Foo/Bar/1.9.5");
        std::fs::create_dir_all(&folder).unwrap();
        let current = folder.join("Foo.Bar.installer.yaml");
        std::fs::write(&current, "x").unwrap();
        let manifest = |version: &str, dependency: &str| {
            format!(
                "PackageVersion: {version}\nDependencies:\n  PackageDependencies:\n  - PackageIdentifier: {dependency}\n"
            )
        };

        let note = dotnet_runtime_note(
            &current,
            &manifest("2.9.7.1", "Microsoft.DotNet.DesktopRuntime.8"),
        )
        .unwrap();
        assert!(note.contains("1 -> 2"), "{note}");
        assert!(note.contains("Microsoft.DotNet.DesktopRuntime.8"), "{note}");
        // The same major version, no .NET dependency, another dependency.
        assert_eq!(
            dotnet_runtime_note(
                &current,
                &manifest("1.9.6", "Microsoft.DotNet.DesktopRuntime.8")
            ),
            None
        );
        assert_eq!(dotnet_runtime_note(&current, "PackageVersion: 2.0\n"), None);
        assert_eq!(
            dotnet_runtime_note(&current, &manifest("2.0", "Microsoft.VCRedist.2015+.x64")),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_installer_hashes() {
        let file =
            std::env::temp_dir().join(format!("pkgscout-hashes-{}.yaml", std::process::id()));
        std::fs::write(
            &file,
            "Installers:\n- Architecture: x64\n  InstallerSha256: 0AB\n- Architecture: x86\n  InstallerSha256: \"cd1\"\n",
        )
        .unwrap();
        assert_eq!(
            installer_hashes(&file),
            BTreeSet::from(["0ab".to_string(), "cd1".to_string()])
        );
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn finds_newest_version_folder() {
        let root = std::env::temp_dir().join(format!("pkgscout-shape-{}", std::process::id()));
        let base = root.join("manifests/f/Foo/Bar");
        for version in ["1.9.0", "1.10.0"] {
            std::fs::create_dir_all(base.join(version)).unwrap();
            std::fs::write(base.join(version).join("Foo.Bar.installer.yaml"), "x").unwrap();
        }
        std::fs::create_dir_all(base.join("Beta/2.0")).unwrap();
        let found = newest_installer_manifest(&root, "Foo.Bar").unwrap();
        assert!(
            found.ends_with("1.10.0/Foo.Bar.installer.yaml"),
            "{}",
            found.display()
        );
        assert_eq!(
            find_installer_manifest(&base).map(|p| p.is_file()),
            Some(true)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_named_for_an_older_release_is_flagged() {
        let manifest = |name: &str| {
            format!(
                "PackageVersion: 6.7.0\nInstallers:\n- InstallerUrl: https://x.test/v6.7.0/{name}\n"
            )
        };
        assert!(stale_file_version(&manifest("App_v6.6.1_Windows.exe")).is_some());
        assert!(stale_file_version(&manifest("App_v6.7.0_Windows.exe")).is_none());
        assert!(stale_file_version(&manifest("App-electron-30.0.1.exe")).is_none());
        assert!(stale_file_version(&manifest("App_Windows.exe")).is_none());
    }
}
