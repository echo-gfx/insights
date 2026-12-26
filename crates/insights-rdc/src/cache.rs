//! Persistent local disk cache for extracted RenderDoc replay results.

use std::fs;
use std::path::Path;

use insights_tools::cache::{self, FileFingerprint};

use crate::header::HeaderFingerprint;
use crate::replay::{REPLAY_SCHEMA_VERSION, ReplayCapture};

const OVERRIDE_ENV: &str = "INSIGHTS_RDC_CACHE_DIR";

/// Deterministic key combining schema version, canonical path, file size, mtime, and 4 KiB header hash.
pub fn cache_key(path: &Path, fingerprint: &HeaderFingerprint, include_counters: bool) -> String {
    let fp = FileFingerprint {
        size_bytes: fingerprint.metadata.file_size_bytes,
        mtime_nanos: fingerprint.mtime_nanos,
        header_hash: fingerprint.header_hash as u64,
    };
    cache::cache_key(
        REPLAY_SCHEMA_VERSION,
        path,
        &fp,
        &[u8::from(include_counters)],
        "json",
    )
}

pub fn load(key: &str) -> Option<ReplayCapture> {
    let path = cache::entry_path("rdc", Some(OVERRIDE_ENV), key)?;
    let data = fs::read(path).ok()?;
    let capture: ReplayCapture = serde_json::from_slice(&data).ok()?;
    (capture.schema_version == REPLAY_SCHEMA_VERSION).then_some(capture)
}

pub fn save(key: &str, capture: &ReplayCapture) {
    let Some(dest) = cache::entry_path("rdc", Some(OVERRIDE_ENV), key) else {
        return;
    };
    if let Ok(bytes) = serde_json::to_vec(capture) {
        let _ = cache::atomic_write_bytes(&dest, &bytes);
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
