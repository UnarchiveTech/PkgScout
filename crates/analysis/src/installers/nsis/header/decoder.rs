use std::io::{Read, Result, Seek};

use flate2::read::ZlibDecoder;
use lzma_rust2::LzmaReader;

use super::{LzmaStreamHeader, NsisBzip2Decoder};

pub enum Decoder<R: Read + Seek> {
    Lzma(Box<LzmaReader<R>>),
    BZip2(Box<NsisBzip2Decoder<R>>),
    Zlib(ZlibDecoder<R>),
    None(R),
}

impl<R: Read + Seek> Decoder<R> {
    /// Creates a new LZMA1 decoder from a reader and an [`LzmaStreamHeader`].
    pub fn new_lzma1(reader: R, header: LzmaStreamHeader) -> lzma_rust2::Result<Self> {
        // The dictionary size comes from the file and is allocated in full, so a crafted
        // header could ask for 4 GiB. NSIS installers use far less.
        const MAX_DICTIONARY_SIZE: u32 = 512 * 1024 * 1024;
        if header.dictionary_size() > MAX_DICTIONARY_SIZE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "LZMA dictionary of {} bytes is larger than the {MAX_DICTIONARY_SIZE} byte limit",
                    header.dictionary_size()
                ),
            ));
        }
        LzmaReader::new_with_props(
            reader,
            u64::MAX,
            header.props(),
            header.dictionary_size(),
            None,
        )
        .map(|reader| Self::Lzma(Box::new(reader)))
    }
}

impl<R: Read + Seek> Decoder<R> {
    pub fn into_inner(self) -> R {
        match self {
            Self::Lzma(reader) => reader.into_inner(),
            Self::BZip2(reader) => reader.into_inner(),
            Self::Zlib(reader) => reader.into_inner(),
            Self::None(reader) => reader,
        }
    }
}

impl<R: Read + Seek> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Lzma(reader) => reader.read(buf),
            Self::BZip2(reader) => reader.read(buf),
            Self::Zlib(reader) => reader.read(buf),
            Self::None(reader) => reader.read(buf),
        }
    }
}
