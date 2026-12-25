//! Lightweight RenderDoc capture header reading and fingerprinting.
//!
//! Reads only the fixed binary header (at most 4 KiB) without loading multi-gigabyte
//! capture payloads into memory or invoking RenderDoc replay.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use thiserror::Error;

const RDC_MAGIC: &[u8; 4] = b"RDOC";
const MAX_HEADER_BYTES: usize = 4096;
const VERSION_STRING_OFFSET: usize = 16;
const VERSION_STRING_END: usize = 32;

#[derive(Debug, Error)]
pub enum RdcError {
    #[error("failed to read RenderDoc capture: {0}")]
    Io(#[from] std::io::Error),
    #[error("RenderDoc capture is too small to contain an RDC header")]
    TooSmall,
    #[error("invalid RenderDoc header or thumbnail length")]
    InvalidLength,
    #[error("invalid RenderDoc capture magic {0:?}")]
    InvalidMagic([u8; 4]),
}

/// Verified container-level metadata extracted strictly from the binary `RDOC` header.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RdcMetadata {
    pub file_size_bytes: u64,
    pub header_version: Option<u32>,
    pub renderdoc_version: Option<String>,
    pub thumbnail_size: Option<(u16, u16)>,
}

/// Fast fingerprint for cache invalidation without hashing multi-gigabyte payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderFingerprint {
    pub metadata: RdcMetadata,
    pub mtime_nanos: u128,
    pub header_hash: u128,
}

/// Reads only the first 4 KiB of an `.rdc` file so multi-gigabyte captures open instantaneously.
pub fn scan_path(path: &Path) -> Result<RdcMetadata, RdcError> {
    Ok(fingerprint_path(path)?.metadata)
}

pub fn fingerprint_path(path: &Path) -> Result<HeaderFingerprint, RdcError> {
    let file = File::open(path)?;
    let fs_meta = file.metadata()?;
    let file_size_bytes = fs_meta.len();
    let mtime_nanos = fs_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let mut header_buf = Vec::with_capacity((file_size_bytes as usize).min(MAX_HEADER_BYTES));
    file.take(MAX_HEADER_BYTES as u64)
        .read_to_end(&mut header_buf)?;
    let mut metadata = parse_header(&header_buf, file_size_bytes)?;
    metadata.file_size_bytes = file_size_bytes;
    let header_hash = fnv1a_128(&header_buf);
    Ok(HeaderFingerprint {
        metadata,
        mtime_nanos,
        header_hash,
    })
}

pub fn scan_bytes(bytes: &[u8]) -> Result<RdcMetadata, RdcError> {
    parse_header(bytes, bytes.len() as u64)
}

fn fnv1a_128(bytes: &[u8]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn parse_header(bytes: &[u8], file_size: u64) -> Result<RdcMetadata, RdcError> {
    if bytes.len() < RDC_MAGIC.len() {
        return Err(RdcError::TooSmall);
    }
    let mut magic = [0; 4];
    magic.copy_from_slice(&bytes[..4]);
    if &magic != RDC_MAGIC {
        return Err(RdcError::InvalidMagic(magic));
    }

    if bytes.len() < VERSION_STRING_END {
        return Err(RdcError::TooSmall);
    }
    if bytes[4..8] != [0; 4] {
        return Err(RdcError::InvalidMagic(magic));
    }
    let header_version = Some(u32::from_le_bytes(bytes[8..12].try_into().unwrap()));
    let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as u64;
    if length < 32 || length > file_size {
        return Err(RdcError::InvalidLength);
    }
    let mut thumbnail_size = None;
    if length >= 40 && bytes.len() >= 40 {
        let w = u16::from_le_bytes(bytes[32..34].try_into().unwrap());
        let h = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
        let len = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as u64;
        if len + 40 > length {
            return Err(RdcError::InvalidLength);
        }
        if len > 0 && w > 0 && h > 0 {
            thumbnail_size = Some((w, h));
        }
    }
    let renderdoc_version = extract_header_version_string(bytes);

    Ok(RdcMetadata {
        file_size_bytes: bytes.len() as u64,
        header_version,
        renderdoc_version,
        thumbnail_size,
    })
}

fn extract_header_version_string(bytes: &[u8]) -> Option<String> {
    if bytes.len() < VERSION_STRING_END {
        return None;
    }
    let field = &bytes[VERSION_STRING_OFFSET..VERSION_STRING_END];
    let nul_pos = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let slice = &field[..nul_pos];
    if slice.is_empty() || !slice.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return None;
    }
    Some(String::from_utf8_lossy(slice).into_owned())
}

/// Load the embedded JPEG only on demand. No replay or driver is required.
pub fn thumbnail(path: &Path) -> Result<Option<Vec<u8>>, RdcError> {
    let mut file = File::open(path)?;
    let mut header = [0; 40];
    if file.metadata()?.len() < 40 {
        scan_path(path)?;
        return Ok(None);
    }
    file.read_exact(&mut header)?;
    if parse_header(&header, file.metadata()?.len())?
        .thumbnail_size
        .is_none()
    {
        return Ok(None);
    }
    let size = u32::from_le_bytes(header[36..40].try_into().unwrap()) as usize;
    if size > 16 * 1024 * 1024 {
        return Err(RdcError::InvalidLength);
    }
    let mut jpeg = vec![0; size];
    file.read_exact(&mut jpeg)?;
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return Err(RdcError::InvalidLength);
    }
    Ok(Some(jpeg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_thumbnail_bounds_and_loads_jpeg_on_demand() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let mut b = vec![0; 44];
        b[..4].copy_from_slice(b"RDOC");
        b[8..12].copy_from_slice(&258_u32.to_le_bytes());
        b[12..16].copy_from_slice(&44_u32.to_le_bytes());
        b[32..34].copy_from_slice(&64_u16.to_le_bytes());
        b[34..36].copy_from_slice(&32_u16.to_le_bytes());
        b[36..40].copy_from_slice(&4_u32.to_le_bytes());
        b[40..].copy_from_slice(&[255, 216, 255, 217]);
        std::fs::write(f.path(), &b).unwrap();
        assert_eq!(scan_path(f.path()).unwrap().thumbnail_size, Some((64, 32)));
        assert_eq!(thumbnail(f.path()).unwrap().unwrap(), b[40..]);
        b[36] = 5;
        assert!(matches!(scan_bytes(&b), Err(RdcError::InvalidLength)));
    }

    #[test]
    fn parses_standard_rdoc_binary_header() {
        let mut bytes = b"RDOC\0\0\0\0".to_vec();
        bytes.extend_from_slice(&0x0102_u32.to_le_bytes());
        bytes.extend_from_slice(&32_u32.to_le_bytes());
        let mut version = [0_u8; 16];
        version[..5].copy_from_slice(b"v1.34");
        bytes.extend_from_slice(&version);

        let metadata = scan_bytes(&bytes).unwrap();
        assert_eq!(metadata.file_size_bytes, bytes.len() as u64);
        assert_eq!(metadata.header_version, Some(0x0102));
        assert_eq!(metadata.renderdoc_version.as_deref(), Some("v1.34"));
    }

    #[test]
    fn leaves_version_none_when_header_field_is_binary() {
        let mut bytes = b"RDOC\0\0\0\0".to_vec();
        bytes.extend_from_slice(&0x0100_u32.to_le_bytes());
        bytes.extend_from_slice(&32_u32.to_le_bytes());
        bytes.extend_from_slice(&[0xff; 16]);

        let metadata = scan_bytes(&bytes).unwrap();
        assert_eq!(metadata.header_version, Some(0x0100));
        assert_eq!(metadata.renderdoc_version, None);
    }

    #[test]
    fn rejects_non_rdc_data() {
        assert!(matches!(
            scan_bytes(b"not an rdc"),
            Err(RdcError::InvalidMagic(_))
        ));
    }
}
