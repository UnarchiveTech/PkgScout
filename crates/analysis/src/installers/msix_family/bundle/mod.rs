mod manifest;

use std::{
    borrow::Cow,
    io::{BufReader, Read, Seek},
};

use color_eyre::Result;
use manifest::{Bundle, Identity, Package};
use percent_encoding::percent_decode_str;
use quick_xml::{Reader, events::Event};
use winget_types::{
    Sha256String,
    installer::{Installer, PackageFamilyName},
};
use zip::ZipArchive;

use super::{
    Msix,
    utils::{hash_signature, read_manifest},
};
use crate::Installers;

pub struct MsixBundle {
    pub signature_sha_256: Sha256String,
    pub package_family_name: PackageFamilyName,
    pub msix_files: Vec<Msix>,
}

const APPX_BUNDLE_MANIFEST_PATH: &str = "AppxMetadata/AppxBundleManifest.xml";

impl MsixBundle {
    pub fn new<R: Read + Seek>(reader: R) -> Result<Self> {
        let mut zip = ZipArchive::new(reader)?;

        let appx_bundle_manifest = read_manifest(&mut zip, APPX_BUNDLE_MANIFEST_PATH)?;

        let signature_sha_256 = hash_signature(&mut zip)?;

        let mut bundle = Bundle::default();

        let mut reader = Reader::from_str(&appx_bundle_manifest);
        let config = reader.config_mut();
        config.expand_empty_elements = true;
        config.trim_text(true);

        loop {
            match reader.read_event()? {
                Event::Start(event) => match event.local_name().into_inner() {
                    "Identity" => bundle.identity = Identity::from_event(&event, &mut reader)?,
                    "Package" => bundle
                        .packages
                        .push(Package::from_event(&event, &mut reader)?),
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
        }

        let package_family_name =
            PackageFamilyName::new(bundle.identity.name(), bundle.identity.publisher());

        let mut budget = crate::limits::ExtractBudget::configured();
        let decoded_names: std::collections::HashMap<String, String> = zip
            .file_names()
            .flatten()
            .map(|file_name| {
                let owned = file_name.into_owned();
                let decoded = percent_decode_str(&owned).decode_utf8_lossy().into_owned();
                (decoded, owned)
            })
            .collect();

        Ok(Self {
            msix_files: bundle
                .packages
                .iter()
                .filter(|package| package.is_application() && !package.is_stub())
                .map(|package| {
                    // Find file by package file name, comparing by decoded file names
                    let decoded_target =
                        percent_decode_str(package.file_name()).decode_utf8_lossy();
                    let file_name = decoded_names.get(decoded_target.as_ref()).map_or_else(
                        || Cow::Borrowed(package.file_name()),
                        |file_name| Cow::Borrowed(file_name.as_str()),
                    );

                    let mut embedded_msix = zip.by_name(&file_name)?;
                    let mut temp_file = tempfile::tempfile()?;
                    budget.copy(&mut embedded_msix, &mut temp_file)?;
                    Msix::new(BufReader::new(temp_file))
                })
                .collect::<Result<Vec<_>>>()?,
            signature_sha_256,
            package_family_name,
        })
    }
}

impl Installers for MsixBundle {
    fn installers(&self) -> Vec<Installer> {
        self.msix_files
            .iter()
            .map(|msix| Installer {
                signature_sha_256: Some(self.signature_sha_256.clone()),
                package_family_name: Some(self.package_family_name.clone()),
                ..msix.installers().swap_remove(0)
            })
            .collect::<Vec<_>>()
    }
}
