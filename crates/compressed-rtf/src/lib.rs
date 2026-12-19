#![doc = include_str!("../README.md")]

use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use std::io::{self, Cursor, Write};
use thiserror::Error;

mod crc;
mod dictionary;

use dictionary::{DictionaryReference, TokenDictionary};

#[derive(Error, Debug)]
pub enum Error {
    #[error("IO error: {0:?}")]
    IoError(#[from] io::Error),
    #[error("COMPSIZE mismatch: {0}")]
    CompressedSizeMismatch(u32),
    #[error("COMPRESSED CRC mismatch: 0x{0:08X}")]
    CompressedCrcMismatch(u32),
    #[error("Invalid COMPTYPE: 0x{0:08X}")]
    InvalidCompressionType(u32),
    #[error("Dictionary reference error: {0:?}")]
    DictionaryError(#[from] dictionary::Error),
    #[error("Invalid ASCII RTF content")]
    InvalidAsciiRtf,
    #[error("COMPRESSED RTF too large: {0}")]
    CompressedRtfTooLarge(usize),
    #[error("UNCOMPRESSED RTF too large: {0}")]
    UncompressedRtfTooLarge(usize),
}

pub type Result<T> = std::result::Result<T, Error>;

const COMPRESSED: u32 = 0x75465A4C;
const UNCOMPRESSED: u32 = 0x414C454D;

pub fn decompress_rtf(data: &[u8]) -> Result<String> {
    let total_size = data.len();
    let header = data.get(..16).ok_or_else(|| {
        Error::IoError(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "compressed RTF header too short",
        ))
    })?;
    let mut cursor = Cursor::new(header);
    let compressed_size = cursor.read_u32::<LittleEndian>()?;

    if (compressed_size as usize).checked_add(size_of_val(&compressed_size)) != Some(total_size) {
        return Err(Error::CompressedSizeMismatch(compressed_size));
    }

    let raw_size = cursor.read_u32::<LittleEndian>()?;
    let compression_type = cursor.read_u32::<LittleEndian>()?;
    let crc = cursor.read_u32::<LittleEndian>()?;

    match compression_type {
        COMPRESSED => {
            let compressed_crc = crc::calculate_crc(0, &data[16..]);
            if crc != compressed_crc {
                return Err(Error::CompressedCrcMismatch(crc));
            }

            let mut dictionary = TokenDictionary::default();
            // Cap initial pre-allocation so a malformed raw_size header cannot trigger OOM.
            const MAX_INITIAL_CAPACITY: usize = 64 * 1024 * 1024;
            let initial_cap = (raw_size as usize)
                .min(data.len().saturating_mul(16))
                .min(MAX_INITIAL_CAPACITY);
            let mut output = Vec::with_capacity(initial_cap);

            let mut cursor = Cursor::new(&data[16..]);
            'decompress: while let Ok(control) = cursor.read_u8() {
                for i in 0..8 {
                    let bit = control & (0x01 << i);
                    if bit == 0 {
                        let Ok(byte) = cursor.read_u8() else {
                            break 'decompress;
                        };
                        output.push(byte);
                        dictionary.write_byte(byte);
                    } else {
                        let reference = DictionaryReference::read(&mut cursor)?;
                        let Some(mut reference) = dictionary.read_reference(reference) else {
                            break 'decompress;
                        };
                        output.append(&mut reference);
                    }
                }
            }

            Ok(string_from_ascii(&output))
        }
        UNCOMPRESSED => {
            let end = (raw_size as usize).checked_add(16).ok_or_else(|| {
                Error::IoError(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "uncompressed RTF size overflow",
                ))
            })?;
            let payload = data.get(16..end).ok_or_else(|| {
                Error::IoError(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "uncompressed RTF payload truncated",
                ))
            })?;
            Ok(string_from_ascii(payload))
        }
        invalid => Err(Error::InvalidCompressionType(invalid)),
    }
}

/// Windows-1252 mapping for bytes `0x80..=0x9F` (undefined slots use `'\u{FFFD}'`).
const CP1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

fn string_from_ascii(data: &[u8]) -> String {
    data.iter()
        .copied()
        .take_while(|b| *b != 0)
        .map(|b| match b {
            0x80..=0x9F => CP1252_80_9F[(b - 0x80) as usize],
            other => char::from(other),
        })
        .collect()
}

fn convert_to_ascii(rtf: &str) -> Result<Vec<u8>> {
    rtf.encode_utf16()
        .map(|ch| u8::try_from(ch).map_err(|_| Error::InvalidAsciiRtf))
        .collect()
}

pub fn compress_rtf(rtf: &str) -> Result<Vec<u8>> {
    let data = convert_to_ascii(rtf)?;
    if data.len() > u32::MAX as usize - 12 {
        return Err(Error::UncompressedRtfTooLarge(data.len()));
    }

    let mut output = Cursor::new(Vec::with_capacity(data.len() + 16));
    output.write_all(&[0_u8; 16])?;

    let mut read_offset = 0;
    let mut dictionary = TokenDictionary::default();
    let mut control = 0;
    let mut run_buffer = [0_u8; 16];
    let mut run_length = 0;

    'runs: while read_offset <= data.len() {
        let mut cursor = Cursor::new(run_buffer.as_mut_slice());

        control = 0;
        run_length = 0;

        for i in 0..8 {
            if read_offset >= data.len() {
                dictionary.final_reference().write(&mut cursor)?;
                control |= 0x01 << i;
                run_length += 2;
                break 'runs;
            }

            match dictionary.find_longest_match(&data[read_offset..])? {
                Some(best_match) => {
                    best_match.write(&mut cursor)?;
                    let best_match_length = best_match.length() as usize;
                    read_offset += best_match_length;
                    control |= 0x01 << i;
                    run_length += 2;
                }
                None => {
                    let byte = data[read_offset];
                    cursor.write_u8(byte)?;
                    read_offset += 1;
                    run_length += 1;
                }
            }
        }

        output.write_u8(control)?;
        output.write_all(&run_buffer[..run_length])?;
        run_length = 0;
    }

    if run_length > 0 {
        output.write_u8(control)?;
        output.write_all(&run_buffer[..run_length])?;
    }

    let mut output = output.into_inner();
    if output.len() > u32::MAX as usize - 12 {
        return Err(Error::CompressedRtfTooLarge(output.len()));
    }
    let compressed_size = output.len() as u32;
    let compressed_size = compressed_size - size_of_val(&compressed_size) as u32;
    let raw_size = data.len() as u32;
    let compression_type = COMPRESSED;
    let crc = crc::calculate_crc(0, &output[16..]);

    let mut header = Cursor::new(&mut output[..16]);
    header.write_u32::<LittleEndian>(compressed_size)?;
    header.write_u32::<LittleEndian>(raw_size)?;
    header.write_u32::<LittleEndian>(compression_type)?;
    header.write_u32::<LittleEndian>(crc)?;

    Ok(output)
}

pub fn encode_rtf(rtf: &str) -> Result<Vec<u8>> {
    let data = convert_to_ascii(rtf)?;
    if data.len() > u32::MAX as usize - 12 {
        return Err(Error::UncompressedRtfTooLarge(data.len()));
    }
    let raw_size = data.len() as u32;
    let compressed_size = raw_size + 12;
    let compression_type = UNCOMPRESSED;
    let crc = 0;

    let mut cursor = Cursor::new(Vec::with_capacity(raw_size as usize + 16));
    cursor.write_u32::<LittleEndian>(compressed_size)?;
    cursor.write_u32::<LittleEndian>(raw_size)?;
    cursor.write_u32::<LittleEndian>(compression_type)?;
    cursor.write_u32::<LittleEndian>(crc)?;
    cursor.write_all(&data)?;

    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPRESSED_SIMPLE_RTF: &[u8] = &[
        0x2d, 0x00, 0x00, 0x00, 0x2b, 0x00, 0x00, 0x00, 0x4c, 0x5a, 0x46, 0x75, 0xf1, 0xc5, 0xc7,
        0xa7, 0x03, 0x00, 0x0a, 0x00, 0x72, 0x63, 0x70, 0x67, 0x31, 0x32, 0x35, 0x42, 0x32, 0x0a,
        0xf3, 0x20, 0x68, 0x65, 0x6c, 0x09, 0x00, 0x20, 0x62, 0x77, 0x05, 0xb0, 0x6c, 0x64, 0x7d,
        0x0a, 0x80, 0x0f, 0xa0,
    ];

    const UNCOMPRESSED_SIMPLE_RTF: &str = "{\\rtf1\\ansi\\ansicpg1252\\pard hello world}\r\n";

    /// [Example 1: Simple Compressed RTF](https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-oxrtfcp/029bff74-8c00-402e-ac2b-0210a5f57371)
    #[test]
    fn test_decompress_simple_rtf() {
        let rtf = decompress_rtf(COMPRESSED_SIMPLE_RTF).unwrap();
        assert_eq!(rtf, UNCOMPRESSED_SIMPLE_RTF);
    }

    /// [Example 1: Simple RTF](https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-oxrtfcp/ba662823-d47a-4db3-ad45-a368a82acc90)
    #[test]
    fn test_compress_simple_rtf() {
        let compressed = compress_rtf(UNCOMPRESSED_SIMPLE_RTF).unwrap();
        assert_eq!(&compressed, COMPRESSED_SIMPLE_RTF);
    }

    const COMPRESSED_CROSSING_WRITE_RTF: &[u8] = &[
        0x1a, 0x00, 0x00, 0x00, 0x1c, 0x00, 0x00, 0x00, 0x4c, 0x5a, 0x46, 0x75, 0xe2, 0xd4, 0x4b,
        0x51, 0x41, 0x00, 0x04, 0x20, 0x57, 0x58, 0x59, 0x5a, 0x0d, 0x6e, 0x7d, 0x01, 0x0e, 0xb0,
    ];

    const UNCOMPRESSED_CROSSING_WRITE_RTF: &str = "{\\rtf1 WXYZWXYZWXYZWXYZWXYZ}";

    /// [Example 2: Reading a Token from the Dictionary that Crosses WritePosition](https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-oxrtfcp/421a2da5-7752-4985-8981-0f19f1e5b687)
    #[test]
    fn test_decompress_crossing_write_rtf() {
        let rtf = decompress_rtf(COMPRESSED_CROSSING_WRITE_RTF).unwrap();
        assert_eq!(rtf, UNCOMPRESSED_CROSSING_WRITE_RTF);
    }

    /// [Example 2: Compressing with Tokens that Cross WritePosition](https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-oxrtfcp/59eb3a35-6ee1-4a08-93b9-b9f4a7e3a0ca)
    #[test]
    fn test_compress_crossing_write_rtf() {
        let compressed = compress_rtf(UNCOMPRESSED_CROSSING_WRITE_RTF).unwrap();
        assert_eq!(&compressed, COMPRESSED_CROSSING_WRITE_RTF);
    }

    #[test]
    fn test_decompress_short_header_returns_error() {
        assert!(decompress_rtf(&[]).is_err());
        assert!(decompress_rtf(&[0u8; 15]).is_err());
    }

    #[test]
    fn test_decompress_truncated_uncompressed_returns_error() {
        // compressed_size = 12 (total = 16), raw_size = 100 (exceeds buffer), COMPTYPE = UNCOMPRESSED
        let mut data = Vec::new();
        data.extend_from_slice(&12u32.to_le_bytes());
        data.extend_from_slice(&100u32.to_le_bytes());
        data.extend_from_slice(&UNCOMPRESSED.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        assert!(decompress_rtf(&data).is_err());
    }

    #[test]
    fn test_decompress_huge_raw_size_does_not_oom() {
        let payload = b"";
        let compressed_size = (12 + payload.len()) as u32;
        let crc = crc::calculate_crc(0, payload);
        let mut data = Vec::new();
        data.extend_from_slice(&compressed_size.to_le_bytes());
        data.extend_from_slice(&u32::MAX.to_le_bytes());
        data.extend_from_slice(&COMPRESSED.to_le_bytes());
        data.extend_from_slice(&crc.to_le_bytes());
        data.extend_from_slice(payload);
        assert_eq!(decompress_rtf(&data).unwrap(), "");
    }

    #[test]
    fn test_string_from_ascii_decodes_cp1252() {
        assert_eq!(
            string_from_ascii(&[0x93, b'h', b'i', 0x94, 0x97, 0x80]),
            "\u{201C}hi\u{201D}\u{2014}\u{20AC}"
        );
    }
}
