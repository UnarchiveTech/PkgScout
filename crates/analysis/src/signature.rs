//! Who signed an MSIX/APPX package: reads `AppxSignature.p7x` and says
//! whether the package is signed with a self-signed certificate.
//!
//! This does not check the signature or a trust store. It reads the
//! certificates stored in the signature and looks at the signing one: a
//! certificate that is its own issuer is not issued by any certificate
//! authority, which winget validation rejects.

use std::io::{Read, Seek, Write};

use zip::ZipArchive;

const SIGNATURE_FILE: &str = "AppxSignature.p7x";
const PACKAGE_EXTENSIONS: [&str; 4] = [".msixbundle", ".appxbundle", ".msix", ".appx"];
/// Packages inside a zip are looked at down to this depth.
const MAX_DEPTH: usize = 2;
/// A signature file is a few kilobytes; much more is not a signature.
const MAX_SIGNATURE_BYTES: u64 = 1 << 20;

/// What the signature of a package says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signer {
    /// The signing certificate is its own issuer (self-signed).
    SelfSigned,
    /// The signing certificate was issued by another certificate.
    Issued,
    /// The package has no signature file.
    Unsigned,
    /// No package was found, or the signature could not be read.
    Unknown,
}

/// Look at a package file, or a zip that holds one.
pub fn signer_of<R: Read + Seek>(reader: R) -> Signer {
    signer_at_depth(reader, 0)
}

fn signer_at_depth<R: Read + Seek>(reader: R, depth: usize) -> Signer {
    let Ok(mut archive) = ZipArchive::new(reader) else {
        return Signer::Unknown;
    };
    if archive.index_for_name(SIGNATURE_FILE).is_some() {
        return read_signature(&mut archive);
    }
    if archive.index_for_name("AppxManifest.xml").is_some()
        || archive.index_for_name("AppxBundleManifest.xml").is_some()
        || archive
            .index_for_path("AppxMetadata/AppxBundleManifest.xml")
            .is_some()
    {
        return Signer::Unsigned;
    }
    if depth >= MAX_DEPTH {
        return Signer::Unknown;
    }
    // A zip around a package: take the first package inside it.
    let nested = (0..archive.len()).find(|&index| {
        archive
            .name_for_index(index)
            .and_then(Result::ok)
            .is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                PACKAGE_EXTENSIONS
                    .iter()
                    .any(|extension| name.ends_with(extension))
            })
    });
    let Some(index) = nested else {
        return Signer::Unknown;
    };
    let Ok(mut entry) = archive.by_index(index) else {
        return Signer::Unknown;
    };
    let Ok(mut file) = tempfile::tempfile() else {
        return Signer::Unknown;
    };
    if crate::limits::copy_extracted(&mut entry, &mut file).is_err() {
        return Signer::Unknown;
    }
    drop(entry);
    if file.flush().is_err() {
        return Signer::Unknown;
    }
    signer_at_depth(file, depth + 1)
}

fn read_signature<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Signer {
    let Ok(entry) = archive.by_name(SIGNATURE_FILE) else {
        return Signer::Unknown;
    };
    let mut data = Vec::new();
    if entry
        .take(MAX_SIGNATURE_BYTES)
        .read_to_end(&mut data)
        .is_err()
    {
        return Signer::Unknown;
    }
    signer_from_p7x(&data)
}

/// Read the contents of an `AppxSignature.p7x` file.
pub fn signer_from_p7x(data: &[u8]) -> Signer {
    let Some(der) = data.strip_prefix(b"PKCX") else {
        return Signer::Unknown;
    };
    let Some(names) = certificate_names(der) else {
        return Signer::Unknown;
    };
    if names.is_empty() {
        return Signer::Unknown;
    }
    // The signing certificate is the one that issued no other certificate in
    // the signature; the rest are its chain.
    let self_signed_signer = names.iter().any(|(issuer, subject)| {
        issuer == subject
            && !names.iter().any(|(other_issuer, other_subject)| {
                other_issuer == subject && other_subject != subject
            })
    });
    if self_signed_signer {
        Signer::SelfSigned
    } else {
        Signer::Issued
    }
}

/// One DER element: its tag, its content, and what follows it.
struct Element<'a> {
    tag: u8,
    content: &'a [u8],
    whole: &'a [u8],
    rest: &'a [u8],
}

fn element(data: &[u8]) -> Option<Element<'_>> {
    let (&tag, after_tag) = data.split_first()?;
    let (&first, after_first) = after_tag.split_first()?;
    let (length, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        // Long form only; the indefinite form (0x80) is not DER.
        let count = usize::from(first & 0x7F);
        if count == 0 || count > 4 || after_first.len() < count {
            return None;
        }
        let length = after_first[..count]
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        (length, 2 + count)
    };
    let end = header.checked_add(length)?;
    if data.len() < end {
        return None;
    }
    Some(Element {
        tag,
        content: &data[header..end],
        whole: &data[..end],
        rest: &data[end..],
    })
}

/// (issuer, subject) of every certificate in a PKCS#7 SignedData, as the raw
/// bytes of their names.
fn certificate_names(der: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    // ContentInfo ::= SEQUENCE { contentType OID, [0] EXPLICIT SignedData }
    let content_info = element(der).filter(|e| e.tag == 0x30)?;
    let oid = element(content_info.content).filter(|e| e.tag == 0x06)?;
    let explicit = element(oid.rest).filter(|e| e.tag == 0xA0)?;
    let signed_data = element(explicit.content).filter(|e| e.tag == 0x30)?;
    // SignedData ::= SEQUENCE { version, digestAlgorithms, encapContentInfo,
    //                           [0] IMPLICIT certificates OPTIONAL, ... }
    let version = element(signed_data.content).filter(|e| e.tag == 0x02)?;
    let digests = element(version.rest).filter(|e| e.tag == 0x31)?;
    let encapsulated = element(digests.rest).filter(|e| e.tag == 0x30)?;
    let Some(certificates) = element(encapsulated.rest).filter(|e| e.tag == 0xA0) else {
        return Some(Vec::new());
    };
    let mut names = Vec::new();
    let mut rest = certificates.content;
    while !rest.is_empty() {
        let item = element(rest)?;
        if item.tag == 0x30
            && let Some(pair) = certificate_issuer_subject(item.content)
        {
            names.push(pair);
        }
        rest = item.rest;
    }
    Some(names)
}

fn certificate_issuer_subject(certificate: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signature }
    let tbs = element(certificate).filter(|e| e.tag == 0x30)?;
    let mut rest = tbs.content;
    let mut item = element(rest)?;
    if item.tag == 0xA0 {
        // The optional [0] version.
        rest = item.rest;
        item = element(rest)?;
    }
    // serialNumber, signature algorithm, issuer, validity, subject
    let serial = item;
    let algorithm = element(serial.rest).filter(|e| e.tag == 0x30)?;
    let issuer = element(algorithm.rest).filter(|e| e.tag == 0x30)?;
    let validity = element(issuer.rest).filter(|e| e.tag == 0x30)?;
    let subject = element(validity.rest).filter(|e| e.tag == 0x30)?;
    Some((issuer.whole.to_vec(), subject.whole.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 0x80 {
            out.push(content.len() as u8);
        } else {
            out.extend([0x82, (content.len() >> 8) as u8, content.len() as u8]);
        }
        out.extend(content);
        out
    }

    fn name(common_name: &str) -> Vec<u8> {
        tlv(
            0x30,
            &tlv(0x31, &tlv(0x30, &tlv(0x0C, common_name.as_bytes()))),
        )
    }

    fn certificate(issuer: &str, subject: &str) -> Vec<u8> {
        let mut tbs = tlv(0xA0, &tlv(0x02, &[2]));
        tbs.extend(tlv(0x02, &[1]));
        tbs.extend(tlv(0x30, &tlv(0x06, &[1, 2, 3])));
        tbs.extend(name(issuer));
        tbs.extend(tlv(0x30, &tlv(0x17, b"250101000000Z")));
        tbs.extend(name(subject));
        let mut certificate = tlv(0x30, &tbs);
        certificate.extend(tlv(0x30, &tlv(0x06, &[1, 2, 3])));
        certificate.extend(tlv(0x03, &[0, 1, 2, 3]));
        tlv(0x30, &certificate)
    }

    fn p7x(certificates: &[Vec<u8>]) -> Vec<u8> {
        let mut signed = tlv(0x02, &[1]);
        signed.extend(tlv(0x31, &[]));
        signed.extend(tlv(0x30, &tlv(0x06, &[1, 2, 3])));
        signed.extend(tlv(0xA0, &certificates.concat()));
        signed.extend(tlv(0x31, &[]));
        let mut info = tlv(0x06, &[1, 2, 3]);
        info.extend(tlv(0xA0, &tlv(0x30, &signed)));
        let mut data = b"PKCX".to_vec();
        data.extend(tlv(0x30, &info));
        data
    }

    #[test]
    fn a_self_signed_certificate_is_found() {
        let data = p7x(&[certificate("Me", "Me")]);
        assert_eq!(signer_from_p7x(&data), Signer::SelfSigned);
    }

    #[test]
    fn a_certificate_issued_by_another_is_not_self_signed() {
        let data = p7x(&[certificate("Some CA", "Publisher")]);
        assert_eq!(signer_from_p7x(&data), Signer::Issued);
    }

    #[test]
    fn a_chain_with_its_root_is_not_self_signed() {
        // The root is its own issuer but it issued the signing certificate.
        let data = p7x(&[
            certificate("Root", "Publisher"),
            certificate("Root", "Root"),
        ]);
        assert_eq!(signer_from_p7x(&data), Signer::Issued);
    }

    #[test]
    fn a_self_signed_signer_next_to_other_certificates_is_found() {
        let data = p7x(&[certificate("Other", "Other"), certificate("Me", "Me")]);
        assert_eq!(signer_from_p7x(&data), Signer::SelfSigned);
    }

    #[test]
    fn damaged_or_empty_signatures_are_unknown() {
        assert_eq!(signer_from_p7x(b""), Signer::Unknown);
        assert_eq!(signer_from_p7x(b"PKCX"), Signer::Unknown);
        assert_eq!(signer_from_p7x(b"NOPE0123"), Signer::Unknown);
        let mut data = p7x(&[certificate("Me", "Me")]);
        data.truncate(data.len() / 2);
        assert_eq!(signer_from_p7x(&data), Signer::Unknown);
        assert_eq!(signer_from_p7x(&p7x(&[])), Signer::Unknown);
    }

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in files {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn a_package_and_a_zip_around_it_are_read() {
        let signature = p7x(&[certificate("Me", "Me")]);
        let package = zip_of(&[
            ("AppxManifest.xml", b"<Package/>"),
            (SIGNATURE_FILE, &signature),
        ]);
        assert_eq!(signer_of(Cursor::new(package.clone())), Signer::SelfSigned);
        let wrapped = zip_of(&[("readme.txt", b"hi"), ("App_1.0_x64.msix", &package)]);
        assert_eq!(signer_of(Cursor::new(wrapped)), Signer::SelfSigned);
    }

    #[test]
    fn a_package_without_a_signature_is_unsigned() {
        let package = zip_of(&[("AppxManifest.xml", b"<Package/>")]);
        assert_eq!(signer_of(Cursor::new(package)), Signer::Unsigned);
    }

    #[test]
    fn something_else_is_unknown() {
        assert_eq!(
            signer_of(Cursor::new(b"MZ not a zip".to_vec())),
            Signer::Unknown
        );
        let plain = zip_of(&[("readme.txt", b"hi")]);
        assert_eq!(signer_of(Cursor::new(plain)), Signer::Unknown);
    }
}
