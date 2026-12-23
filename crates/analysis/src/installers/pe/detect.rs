//! Structural detection helpers for additional installer families:
//! - Qt Installer Framework (trailer magic cookie in the last 1 MiB)
//! - Tauri bundler (`.taubndl` PE section)
//! - InstallShield sub-type classification (`BasicMsi`, `InstallScriptMsi`,
//!   `AdvancedUi`, `InstallScript`)

use std::io::{self, Read, Seek, SeekFrom};

/// Qt Installer Framework trailer cookie (`F8 68 D6 99 1C 0A 63 C2`).
pub const QT_IFW_COOKIE: [u8; 8] = [0xF8, 0x68, 0xD6, 0x99, 0x1C, 0x0A, 0x63, 0xC2];

/// Most bytes scanned from the end of a file when looking for a Qt IFW cookie.
const QT_IFW_SCAN_WINDOW: u64 = 1024 * 1024;

/// Additional installer families detected from structural binary markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedFamily {
    QtInstallerFramework,
    TauriBundle,
    InstallShield(InstallShieldKind),
}

/// Sub-type classification for InstallShield bootstrappers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallShieldKind {
    BasicMsi,
    InstallScriptMsi,
    AdvancedUi,
    InstallScript,
}

/// Scan the last 1 MiB of `reader` for the Qt Installer Framework magic cookie.
pub fn has_qt_ifw_cookie<R: Read + Seek>(reader: &mut R) -> io::Result<bool> {
    let len = reader.seek(SeekFrom::End(0))?;
    if len < QT_IFW_COOKIE.len() as u64 {
        return Ok(false);
    }
    let scan_len = len.min(QT_IFW_SCAN_WINDOW);
    reader.seek(SeekFrom::End(-(scan_len as i64)))?;
    let mut buf = Vec::with_capacity(crate::limits::capped_capacity(scan_len));
    reader.by_ref().take(scan_len).read_to_end(&mut buf)?;
    Ok(buf.windows(QT_IFW_COOKIE.len()).any(|w| w == QT_IFW_COOKIE))
}

/// Check whether a list of PE section names contains the Tauri bundle marker.
pub fn has_tauri_bundle_section<'a>(section_names: impl IntoIterator<Item = &'a str>) -> bool {
    section_names
        .into_iter()
        .any(|name| name.trim_end_matches('\0').eq_ignore_ascii_case(".taubndl"))
}

/// Classify an InstallShield bootstrapper from its embedded descriptor text
/// (e.g. PE version info or resource metadata).
pub fn classify_installshield(descriptor: &str) -> Option<InstallShieldKind> {
    let lower = descriptor.to_ascii_lowercase();
    if !lower.contains("installshield") {
        return None;
    }
    if lower.contains("advanced ui") || lower.contains("suite") {
        Some(InstallShieldKind::AdvancedUi)
    } else if lower.contains("installscript msi") {
        Some(InstallShieldKind::InstallScriptMsi)
    } else if lower.contains("basic msi") || lower.contains("msi") {
        Some(InstallShieldKind::BasicMsi)
    } else {
        Some(InstallShieldKind::InstallScript)
    }
}

/// Classify a PE machine ID, including all ARM32 variants (`0x01C0`, `0x01C2`, `0x01C4`).
pub fn machine_architecture(machine: u16) -> Option<winget_types::installer::Architecture> {
    use winget_types::installer::Architecture;
    match machine {
        0x014C => Some(Architecture::X86),
        0x8664 => Some(Architecture::X64),
        0xAA64 => Some(Architecture::Arm64),
        0x01C0 | 0x01C2 | 0x01C4 => Some(Architecture::Arm),
        _ => None,
    }
}

/// Supported WinGet architectures for a managed AnyCPU .NET executable based on
/// its CLR `TargetFramework` attribute string:
/// - `.NETCoreApp`, `.NETStandard`, and `.NETFramework >= 4.8.1` support `x86`, `x64`, `arm64`.
/// - Older or unknown frameworks fall back to `x86`, `x64`.
pub fn clr_anycpu_architectures(
    target_framework: &str,
) -> Vec<winget_types::installer::Architecture> {
    use winget_types::installer::Architecture;
    let tf = target_framework.trim();
    if tf.starts_with(".NETCoreApp") || tf.starts_with(".NETStandard") {
        return vec![Architecture::X86, Architecture::X64, Architecture::Arm64];
    }
    if let Some(rest) = tf.strip_prefix(".NETFramework,Version=v") {
        let mut parts = rest.split('.').filter_map(|p| p.parse::<u32>().ok());
        let major = parts.next().unwrap_or(0);
        let minor = parts.next().unwrap_or(0);
        let patch = parts.next().unwrap_or(0);
        if (major, minor, patch) >= (4, 8, 1) {
            return vec![Architecture::X86, Architecture::X64, Architecture::Arm64];
        }
    }
    vec![Architecture::X86, Architecture::X64]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn detects_qt_ifw_cookie_in_tail() {
        let mut data = vec![0u8; 4096];
        data[2000..2008].copy_from_slice(&QT_IFW_COOKIE);
        assert!(has_qt_ifw_cookie(&mut Cursor::new(&data)).unwrap());

        let clean = vec![0u8; 4096];
        assert!(!has_qt_ifw_cookie(&mut Cursor::new(&clean)).unwrap());
        assert!(!has_qt_ifw_cookie(&mut Cursor::new(&[1u8, 2, 3])).unwrap());
    }

    #[test]
    fn detects_tauri_section_case_insensitively() {
        assert!(has_tauri_bundle_section([".text", ".rdata", ".taubndl\0"]));
        assert!(has_tauri_bundle_section([".TAUBNDL"]));
        assert!(!has_tauri_bundle_section([".text", ".rsrc"]));
    }

    #[test]
    fn classifies_installshield_subtypes() {
        assert_eq!(
            classify_installshield("InstallShield Advanced UI"),
            Some(InstallShieldKind::AdvancedUi)
        );
        assert_eq!(
            classify_installshield("InstallShield InstallScript MSI Project"),
            Some(InstallShieldKind::InstallScriptMsi)
        );
        assert_eq!(
            classify_installshield("InstallShield Basic MSI"),
            Some(InstallShieldKind::BasicMsi)
        );
        assert_eq!(
            classify_installshield("InstallShield Setup Launcher"),
            Some(InstallShieldKind::InstallScript)
        );
        assert_eq!(classify_installshield("Inno Setup"), None);
    }

    #[test]
    fn maps_arm32_machine_ids_and_clr_target_frameworks() {
        use winget_types::installer::Architecture;
        assert_eq!(machine_architecture(0x01C0), Some(Architecture::Arm));
        assert_eq!(machine_architecture(0x01C2), Some(Architecture::Arm));
        assert_eq!(machine_architecture(0x01C4), Some(Architecture::Arm));
        assert_eq!(machine_architecture(0xAA64), Some(Architecture::Arm64));
        assert_eq!(machine_architecture(0xFFFF), None);

        assert_eq!(
            clr_anycpu_architectures(".NETFramework,Version=v4.8.1"),
            vec![Architecture::X86, Architecture::X64, Architecture::Arm64]
        );
        assert_eq!(
            clr_anycpu_architectures(".NETFramework,Version=v4.7.2"),
            vec![Architecture::X86, Architecture::X64]
        );
        assert_eq!(
            clr_anycpu_architectures(".NETCoreApp,Version=v8.0"),
            vec![Architecture::X86, Architecture::X64, Architecture::Arm64]
        );
        assert_eq!(
            clr_anycpu_architectures(".NETStandard,Version=v2.0"),
            vec![Architecture::X86, Architecture::X64, Architecture::Arm64]
        );
    }
}
