//! Checks generated manifests against the published JSON schemas of
//! manifest version 1.28.0 (the files in `assets/`), before they are
//! submitted. A manifest that fails is held for review instead.

use std::path::Path;
use std::sync::OnceLock;

use jsonschema::Validator;

const VERSION: &str = "1.28.0";

struct Schemas {
    installer: Validator,
    default_locale: Validator,
    locale: Validator,
    version: Validator,
}

fn compile(text: &str) -> Validator {
    let schema: serde_json::Value =
        serde_json::from_str(text).expect("the bundled manifest schema is valid JSON");
    jsonschema::validator_for(&schema).expect("the bundled manifest schema compiles")
}

fn schemas() -> &'static Schemas {
    static SCHEMAS: OnceLock<Schemas> = OnceLock::new();
    SCHEMAS.get_or_init(|| Schemas {
        installer: compile(include_str!("../assets/manifest.installer.1.28.0.json")),
        default_locale: compile(include_str!("../assets/manifest.defaultLocale.1.28.0.json")),
        locale: compile(include_str!("../assets/manifest.locale.1.28.0.json")),
        version: compile(include_str!("../assets/manifest.version.1.28.0.json")),
    })
}

/// Check one manifest file's text. Manifests of another manifest version,
/// or of a type without a schema here, are not checked.
pub fn validate_text(text: &str) -> Result<(), String> {
    let document: serde_json::Value =
        serde_yaml::from_str(text).map_err(|error| format!("not valid YAML: {error}"))?;
    let field = |name: &str| document.get(name).and_then(|value| value.as_str());
    if field("ManifestType") == Some("installer") {
        no_duplicate_installers(&document)?;
    }
    if field("ManifestVersion") != Some(VERSION) {
        return Ok(());
    }
    let schemas = schemas();
    let validator = match field("ManifestType") {
        Some("installer") => &schemas.installer,
        Some("defaultLocale") => &schemas.default_locale,
        Some("locale") => &schemas.locale,
        Some("version") => &schemas.version,
        _ => return Ok(()),
    };
    let errors: Vec<String> = validator
        .iter_errors(&document)
        .take(3)
        .map(|error| format!("{}: {error}", error.instance_path()))
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// winget tells installers apart by these fields alone, each taken from the
/// entry or else from the top of the manifest.
const INSTALLER_KEYS: [&str; 5] = [
    "InstallerType",
    "NestedInstallerType",
    "Architecture",
    "Scope",
    "InstallerLocale",
];

/// winget refuses two installers it cannot tell apart (`DuplicateInstallerEntry`).
fn no_duplicate_installers(document: &serde_json::Value) -> Result<(), String> {
    let installers = document.get("Installers").and_then(|list| list.as_array());
    let mut seen = std::collections::HashSet::new();
    for installer in installers.into_iter().flatten() {
        let key = INSTALLER_KEYS.map(|name| {
            installer
                .get(name)
                .or_else(|| document.get(name))
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
        });
        if !seen.insert(key.clone()) {
            let shared: Vec<String> = key.into_iter().filter(|part| !part.is_empty()).collect();
            return Err(format!(
                "duplicate installer entries: two are {}",
                shared.join(" ")
            ));
        }
    }
    Ok(())
}

/// Check every manifest below `dir`. The error names the file and the first
/// problems, ready for the status line of a held item.
pub fn validate_dir(dir: &Path) -> Result<(), String> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "yaml")
                && let Ok(text) = std::fs::read_to_string(&path)
                && let Err(why) = validate_text(&text)
            {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                return Err(format!("review: {name} is not valid ({why})"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALLER: &str = "\
PackageIdentifier: RankFTW.RHI
PackageVersion: 2.9.7.1
InstallerLocale: en-US
InstallerType: inno
Scope: machine
InstallModes:
- interactive
- silent
- silentWithProgress
UpgradeBehavior: install
Dependencies:
  PackageDependencies:
  - PackageIdentifier: Microsoft.DotNet.DesktopRuntime.8
ProductCode: '{05342962-55F5-4BA3-BFD3-DBA01D2B8BCB}_is1'
ReleaseDate: 2026-12-21
AppsAndFeaturesEntries:
- DisplayVersion: 2.9.7.1
  ProductCode: '{05342962-55F5-4BA3-BFD3-DBA01D2B8BCB}_is1'
ElevationRequirement: elevatesSelf
InstallationMetadata:
  DefaultInstallLocation: '%ProgramFiles%\\RHI'
Installers:
- Architecture: x64
  InstallerUrl: https://github.com/RankFTW/RHI/releases/download/RHI-2.9.7.1/RHI-Setup.exe
  InstallerSha256: 4BD455690337760233DB2BE25034DF0496F60553C7AE6D798A1358F08B09A702
ManifestType: installer
ManifestVersion: 1.28.0
";

    const VERSION_MANIFEST: &str = "\
PackageIdentifier: RankFTW.RHI
PackageVersion: 2.9.7.1
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.28.0
";

    #[test]
    fn a_generated_manifest_passes() {
        assert_eq!(validate_text(INSTALLER), Ok(()));
        assert_eq!(validate_text(VERSION_MANIFEST), Ok(()));
    }

    #[test]
    fn schema_violations_are_named() {
        let bad_hash = INSTALLER.replace(
            "4BD455690337760233DB2BE25034DF0496F60553C7AE6D798A1358F08B09A702",
            "not-a-hash",
        );
        let error = validate_text(&bad_hash).unwrap_err();
        assert!(error.contains("InstallerSha256"), "{error}");

        let bad_type = INSTALLER.replace("InstallerType: inno", "InstallerType: magic");
        assert!(validate_text(&bad_type).is_err());

        let no_installers = INSTALLER.split("Installers:").next().unwrap().to_string()
            + "ManifestType: installer\nManifestVersion: 1.28.0\n";
        assert!(validate_text(&no_installers).is_err());
    }

    #[test]
    fn installers_winget_cannot_tell_apart_are_held() {
        let entry = "- Architecture: x64\n  InstallerUrl: https://e.com/b.exe\n  InstallerSha256: 4BD455690337760233DB2BE25034DF0496F60553C7AE6D798A1358F08B09A702\n";
        let twice = INSTALLER.replace("ManifestType:", &format!("{entry}ManifestType:"));
        let error = validate_text(&twice).unwrap_err();
        assert!(error.contains("inno x64 machine en-us"), "{error}");
        // A different scope or language tells them apart, on any manifest version.
        for field in ["  Scope: user\n", "  InstallerLocale: zh-CN\n"] {
            let other = twice.replace("b.exe\n", &format!("b.exe\n{field}"));
            assert_eq!(validate_text(&other), Ok(()));
        }
        assert!(validate_text(&twice.replace("1.28.0", "1.12.0")).is_err());
    }

    #[test]
    fn other_versions_and_broken_yaml_are_handled() {
        // Another manifest version has no schema here: not checked.
        let old = INSTALLER.replace("ManifestVersion: 1.28.0", "ManifestVersion: 1.12.0");
        assert_eq!(validate_text(&old), Ok(()));
        assert!(validate_text("a: [").is_err());
    }

    #[test]
    fn a_folder_is_checked_file_by_file() {
        let dir = std::env::temp_dir().join(format!("pkgscout-schema-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("m")).unwrap();
        std::fs::write(dir.join("m/RankFTW.RHI.yaml"), VERSION_MANIFEST).unwrap();
        std::fs::write(dir.join("m/RankFTW.RHI.installer.yaml"), INSTALLER).unwrap();
        assert_eq!(validate_dir(&dir), Ok(()));
        std::fs::write(
            dir.join("m/RankFTW.RHI.installer.yaml"),
            INSTALLER.replace("Scope: machine", "Scope: galaxy"),
        )
        .unwrap();
        let error = validate_dir(&dir).unwrap_err();
        assert!(error.contains("RankFTW.RHI.installer.yaml"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real manifests of merged pull requests must all pass. Point
    /// `PKGSCOUT_MANIFEST_SAMPLE` at a folder of them and run with `--ignored`.
    #[test]
    #[ignore = "needs PKGSCOUT_MANIFEST_SAMPLE"]
    fn real_manifests_pass() {
        let dir = std::env::var("PKGSCOUT_MANIFEST_SAMPLE").expect("PKGSCOUT_MANIFEST_SAMPLE");
        let mut stack = vec![std::path::PathBuf::from(dir)];
        let mut checked = 0;
        while let Some(folder) = stack.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "yaml") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    assert_eq!(validate_text(&text), Ok(()), "{}", path.display());
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no manifests found");
        eprintln!("{checked} manifests passed");
    }
}
