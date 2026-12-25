//! Persistent local disk cache for extracted RenderDoc replay results.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::header::HeaderFingerprint;
use crate::replay::{REPLAY_SCHEMA_VERSION, ReplayCapture};

/// Resolve the cache directory (`INSIGHTS_RDC_CACHE_DIR` overrides system cache dir).
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(override_dir) = env::var_os("INSIGHTS_RDC_CACHE_DIR") {
        let p = PathBuf::from(override_dir);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    let base = env::var_os("XDG_CACHE_HOME")
        .or_else(|| env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("echo-insights").join("rdc"))
}

/// Deterministic key combining schema version, canonical path, file size, mtime, and 4 KiB header hash.
pub fn cache_key(path: &Path, fingerprint: &HeaderFingerprint, include_counters: bool) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path_str = canonical.to_string_lossy();
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u128::from(b);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    feed(&REPLAY_SCHEMA_VERSION.to_le_bytes());
    feed(&[u8::from(include_counters)]);
    feed(path_str.as_bytes());
    feed(&[0xff]);
    feed(&fingerprint.metadata.file_size_bytes.to_le_bytes());
    feed(&fingerprint.mtime_nanos.to_le_bytes());
    feed(&fingerprint.header_hash.to_le_bytes());
    format!("v{REPLAY_SCHEMA_VERSION}-{hash:032x}.json")
}

pub fn load(key: &str) -> Option<ReplayCapture> {
    let dir = cache_dir()?;
    let path = dir.join(key);
    let data = fs::read(path).ok()?;
    let capture: ReplayCapture = serde_json::from_slice(&data).ok()?;
    (capture.schema_version == REPLAY_SCHEMA_VERSION).then_some(capture)
}

pub fn save(key: &str, capture: &ReplayCapture) {
    let Some(dir) = cache_dir() else {
        return;
    };
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(capture) else {
        return;
    };
    let Ok(mut tmp) = tempfile::NamedTempFile::new_in(&dir) else {
        return;
    };
    if tmp.write_all(&bytes).is_ok() && tmp.as_file().sync_all().is_ok() {
        let _ = tmp.persist(dir.join(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::RdcMetadata;

    #[test]
    fn cache_key_changes_when_fingerprint_or_options_change() {
        let fp1 = HeaderFingerprint {
            metadata: RdcMetadata {
                file_size_bytes: 1024,
                header_version: Some(258),
                renderdoc_version: Some("v1.34".into()),
                thumbnail_size: None,
            },
            mtime_nanos: 100,
            header_hash: 0xdeadbeef,
        };
        let mut fp2 = fp1.clone();
        fp2.mtime_nanos = 200;
        let k1 = cache_key(Path::new("/tmp/a.rdc"), &fp1, true);
        let k2 = cache_key(Path::new("/tmp/a.rdc"), &fp2, true);
        let k3 = cache_key(Path::new("/tmp/a.rdc"), &fp1, false);
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
    }
}
