//! NSIS's own form of bzip2.
//!
//! It is bzip2 with the parts an installer does not need taken out. There is no
//! `BZh` stream header. A block starts with the byte `0x31`, followed directly
//! by the 24-bit origin pointer: no block magic, no CRC and no "randomised"
//! bit. The stream ends with the byte `0x17`, without a CRC. The rest of a
//! block is coded as in bzip2 with 900 kB blocks. A standard bzip2 decoder
//! rejects such a stream because the header is missing.

use std::io::{Error, ErrorKind, Read, Result};

const BLOCK_MARKER: u32 = 0x31;
const END_MARKER: u32 = 0x17;
const MAX_BLOCK_SIZE: usize = 900_000;
const MAX_GROUPS: usize = 6;
const GROUP_SIZE: usize = 50;
const MAX_CODE_LENGTH: usize = 20;
/// The most selectors a full block can use; an encoder may announce more.
const MAX_SELECTORS: usize = 18_002;
/// Run symbols `RUNA` and `RUNB` come first in the alphabet.
const RUN_B: usize = 1;

fn invalid(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("NSIS bzip2: {what}"))
}

/// Reads bits, most significant first.
struct Bits<R> {
    reader: R,
    buffer: u32,
    count: u32,
}

impl<R: Read> Bits<R> {
    /// The next `length` bits, at most 24.
    fn read(&mut self, length: u32) -> Result<u32> {
        while self.count < length {
            let mut byte = [0];
            self.reader.read_exact(&mut byte)?;
            self.buffer = (self.buffer << 8) | u32::from(byte[0]);
            self.count += 8;
        }
        self.count -= length;
        Ok((self.buffer >> self.count) & ((1 << length) - 1))
    }

    fn bit(&mut self) -> Result<bool> {
        Ok(self.read(1)? == 1)
    }
}

/// A canonical Huffman code, given by the code length of each symbol.
struct Huffman {
    /// The highest code of each length, or -1 when the length is unused.
    limit: [i32; MAX_CODE_LENGTH + 1],
    /// What to add to a code of a length to get its place in `symbols`.
    offset: [i32; MAX_CODE_LENGTH + 1],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Self {
        let mut limit = [-1; MAX_CODE_LENGTH + 1];
        let mut offset = [0; MAX_CODE_LENGTH + 1];
        let mut symbols = Vec::with_capacity(lengths.len());
        let mut code = 0;
        for length in 1..=MAX_CODE_LENGTH {
            code <<= 1;
            let first = symbols.len() as i32;
            symbols.extend(
                (0u16..)
                    .zip(lengths)
                    .filter(|&(_, &l)| usize::from(l) == length)
                    .map(|(symbol, _)| symbol),
            );
            let used = symbols.len() as i32 - first;
            if used > 0 {
                offset[length] = first - code;
                code += used;
                limit[length] = code - 1;
            }
        }
        Self {
            limit,
            offset,
            symbols,
        }
    }

    fn decode<R: Read>(&self, bits: &mut Bits<R>) -> Result<usize> {
        let mut code = 0;
        for length in 1..=MAX_CODE_LENGTH {
            code = (code << 1) | bits.read(1)? as i32;
            if code <= self.limit[length] {
                return usize::try_from(code + self.offset[length])
                    .ok()
                    .and_then(|index| self.symbols.get(index))
                    .map(|&symbol| usize::from(symbol))
                    .ok_or_else(|| invalid("bad Huffman code"));
            }
        }
        Err(invalid("bad Huffman code"))
    }
}

pub struct NsisBzip2Decoder<R> {
    bits: Bits<R>,
    output: Vec<u8>,
    position: usize,
    finished: bool,
}

impl<R: Read> NsisBzip2Decoder<R> {
    pub const fn new(reader: R) -> Self {
        Self {
            bits: Bits {
                reader,
                buffer: 0,
                count: 0,
            },
            output: Vec::new(),
            position: 0,
            finished: false,
        }
    }

    pub fn into_inner(self) -> R {
        self.bits.reader
    }

    /// The byte values a block uses, in ascending order.
    fn read_used_bytes(&mut self) -> Result<Vec<u8>> {
        let ranges = self.bits.read(16)?;
        let mut used = Vec::new();
        for range in 0..16 {
            if ranges & (0x8000 >> range) == 0 {
                continue;
            }
            let values = self.bits.read(16)?;
            used.extend(
                (0..16)
                    .filter(|value| values & (0x8000 >> value) != 0)
                    .map(|value| (range * 16 + value) as u8),
            );
        }
        if used.is_empty() {
            return Err(invalid("block without symbols"));
        }
        Ok(used)
    }

    /// Which Huffman table each group of symbols uses.
    fn read_selectors(&mut self, groups: usize) -> Result<Vec<usize>> {
        let count = self.bits.read(15)? as usize;
        if count == 0 {
            return Err(invalid("block without selectors"));
        }
        let mut order: Vec<usize> = (0..groups).collect();
        let mut selectors = Vec::with_capacity(count.min(MAX_SELECTORS));
        for _ in 0..count {
            let mut index = 0;
            while self.bits.bit()? {
                index += 1;
                if index >= groups {
                    return Err(invalid("bad selector"));
                }
            }
            if selectors.len() < MAX_SELECTORS {
                order[..=index].rotate_right(1);
                selectors.push(order[0]);
            }
        }
        Ok(selectors)
    }

    fn read_table(&mut self, alphabet: usize) -> Result<Huffman> {
        let mut length = self.bits.read(5)? as usize;
        let mut lengths = Vec::with_capacity(alphabet);
        for _ in 0..alphabet {
            loop {
                if !(1..=MAX_CODE_LENGTH).contains(&length) {
                    return Err(invalid("bad code length"));
                }
                if !self.bits.bit()? {
                    break;
                }
                if self.bits.bit()? {
                    length -= 1;
                } else {
                    length += 1;
                }
            }
            lengths.push(length as u8);
        }
        Ok(Huffman::new(&lengths))
    }

    /// The block as it is after the Burrows-Wheeler transform: the Huffman,
    /// run-length and move-to-front coding undone.
    fn read_transformed(&mut self) -> Result<Vec<u8>> {
        let mut recent = self.read_used_bytes()?;
        // The used bytes, the two run symbols and the end of the block, less
        // one because the first used byte needs no symbol of its own.
        let alphabet = recent.len() + 2;
        let end = alphabet - 1;
        let groups = self.bits.read(3)? as usize;
        if !(2..=MAX_GROUPS).contains(&groups) {
            return Err(invalid("bad number of Huffman tables"));
        }
        let selectors = self.read_selectors(groups)?;
        let tables = (0..groups)
            .map(|_| self.read_table(alphabet))
            .collect::<Result<Vec<_>>>()?;

        let mut block = Vec::new();
        let mut selectors = selectors.into_iter();
        let mut left_in_group = 0;
        let mut table = &tables[0];
        let mut run = 0;
        let mut run_digit = 1;
        loop {
            if left_in_group == 0 {
                let selector = selectors
                    .next()
                    .ok_or_else(|| invalid("out of selectors"))?;
                table = &tables[selector];
                left_in_group = GROUP_SIZE;
            }
            left_in_group -= 1;
            let symbol = table.decode(&mut self.bits)?;
            if symbol <= RUN_B {
                // A run length in bijective base 2: RUNA is 1, RUNB is 2.
                run += run_digit * (symbol + 1);
                run_digit *= 2;
                if run > MAX_BLOCK_SIZE {
                    return Err(invalid("block too large"));
                }
                continue;
            }
            if run > 0 {
                if block.len() + run > MAX_BLOCK_SIZE {
                    return Err(invalid("block too large"));
                }
                block.resize(block.len() + run, recent[0]);
                run = 0;
                run_digit = 1;
            }
            if symbol == end {
                return Ok(block);
            }
            let index = symbol - 1;
            if index >= recent.len() || block.len() >= MAX_BLOCK_SIZE {
                return Err(invalid("block too large or bad symbol"));
            }
            recent[..=index].rotate_right(1);
            block.push(recent[0]);
        }
    }

    /// Decodes the next block into `output`, or notes the end of the stream.
    fn next_block(&mut self) -> Result<()> {
        match self.bits.read(8)? {
            BLOCK_MARKER => {}
            END_MARKER => {
                self.finished = true;
                return Ok(());
            }
            _ => return Err(invalid("bad block marker")),
        }
        let origin = self.bits.read(24)? as usize;
        let block = self.read_transformed()?;
        if origin >= block.len() {
            return Err(invalid("bad origin pointer"));
        }

        // Invert the Burrows-Wheeler transform.
        let mut start = [0usize; 256];
        for &byte in &block {
            start[usize::from(byte)] += 1;
        }
        let mut total = 0;
        for slot in &mut start {
            total += std::mem::replace(slot, total);
        }
        let mut next = vec![0u32; block.len()];
        for (index, &byte) in (0u32..).zip(&block) {
            next[start[usize::from(byte)]] = index;
            start[usize::from(byte)] += 1;
        }

        // Undo the first run-length coding: after four equal bytes comes the
        // number of further repeats.
        self.output.clear();
        self.position = 0;
        let mut index = next[origin] as usize;
        let mut previous = 0;
        let mut repeats = 0;
        for _ in 0..block.len() {
            let byte = block[index];
            index = next[index] as usize;
            if repeats == 4 {
                self.output
                    .resize(self.output.len() + usize::from(byte), previous);
                repeats = 0;
                continue;
            }
            repeats = if repeats > 0 && byte == previous {
                repeats + 1
            } else {
                1
            };
            previous = byte;
            self.output.push(byte);
        }
        Ok(())
    }
}

impl<R: Read> Read for NsisBzip2Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        while self.position == self.output.len() && !self.finished && !buf.is_empty() {
            self.next_block()?;
        }
        let length = buf.len().min(self.output.len() - self.position);
        buf[..length].copy_from_slice(&self.output[self.position..self.position + length]);
        self.position += length;
        Ok(length)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use bzip2::{Compression, write::BzEncoder};

    use super::NsisBzip2Decoder;

    fn bits_of(bytes: &[u8]) -> Vec<bool> {
        bytes
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
            .collect()
    }

    /// The NSIS form of one standard bzip2 block for each part: the same
    /// coded data, without the header, magics and CRCs.
    fn nsis_stream(parts: &[&[u8]]) -> Vec<u8> {
        let end_magic = bits_of(&[0x17, 0x72, 0x45, 0x38, 0x50, 0x90]);
        let mut bits = Vec::new();
        for part in parts {
            let mut encoder = BzEncoder::new(Vec::new(), Compression::best());
            encoder.write_all(part).unwrap();
            let standard = bits_of(&encoder.finish().unwrap());
            // "BZh9", then the block magic, CRC and randomised bit.
            let body = 32 + 48 + 32 + 1;
            let end = standard
                .windows(end_magic.len())
                .rposition(|window| window == end_magic)
                .unwrap();
            bits.extend(bits_of(&[0x31]));
            bits.extend_from_slice(&standard[body..end]);
        }
        bits.extend(bits_of(&[0x17]));
        bits.chunks(8)
            .map(|chunk| {
                (0..8).fold(0, |byte, bit| {
                    byte << 1 | u8::from(chunk.get(bit) == Some(&true))
                })
            })
            .collect()
    }

    fn decode(stream: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        NsisBzip2Decoder::new(stream).read_to_end(&mut out)?;
        Ok(out)
    }

    /// Bytes without an obvious pattern, from a fixed seed.
    fn noise(length: usize) -> Vec<u8> {
        let mut state = 0x2545_F491_u32;
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn decodes_text_runs_and_noise() {
        let mut runs = Vec::new();
        for length in [1, 3, 4, 5, 8, 9, 258, 259, 260, 100_000] {
            runs.extend(std::iter::repeat_n(length as u8, length));
        }
        let text = b"Nullsoft Scriptable Install System ".repeat(500);
        let cases: [&[u8]; 5] = [b"a", b"banana", &text, &runs, &noise(200_000)];
        for data in cases {
            assert_eq!(decode(&nsis_stream(&[data])).unwrap(), data);
        }
    }

    #[test]
    fn decodes_several_blocks() {
        let second = noise(5_000);
        let stream = nsis_stream(&[b"first block ", &second]);
        let mut expected = b"first block ".to_vec();
        expected.extend_from_slice(&second);
        assert_eq!(decode(&stream).unwrap(), expected);
    }

    #[test]
    fn rejects_damaged_streams_without_panicking() {
        let stream = nsis_stream(&[&b"some installer data ".repeat(20)]);
        assert!(decode(b"BZh9").is_err());
        assert!(decode(&stream[..stream.len() / 2]).is_err());
        for index in 0..stream.len() {
            let mut damaged = stream.clone();
            damaged[index] ^= 0xA5;
            let _ = decode(&damaged);
        }
    }
}
