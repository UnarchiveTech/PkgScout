mod entry;
mod error;
mod file_system;
mod first_header;
mod header;
mod language;
mod registry;
mod section;
mod state;
mod strings;
mod variables;
mod version;

use std::io::{Read, Seek, SeekFrom};

use camino::{Utf8Path, Utf8PathBuf};
pub use error::NsisError;
use flate2::{Decompress, read::ZlibDecoder};
use msi::LanguageId;
use registry::Registry;
use state::NsisState;
use strsim::levenshtein;
use tracing::{debug, error};
use typed_path::{Utf8Component, Utf8WindowsPathBuf};
use variables::Variables;
use winget_types::{
    LanguageTag,
    installer::{
        AppsAndFeaturesEntries, AppsAndFeaturesEntry, Architecture, InstallationMetadata,
        Installer, InstallerType, Scope,
    },
};

use super::{
    super::extensions::EXE,
    nsis::{
        entry::{Entry, EntryError},
        file_system::FsEntry,
        first_header::FirstHeader,
        header::{Compression, Decoder, Decompressed, Header, NsisBzip2Decoder},
    },
    pe::{PE, utils::machine_from_exe_reader},
    utils::{LzmaStreamHeader, RELATIVE_PROGRAM_FILES_64, RELATIVE_TEMP_FOLDER},
};
use crate::{
    Installers,
    installers::nsis::first_header::finder::FirstHeaderFinder,
    read::ReadBytesExt,
    traits::{FromMachine, IntoWingetArchitecture},
};

const APP_32: &str = "app-32";
const APP_64: &str = "app-64";

pub struct Nsis {
    pub architecture: Architecture,
    pub is_portable: bool,
    pub registry: Registry,
    pub primary_language_id: u16,
    pub install_directory: Option<Utf8WindowsPathBuf>,
}

/// An installer script that reaches its own `Abort` while it is simulated (for example a
/// prerequisite check that fails because nothing is installed here) is an expected outcome, not
/// an error: the analysis carries on with what was collected up to that point.
fn report_entry_error(error: &EntryError) {
    if error.is_abort() {
        debug!(%error, "the installer script aborted while simulated");
    } else {
        error!(%error);
    }
}

impl Nsis {
    pub fn new<R: Read + Seek>(mut reader: R, pe: &PE) -> Result<Self, NsisError> {
        let manifest = pe.manifest(&mut reader).ok();

        let finder = FirstHeaderFinder::find(&mut reader, pe)?;

        debug!(?finder);

        let Decompressed {
            data: decompressed_data,
            is_solid,
            non_solid_start_offset,
            compression,
            decoder,
        } = Header::decompress(&mut reader, finder.first_header())?;

        let architecture = pe.winget_architecture();

        let header = Header::read_from(&decompressed_data, architecture.is_64_bit())?;

        debug!(?header);

        let mut state = NsisState::new(&decompressed_data, &header, manifest.as_deref())?;

        // https://nsis.sourceforge.io/Reference/.onInit
        if header.code_on_init() != -1 {
            debug!("Simulating code execution for .onInit callback");
            if let Err(invalid_entry) = state.execute_code_segment(header.code_on_init()) {
                report_entry_error(&invalid_entry);
            }
        }

        for (index, section) in header.blocks().sections(&decompressed_data).enumerate() {
            debug!(
                r#"Simulating code execution for section {index} "{}""#,
                state.get_string(section.name_offset())
            );
            match state.execute_code_segment(section.code_offset()) {
                Ok(Entry::Quit) => break,
                Err(invalid_entry) => report_entry_error(&invalid_entry),
                _ => {}
            }
        }

        // https://nsis.sourceforge.io/Reference/.onInstSuccess
        if header.code_on_inst_success() != -1 {
            debug!("Simulating code execution for .onInstSuccess callback");
            match state.execute_code_segment(header.code_on_inst_success()) {
                Err(EntryError::Abort { .. }) | Ok(..) => {}
                Err(invalid_entry) => report_entry_error(&invalid_entry),
            }
        }

        let mut architecture =
            Option::from(architecture).filter(|&architecture| architecture != Architecture::X86);

        for entry in state.file_system.entries().map(FsEntry::name) {
            // If there is an app-64 entry, the app is x64.
            // If there is an app-32 entry or both entries are present, the app is x86.
            // (x86 apps can still install on x64 systems)
            if entry.contains(APP_64) && architecture.is_none() {
                architecture = Some(Architecture::X64);
            } else if entry.contains(APP_32) {
                architecture = Some(Architecture::X86);
            }
        }

        debug!(%state.registry, %state.file_system);

        architecture = architecture
            .or_else(|| {
                state
                    .variables
                    .install_dir()
                    .is_some_and(|dir| dir.as_str().contains(RELATIVE_PROGRAM_FILES_64))
                    .then_some(Architecture::X64)
            })
            .or_else(|| {
                let app_name = state.get_string(state.language_table.name_offset()?);
                state
                    .file_system
                    .files()
                    .filter(|file| {
                        Utf8Path::new(file.name())
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case(EXE))
                    })
                    .min_by_key(|file| levenshtein(file.name(), &app_name.to_string_lossy()))
                    .and_then(|file| {
                        let position = file.position()?;
                        let data_offset = finder.data_offset();
                        let reader = decoder.into_inner();

                        let decoder = if is_solid {
                            // The whole data section is one compressed stream that starts at the
                            // data offset. `position` is an offset into its decompressed bytes:
                            // the header size, the header, then the file data.
                            reader.seek(SeekFrom::Start(data_offset)).ok()?;
                            let mut decoder = open_decoder(reader, compression)?;
                            let skip = (size_of::<u32>() as u64)
                                .checked_add(u64::from(finder.first_header().length_of_header()))
                                .and_then(|n| n.checked_add(position))?;
                            crate::limits::skip_capped(&mut decoder, skip).ok()?;
                            decoder
                        } else {
                            // Every file is stored on its own, after the compressed header,
                            // behind a 4-byte size whose top bit says it is compressed.
                            let start = data_offset
                                .checked_add(u64::from(non_solid_start_offset))
                                .and_then(|n| n.checked_add(size_of::<u32>() as u64))
                                .and_then(|n| n.checked_add(position))?;
                            let seek_pos = start.checked_sub(size_of::<u32>() as u64)?;
                            reader.seek(SeekFrom::Start(seek_pos)).ok()?;
                            let mut prefix = [0u8; size_of::<u32>()];
                            reader.read_exact(&mut prefix).ok()?;
                            if u32::from_le_bytes(prefix) & (1 << 31) != 0 {
                                open_decoder(reader, compression)?
                            } else {
                                Decoder::None(reader)
                            }
                        };

                        let machine = machine_from_exe_reader(decoder).ok()?;
                        Some(Architecture::from_machine(machine))
                    })
            });

        Ok(Self {
            architecture: architecture.unwrap_or(Architecture::X86),
            is_portable: state.is_portable(),
            registry: state.registry,
            install_directory: state.variables.install_dir(),
            primary_language_id: state.language_table.id(),
        })
    }

    pub fn display_name(&self) -> Option<&registry::Value> {
        const DISPLAY_NAME: &str = "DisplayName";

        self.registry.get_value_by_name(DISPLAY_NAME)
    }
}

impl Installers for Nsis {
    fn installers(&self) -> Vec<Installer> {
        let product_code = self.registry.product_code();
        let display_name = self.display_name();
        let publisher = self.registry.get_value_by_name("Publisher");
        let display_version = self.registry.get_value_by_name("DisplayVersion");

        let installer = Installer {
            locale: LanguageId::from_id(self.primary_language_id)
                .tag()
                .parse::<LanguageTag>()
                .ok(),
            architecture: self.architecture,
            r#type: if self.is_portable {
                Some(InstallerType::Portable)
            } else {
                Some(InstallerType::Nullsoft)
            },
            scope: self
                .install_directory
                .as_deref()
                .and_then(Scope::from_install_directory),
            product_code: product_code.map(str::to_owned),
            apps_and_features_entries: if display_name.is_some()
                || publisher.is_some()
                || display_version.is_some()
            {
                AppsAndFeaturesEntry::builder()
                    .maybe_display_name(display_name.cloned())
                    .maybe_publisher(publisher.cloned())
                    .maybe_display_version(display_version.cloned())
                    .maybe_product_code(product_code)
                    .build()
                    .into()
            } else {
                AppsAndFeaturesEntries::new()
            },
            installation_metadata: InstallationMetadata::new_install_location(
                self.install_directory
                    .as_deref()
                    .filter(|path| {
                        !path.components().next().is_none_or(|component| {
                            component
                                .as_str()
                                .eq_ignore_ascii_case(RELATIVE_TEMP_FOLDER)
                        })
                    })
                    .map(|path| Utf8PathBuf::from(path.as_str())),
            ),
            ..Installer::default()
        };

        vec![installer]
    }
}

/// A decoder for a compressed stream that starts at the reader's position.
fn open_decoder<R: Read + Seek>(mut reader: R, compression: Compression) -> Option<Decoder<R>> {
    Some(match compression {
        Compression::Lzma(has_filter_byte) => {
            if has_filter_byte {
                reader.seek_relative(1).ok()?;
            }
            let header = reader.read_t::<LzmaStreamHeader>().ok()?;
            Decoder::new_lzma1(reader, header).ok()?
        }
        Compression::BZip2 => Decoder::BZip2(Box::new(NsisBzip2Decoder::new(reader))),
        Compression::Zlib => Decoder::Zlib(ZlibDecoder::new_with_decompress(
            reader,
            Decompress::new(false),
        )),
        Compression::None => Decoder::None(reader),
    })
}
