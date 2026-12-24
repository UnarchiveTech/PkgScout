mod directory_table;
mod property_table;

use std::{
    io::{Error, ErrorKind, Read, Result, Seek},
    str::SplitAsciiWhitespace,
};

use camino::Utf8PathBuf;
use msi::{LanguageId, Package, Select};
use property_table::PropertyTable;
use winget_types::{
    LanguageTag,
    icu_locale::langid,
    installer::{
        AppsAndFeaturesEntries, AppsAndFeaturesEntry, Architecture, InstallationMetadata,
        Installer, InstallerType, Scope, Switches,
    },
};

use crate::{
    installers::msi::directory_table::DirectoryTable,
    r#trait::Installers,
    traits::{AsciiExt, path::NormalizePath},
};

const PROPERTY: &str = "Property";
const CONTROL: &str = "Control";

const ALL_USERS: &str = "ALLUSERS";
const INSTALL_DIR: &str = "INSTALLDIR";
const TARGET_DIR: &str = "TARGETDIR";

/// Check the CFB root storage CLSID when readable, rejecting Windows Installer
/// patch (`.msp`) and transform (`.mst`) packages masquerading as `.msi`.
fn verify_msi_clsid<R: Read + Seek>(reader: &mut R) -> Result<()> {
    // MSP: {000C1086-0000-0000-C000-000000000046}
    const MSP_CLSID: [u8; 16] = [
        0x86, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x46,
    ];
    // MST: {000C1082-0000-0000-C000-000000000046}
    const MST_CLSID: [u8; 16] = [
        0x82, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x46,
    ];
    const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let mut header = [0u8; 512];
    if reader.read_exact(&mut header).is_ok() && header[..8] == CFB_MAGIC {
        let sector_shift = u16::from_le_bytes([header[30], header[31]]);
        let first_dir_sector = u32::from_le_bytes([header[48], header[49], header[50], header[51]]);
        if (9..=12).contains(&sector_shift) && first_dir_sector < 0xFFFF_FFFC {
            let sector_size = 1u64 << sector_shift;
            if let Some(clsid_offset) = sector_size
                .checked_mul(u64::from(first_dir_sector) + 1)
                .and_then(|off| off.checked_add(80))
                && reader.seek(std::io::SeekFrom::Start(clsid_offset)).is_ok()
            {
                let mut clsid = [0u8; 16];
                if reader.read_exact(&mut clsid).is_ok() {
                    if clsid == MSP_CLSID {
                        return Err(Error::new(
                            ErrorKind::InvalidData,
                            "File is a Windows Installer Patch (.msp), not an MSI",
                        ));
                    }
                    if clsid == MST_CLSID {
                        return Err(Error::new(
                            ErrorKind::InvalidData,
                            "File is a Windows Installer Transform (.mst), not an MSI",
                        ));
                    }
                }
            }
        }
    }
    reader.rewind()?;
    Ok(())
}

#[derive(Debug)]
pub struct Msi {
    pub architecture: Architecture,
    pub may_mutate_all_users: bool,
    pub property_table: PropertyTable,
    pub directory_table: DirectoryTable,
    pub creating_application: Option<String>,
    pub comments: Option<String>,
}

impl Msi {
    pub fn new<R: Read + Seek>(mut reader: R) -> Result<Self> {
        verify_msi_clsid(&mut reader)?;
        let mut msi = Package::open(reader)?;

        let architecture = match msi.summary_info().arch() {
            Some("x64" | "Intel64" | "AMD64") => Architecture::X64,
            Some("Intel") | None => Architecture::X86,
            Some("Arm64") => Architecture::Arm64,
            Some("Arm") => Architecture::Arm,
            Some(arch) => {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!(r#"Unknown MSI architecture: "{arch}""#),
                ));
            }
        };

        let property_table = PropertyTable::new(&mut msi)?;

        let may_mutate_all_users = msi
            .select_rows(Select::table(CONTROL).columns(&[PROPERTY]))
            .is_ok_and(|mut rows| {
                rows.any(|row| !row.is_empty() && row[0].as_str() == Some(ALL_USERS))
            });

        let directory_table = DirectoryTable::new(&mut msi, &property_table)?;
        let summary_info = msi.summary_info();

        Ok(Self {
            architecture,
            may_mutate_all_users,
            property_table,
            directory_table,
            creating_application: summary_info.creating_application().map(str::to_owned),
            comments: summary_info.comments().map(str::to_owned),
        })
    }

    #[inline]
    fn build_directory(&self, current_dir: &str, target_dir: &str) -> Option<Utf8PathBuf> {
        self.directory_table
            .build_directory(current_dir, target_dir)
    }

    pub fn find_scope(&self) -> Option<Scope> {
        // https://learn.microsoft.com/windows/win32/msi/allusers
        match self.property_table.get(ALL_USERS) {
            Some("1") => Some(Scope::Machine),
            Some("2") => None, // Installs depending on installation context and user privileges
            Some("") => Some(Scope::User), // An empty string specifies per-user context
            _ => {
                if self.may_mutate_all_users {
                    // ALLUSERS could be changed at runtime
                    None
                } else {
                    // No value or control specifies per-user context
                    self.find_install_directory()
                        .as_deref()
                        .and_then(Scope::from_install_directory)
                        .or(Some(Scope::User))
                }
            }
        }
    }

    pub fn find_install_directory(&self) -> Option<Utf8PathBuf> {
        self.build_directory(INSTALL_DIR, TARGET_DIR)
            .or_else(|| {
                // Check the value of the `WIXUI_INSTALLDIR` property
                self.wix_ui_install_dir()
                    .and_then(|install_dir| self.build_directory(install_dir, TARGET_DIR))
            })
            .or_else(|| {
                // Check for an `INSTALLLOCATION` directory entry
                const INSTALL_LOCATION: &str = "INSTALLLOCATION";

                self.build_directory(INSTALL_LOCATION, TARGET_DIR)
            })
            .or_else(|| {
                // Check for an `APPDIR` directory entry
                const APP_DIR: &str = "APPDIR";

                self.build_directory(APP_DIR, TARGET_DIR)
            })
            .or_else(|| {
                // Find a directory entry with `installdir` in its name
                self.directory_table
                    .keys()
                    .find(|name| name.contains_ignore_ascii_case(INSTALL_DIR))
                    .and_then(|install_dir| self.build_directory(install_dir, TARGET_DIR))
            })
            .or_else(|| {
                // Get the first directory with zero or multiple subdirectories
                const SKIP_DIRECTORIES: [&str; 2] = ["DesktopFolder", "ProgramMenuFolder"];

                let mut children: std::collections::HashMap<&str, Vec<(&str, &str)>> =
                    std::collections::HashMap::new();
                for (directory, (directory_parent, default_dir)) in self.directory_table.iter() {
                    if SKIP_DIRECTORIES.contains(&directory.as_str()) {
                        continue;
                    }
                    if let Some(parent) = directory_parent.as_deref() {
                        children
                            .entry(parent)
                            .or_default()
                            .push((directory.as_str(), default_dir.as_str()));
                    }
                }
                let mut path = Utf8PathBuf::new();
                let mut current_dir = TARGET_DIR;
                // A table where directories are each other's parent must not loop forever
                let mut visited = std::collections::HashSet::from([TARGET_DIR]);
                while let Some(sub_directories) = children.get(current_dir) {
                    if sub_directories.len() == 1 && visited.insert(sub_directories[0].0) {
                        let (directory, default_dir) = sub_directories[0];
                        current_dir = directory;
                        path.push(
                            directory_table::get_property_relative_path(current_dir)
                                .unwrap_or(default_dir),
                        );
                    } else {
                        break;
                    }
                }
                Option::from(path).filter(|path| !path.as_str().is_empty())
            })
            .map(|directory| directory.normalize())
    }

    /// Returns the actual `ProductVersion` for Google Chrome.
    ///
    /// Google Chrome translates its `ProductVersion` into a different one. The actual
    /// `DisplayVersion` is retrieved from the MSI Summary Info Comments.
    ///
    /// See <https://issues.chromium.org/issues/382215764#comment8>.
    fn get_actual_chrome_version(&self) -> Option<&str> {
        self.comments
            .as_deref()
            .map(str::split_ascii_whitespace)
            .as_mut()
            .and_then(SplitAsciiWhitespace::next)
            .filter(|version| version.split('.').all(|part| part.parse::<u16>().is_ok()))
    }

    fn product_code(&self) -> Option<&str> {
        const PRODUCT_CODE: &str = "ProductCode";

        self.property_table.get(PRODUCT_CODE)
    }

    fn upgrade_code(&self) -> Option<&str> {
        const UPGRADE_CODE: &str = "UpgradeCode";

        self.property_table.get(UPGRADE_CODE)
    }

    fn product_name(&self) -> Option<&str> {
        const PRODUCT_NAME: &str = "ProductName";

        self.property_table.get(PRODUCT_NAME)
    }

    fn product_version(&self) -> Option<&str> {
        const GOOGLE_CHROME: &str = "Google Chrome";
        const PRODUCT_VERSION: &str = "ProductVersion";

        if self.product_name() == Some(GOOGLE_CHROME) {
            self.get_actual_chrome_version()
        } else {
            self.property_table.get(PRODUCT_VERSION)
        }
    }

    fn manufacturer(&self) -> Option<&str> {
        const MANUFACTURER: &str = "Manufacturer";

        self.property_table.get(MANUFACTURER)
    }

    fn product_language(&self) -> Option<LanguageTag> {
        const PRODUCT_LANGUAGE: &str = "ProductLanguage";

        let product_language = self.property_table.get(PRODUCT_LANGUAGE)?;
        let language_code = product_language.parse::<u16>().ok()?;

        LanguageId::from_id(language_code)
            .tag()
            .parse::<LanguageTag>()
            .ok()
            .filter(|language_tag| language_tag != &langid!("und"))
    }

    fn wix_ui_install_dir(&self) -> Option<&str> {
        const WIX_UI_INSTALL_DIR: &str = "WIXUI_INSTALLDIR";

        self.property_table.get(WIX_UI_INSTALL_DIR)
    }

    fn install_location_switches(&self) -> Switches {
        self.wix_ui_install_dir()
            .and_then(|install_dir| {
                format!(r#"{install_dir}="<INSTALLPATH>""#)
                    .parse()
                    .map(|switch| Switches::builder().install_location(switch).build())
                    .ok()
            })
            .unwrap_or_default()
    }

    fn is_wix(&self) -> bool {
        const WIX: &str = "Wix";
        const WINDOWS_INSTALLER_XML: &str = "Windows Installer XML";

        // Check if the MSI has been created by WiX
        if self.creating_application.as_deref().is_some_and(|app| {
            app.contains_ignore_ascii_case(WIX)
                || app.contains_ignore_ascii_case(WINDOWS_INSTALLER_XML)
        }) {
            return true;
        }

        self.property_table.iter().any(|(property, value)| {
            property.contains_ignore_ascii_case(WIX) || value.contains_ignore_ascii_case(WIX)
        })
    }
}

impl Installers for Msi {
    fn installers(&self) -> Vec<Installer> {
        let product_code = self.product_code();
        let product_name = self.product_name();
        let manufacturer = self.manufacturer();
        let product_version = self.product_version();
        let upgrade_code = self.upgrade_code();

        let installer = Installer {
            locale: self.product_language(),
            architecture: self.architecture,
            r#type: Some(if self.is_wix() {
                InstallerType::Wix
            } else {
                InstallerType::Msi
            }),
            scope: self.find_scope(),
            switches: self.install_location_switches(),
            product_code: product_code.map(str::to_owned),
            apps_and_features_entries: if product_name.is_some()
                || manufacturer.is_some()
                || product_version.is_some()
                || upgrade_code.is_some()
            {
                AppsAndFeaturesEntry::builder()
                    .maybe_display_name(product_name)
                    .maybe_publisher(manufacturer)
                    .maybe_display_version(product_version)
                    .maybe_product_code(product_code)
                    .maybe_upgrade_code(upgrade_code)
                    .build()
                    .into()
            } else {
                AppsAndFeaturesEntries::new()
            },
            installation_metadata: InstallationMetadata::new_install_location(
                self.find_install_directory(),
            ),
            ..Installer::default()
        };

        vec![installer]
    }
}
