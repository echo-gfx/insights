//! Shared file-fingerprint disk cache helpers for external CLI converters and replay backends.

use crate::storage::Location;
use std::collections::BTreeSet;
#[cfg(test)]
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const FNV_OFFSET_64: u64 = 0xcbf29ce484222325;
const FNV_PRIME_64: u64 = 0x100000001b3;
const FNV_OFFSET_128: u128 = 0x6c62272e07bb014262b821756295c58d;
const FNV_PRIME_128: u128 = 0x0000000001000000000000000000013b;

/// Lightweight file fingerprint combining size, modification timestamp, and 4 KiB header hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileFingerprint {
    pub size_bytes: u64,
    pub mtime_nanos: u128,
    pub header_hash: u64,
}

impl FileFingerprint {
    pub fn from_path(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        let size_bytes = meta.len();
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut sample = [0_u8; 4096];
        let n = file.read(&mut sample)?;
        let mut hash = FNV_OFFSET_64;
        for &b in &sample[..n] {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(FNV_PRIME_64);
        }
        Ok(Self {
            size_bytes,
            mtime_nanos,
            header_hash: hash,
        })
    }
}

/// Resolve a namespaced cache directory (`override_env` takes precedence when non-empty).
pub fn namespace_dir(namespace: &str, override_env: Option<&str>) -> Option<PathBuf> {
    override_env
        .and_then(crate::paths::non_empty_env)
        .or_else(|| Some(Location::DecodeCache.directory()?.join(namespace)))
}

/// Keep large converter/replay outputs on the cache volume, including for
/// uncached runs. A read-only or disconnected cache must not prevent decoding.
pub fn staging_dir(namespace: &str, override_env: Option<&str>) -> io::Result<tempfile::TempDir> {
    if let Some(dir) = namespace_dir(namespace, override_env)
        && fs::create_dir_all(&dir).is_ok()
        && let Ok(temp) = tempfile::tempdir_in(dir)
    {
        return Ok(temp);
    }
    tempfile::tempdir()
}

/// Deterministic cache filename combining schema version, canonical path, fingerprint, and variant bytes.
pub fn cache_key(
    schema_version: u32,
    path: &Path,
    fingerprint: &FileFingerprint,
    variant: &[u8],
    extension: &str,
) -> String {
    let canonical = crate::canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let path_str = canonical.to_string_lossy();
    let mut hash = FNV_OFFSET_128;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u128::from(b);
            hash = hash.wrapping_mul(FNV_PRIME_128);
        }
    };
    feed(&schema_version.to_le_bytes());
    feed(variant);
    feed(&[0xfe]);
    feed(path_str.as_bytes());
    feed(&[0xff]);
    feed(&fingerprint.size_bytes.to_le_bytes());
    feed(&fingerprint.mtime_nanos.to_le_bytes());
    feed(&fingerprint.header_hash.to_le_bytes());
    let ext = extension.trim_start_matches('.');
    if ext.is_empty() {
        format!("v{schema_version}-{hash:032x}")
    } else {
        format!("v{schema_version}-{hash:032x}.{ext}")
    }
}

/// Compute the full cached file path for a given namespace and key.
pub fn entry_path(namespace: &str, override_env: Option<&str>, key: &str) -> Option<PathBuf> {
    Some(namespace_dir(namespace, override_env)?.join(key))
}

/// Build a cache-variant byte token for an external tool binary (canonical path + size + mtime)
/// so in-place tool upgrades automatically invalidate previously cached decode outputs.
pub fn tool_variant(tool_exe: &Path) -> Vec<u8> {
    tool_variant_with(tool_exe, &[])
}

/// Like [`tool_variant`], appending an extra caller-defined discriminator (e.g. subcommand or flags).
pub fn tool_variant_with(tool_exe: &Path, extra: &[u8]) -> Vec<u8> {
    let canonical = crate::canonical_path(tool_exe).unwrap_or_else(|_| tool_exe.to_path_buf());
    let mut out = Vec::with_capacity(canonical.as_os_str().len() + extra.len() + 32);
    out.extend_from_slice(canonical.as_os_str().as_encoded_bytes());
    out.push(0xfd);
    if let Ok(meta) = fs::metadata(&canonical) {
        out.extend_from_slice(&meta.len().to_le_bytes());
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        out.extend_from_slice(&mtime.to_le_bytes());
    }
    if !extra.is_empty() {
        out.push(0xfc);
        out.extend_from_slice(extra);
    }
    out
}

/// Handle to either a persisted cached file or a staged temporary artifact kept alive until drop.
pub struct CachedFile {
    path: PathBuf,
    _temp_dir: Option<tempfile::TempDir>,
}

impl CachedFile {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Look up a non-empty cached artifact or build it into a staging file and atomically promote it.
///
/// Guarantees:
/// - Never serves a 0-byte cached file.
/// - If `promote_file` fails (e.g. read-only cache dir), cleanly returns the staged file instead
///   of falling back to a stale or missing cache entry.
pub fn get_or_build_file<E, F>(
    namespace: &str,
    override_env: Option<&str>,
    key: &str,
    staged_name: &str,
    use_cache: bool,
    build: F,
) -> Result<CachedFile, E>
where
    F: FnOnce(&Path) -> Result<(), E>,
    E: From<io::Error>,
{
    let cached = entry_path(namespace, override_env, key);
    if use_cache
        && let Some(dest) = cached.as_deref()
        && dest.is_file()
        && dest.metadata().is_ok_and(|m| m.len() > 0)
    {
        return Ok(CachedFile {
            path: dest.to_path_buf(),
            _temp_dir: None,
        });
    }

    let temp_dir = staging_dir(namespace, override_env)?;
    let staged = temp_dir.path().join(staged_name);
    build(&staged)?;

    if !staged.is_file() || staged.metadata().is_ok_and(|m| m.len() == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "converter produced missing or empty output at {}",
                staged.display()
            ),
        )
        .into());
    }

    if use_cache
        && let Some(dest) = cached.as_deref()
        && promote_file(&staged, dest).is_ok()
    {
        return Ok(CachedFile {
            path: dest.to_path_buf(),
            _temp_dir: None,
        });
    }

    Ok(CachedFile {
        path: staged,
        _temp_dir: Some(temp_dir),
    })
}

/// Atomically persist raw bytes to `dest` via a sibling temporary file.
pub fn atomic_write_bytes(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cache path has no parent"))?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dest).map_err(|e| e.error)?;
    Ok(())
}

/// Supported decode/replay cache directories. These never include downloaded tools.
pub const DECODE_CACHE_NAMESPACES: &[&str] = &[
    "perfetto",
    "nsys",
    "utrace",
    "pix",
    "pix-timing",
    "tracy",
    "jfr",
    "ngfx",
    "etl",
    "rdc",
];

fn format_override(namespace: &str) -> Option<PathBuf> {
    // The PIX exporter and timing worker share a single override.
    let format = if namespace == "pix-timing" {
        "pix"
    } else {
        namespace
    };
    crate::paths::non_empty_env(&format!(
        "INSIGHTS_{}_CACHE_DIR",
        format.to_ascii_uppercase()
    ))
}

/// Aggregate size summary for Echo Insights' on-disk decode and replay caches.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CacheStats {
    pub files: usize,
    pub bytes: u64,
    pub root: Option<PathBuf>,
}

// User-selected directories can contain unrelated files. Only flat, regular
// files matching cache_key are ours, never subtrees or the legacy tools folder.
fn is_cache_key(name: &str, extension: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let Some((version, hash)) = stem.strip_prefix('v').and_then(|s| s.split_once('-')) else {
        return false;
    };
    ext == extension
        && !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_digit())
        && hash.len() == 32
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Clone, Copy)]
enum Scan {
    Root,
    Effective,
    Moving,
}

fn visit(
    root: Option<&Path>,
    scan: Scan,
    mut action: impl FnMut(&Path, u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    let mut first_error = None;
    for &namespace in DECODE_CACHE_NAMESPACES {
        let dir = match (scan, format_override(namespace)) {
            (Scan::Moving, Some(_)) => continue,
            (Scan::Effective, Some(override_dir)) => override_dir,
            _ => match root {
                Some(root) => root.join(namespace),
                None => continue,
            },
        };
        let extension = match namespace {
            "perfetto" | "nsys" => "sqlite",
            "pix" | "utrace" | "tracy" | "etl" => "csv",
            _ => "json",
        };
        let mut scan_dir = || -> io::Result<()> {
            if !crate::paths::is_plain_dir(&dir.symlink_metadata()?)
                || !seen.insert((crate::canonical_path(&dir)?, extension))
            {
                return Ok(());
            }
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                if !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| is_cache_key(s, extension))
                {
                    continue;
                }
                let meta = entry.metadata()?;
                if meta.is_file() && !crate::paths::is_link(&meta) {
                    action(&entry.path(), meta.len())?;
                }
            }
            Ok(())
        };
        // One missing or unreadable override should not hide all other formats.
        if let Err(e) = scan_dir()
            && e.kind() != io::ErrorKind::NotFound
        {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn inspect(root: Option<PathBuf>, scan: Scan, clear: bool) -> io::Result<CacheStats> {
    let mut stats = CacheStats::default();
    let result = visit(root.as_deref(), scan, |file, len| {
        if clear {
            fs::remove_file(file)?;
        }
        stats.files += 1;
        stats.bytes = stats.bytes.saturating_add(len);
        Ok(())
    });
    if clear {
        result?;
    }
    stats.root = root;
    Ok(stats)
}

pub fn stats_for_root(root: &Path) -> CacheStats {
    inspect(Some(root.to_owned()), Scan::Root, false).unwrap_or_default()
}

/// Include per-format overrides in both the GUI and CLI totals.
pub fn decode_cache_stats() -> CacheStats {
    inspect(Location::DecodeCache.directory(), Scan::Effective, false).unwrap_or_default()
}

pub fn clear_decode_caches_in(root: &Path) -> io::Result<CacheStats> {
    inspect(Some(root.to_owned()), Scan::Root, true)
}

pub fn clear_decode_caches() -> io::Result<CacheStats> {
    inspect(Location::DecodeCache.directory(), Scan::Effective, true)
}

pub(crate) fn movable_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    visit(Some(root), Scan::Moving, |path, _| {
        files.push(path.strip_prefix(root).unwrap().to_owned());
        Ok(())
    })?;
    Ok(files)
}

/// Atomically promote an already-populated file in `temp_path` into `dest`
/// (copies + syncs if across filesystems).
pub fn promote_file(temp_path: &Path, dest: &Path) -> io::Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cache path has no parent"))?;
    fs::create_dir_all(parent)?;
    if fs::rename(temp_path, dest).is_ok() {
        return Ok(());
    }
    let mut src = File::open(temp_path)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut src, &mut tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dest).map_err(|e| e.error)?;
    let _ = fs::remove_file(temp_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_and_key_track_content_and_variant_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.bin");
        fs::write(&file, b"hello world").unwrap();
        let fp1 = FileFingerprint::from_path(&file).unwrap();
        let k1 = cache_key(1, &file, &fp1, b"a", "sqlite");
        let k2 = cache_key(1, &file, &fp1, b"b", "sqlite");
        assert_ne!(k1, k2);
        assert!(k1.ends_with(".sqlite"));

        fs::write(&file, b"hello world!").unwrap();
        let fp2 = FileFingerprint::from_path(&file).unwrap();
        assert_ne!(fp1, fp2);
        let k3 = cache_key(1, &file, &fp2, b"a", "sqlite");
        assert_ne!(k1, k3);
    }

    #[test]
    fn atomic_write_and_promote_create_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("nested").join("entry.csv");
        atomic_write_bytes(&dest, b"a,b\n1,2\n").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"a,b\n1,2\n");

        let src = dir.path().join("staged.csv");
        fs::write(&src, b"x,y\n3,4\n").unwrap();
        promote_file(&src, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"x,y\n3,4\n");
    }

    #[test]
    fn decode_cache_stats_and_clear_preserve_managed_tools() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        atomic_write_bytes(
            &root
                .join("perfetto")
                .join("v1-0123456789abcdef0123456789abcdef.sqlite"),
            b"123456",
        )
        .unwrap();
        atomic_write_bytes(
            &root
                .join("etl")
                .join("v2-0123456789abcdef0123456789abcdef.csv"),
            b"1234",
        )
        .unwrap();
        atomic_write_bytes(&root.join("tools").join("trace_processor_shell"), b"binary").unwrap();

        let unrelated = [
            "perfetto/recording.sqlite",
            "perfetto/v1-0123456789abcdef0123456789abcdef.json",
            "etl/nested/v2-0123456789abcdef0123456789abcdef.csv",
            "etl/v1-sample.csv",
        ];
        for name in unrelated {
            atomic_write_bytes(&root.join(name), b"keep").unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(root.join("perfetto"), root.join("nsys")).unwrap();
            symlink(
                root.join(unrelated[0]),
                root.join("etl/v1-abcdef1234567890abcdef1234567890.csv"),
            )
            .unwrap();
        }
        let stats = stats_for_root(root);
        assert_eq!(stats.files, 2);
        assert_eq!(stats.bytes, 10);

        let cleared = clear_decode_caches_in(root).unwrap();
        assert_eq!(cleared.files, 2);
        assert_eq!(cleared.bytes, 10);
        assert_eq!(stats_for_root(root).files, 0);
        for name in unrelated {
            assert_eq!(fs::read(root.join(name)).unwrap(), b"keep");
        }
        #[cfg(unix)]
        assert!(
            root.join("etl/v1-abcdef1234567890abcdef1234567890.csv")
                .is_symlink()
        );
        assert!(root.join("tools").join("trace_processor_shell").is_file());
    }

    #[test]
    fn tool_variant_tracks_in_place_binary_updates() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("converter");
        fs::write(&tool, b"v1").unwrap();
        let v1 = tool_variant(&tool);
        fs::write(&tool, b"v2-longer").unwrap();
        let v2 = tool_variant(&tool);
        assert_ne!(v1, v2);
        assert_ne!(
            tool_variant_with(&tool, b"a"),
            tool_variant_with(&tool, b"b")
        );
    }

    #[test]
    fn get_or_build_file_caches_and_ignores_zero_byte_entries() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let key = "v1-test.csv";
        // Seed a corrupt 0-byte file at the cache destination; it must be bypassed and overwritten.
        fs::write(cache_dir.join(key), b"").unwrap();

        let env_var = "INSIGHTS_TEST_GET_OR_BUILD_CACHE_DIR";
        // SAFETY: unique test-only env var name.
        unsafe { env::set_var(env_var, &cache_dir) };

        let mut builds = 0usize;
        let first = get_or_build_file::<io::Error, _>(
            "test",
            Some(env_var),
            key,
            "out.csv",
            true,
            |staged| {
                builds += 1;
                fs::write(staged, b"ok,1\n")
            },
        )
        .unwrap();
        assert_eq!(builds, 1);
        assert_eq!(fs::read(first.path()).unwrap(), b"ok,1\n");

        let second = get_or_build_file::<io::Error, _>(
            "test",
            Some(env_var),
            key,
            "out.csv",
            true,
            |staged| {
                builds += 1;
                fs::write(staged, b"rebuilt\n")
            },
        )
        .unwrap();
        assert_eq!(builds, 1);
        assert_eq!(fs::read(second.path()).unwrap(), b"ok,1\n");

        let third = get_or_build_file::<io::Error, _>(
            "test",
            Some(env_var),
            key,
            "out.csv",
            false,
            |staged| {
                assert!(staged.starts_with(&cache_dir));
                builds += 1;
                fs::write(staged, b"fresh\n")
            },
        )
        .unwrap();
        assert_eq!(builds, 2);
        assert_eq!(fs::read(third.path()).unwrap(), b"fresh\n");

        let temp_path = third.path().to_owned();
        drop(third);
        assert!(!temp_path.exists());
        assert_eq!(fs::read_dir(&cache_dir).unwrap().count(), 1);
        // SAFETY: clean up unique test-only env var.
        unsafe { env::remove_var(env_var) };
    }
}
