use std::{
    io,
    io::{Read, Seek},
};

use camino::Utf8PathBuf;
use color_eyre::eyre::Result;
use winget_types::{Sha256String, package_family_name::PublisherId};
use zip::ZipArchive;

use crate::installers::utils::RELATIVE_PROGRAM_FILES_64;

pub fn read_manifest<R: Read + Seek>(zip: &mut ZipArchive<R>, path: &str) -> Result<String> {
    let mut appx_manifest_file = zip.by_name(path)?;
    // A manifest over the limit is an error, not a silently cut-off document.
    Ok(crate::limits::read_to_string_capped(
        &mut appx_manifest_file,
    )?)
}

pub fn hash_signature<R: Read + Seek>(zip: &mut ZipArchive<R>) -> io::Result<Sha256String> {
    const APPX_SIGNATURE_P7X: &str = "AppxSignature.p7x";

    let mut signature_file = zip.by_name(APPX_SIGNATURE_P7X)?;
    let mut data = Vec::new();
    crate::limits::copy_extracted(&mut signature_file, &mut data)?;
    Sha256String::hash_from_reader(data.as_slice())
}

pub fn get_install_location(
    name: &str,
    publisher: &str,
    version: &str,
    architecture: &str,
    resource_id: &str,
) -> Utf8PathBuf {
    const WINDOWS_APPS: &str = "WindowsApps";

    let mut path = Utf8PathBuf::from(RELATIVE_PROGRAM_FILES_64);
    path.push(WINDOWS_APPS);
    path.push(format!(
        "{name}_{version}_{architecture}_{resource_id}_{}",
        PublisherId::new(publisher)
    ));
    path
}
