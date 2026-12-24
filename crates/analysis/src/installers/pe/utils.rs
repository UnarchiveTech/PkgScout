use std::{io, io::Read, mem::offset_of};

use zerocopy::LE;

use super::DosHeader;
use crate::read::ReadBytesExt;

/// Returns the machine value from a PE executable reader.
///
/// The reader's cursor is expected to be at the start of the executable.
/// This function does not require the underlying reader to implement [`Seek`], instead seeking
/// forward by reading data into the [void].
///
/// [`Seek`]: io::Seek
/// [void]: io::Sink
pub fn machine_from_exe_reader<R>(mut reader: R) -> io::Result<u16>
where
    R: Read,
{
    /// The PE header sits right after the DOS stub, which is never anywhere near this large.
    const MAX_COFF_OFFSET: u32 = 1 << 20;
    const PE_POINTER_OFFSET: u8 = offset_of!(DosHeader, pe_pointer) as u8;

    let mut void = io::sink();

    let mut magic = [0u8; 2];
    reader.read_exact(&mut magic)?;
    if &magic != b"MZ" {
        return Err(io::Error::other("Missing MZ DOS signature"));
    }

    // Seek to COFF header offset inside exe
    io::copy(
        &mut reader
            .by_ref()
            .take(u64::from(PE_POINTER_OFFSET.saturating_sub(2))),
        &mut void,
    )?;

    let coff_offset = reader.read_u32::<LE>()?;

    let Some(read_count) = coff_offset.checked_sub(u32::from(PE_POINTER_OFFSET) + 4) else {
        return Err(io::Error::other("Invalid PE COFF offset"));
    };

    // Seek to PE signature and machine value
    if read_count > MAX_COFF_OFFSET {
        return Err(io::Error::other("Invalid PE COFF offset"));
    }
    io::copy(&mut reader.by_ref().take(u64::from(read_count)), &mut void)?;

    let mut pe_sig = [0u8; 4];
    reader.read_exact(&mut pe_sig)?;
    if &pe_sig != b"PE\0\0" {
        return Err(io::Error::other("Missing PE signature"));
    }

    reader.read_u16::<LE>()
}
