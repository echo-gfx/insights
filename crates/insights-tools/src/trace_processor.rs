//! Official Google Perfetto `trace_processor_shell` discovery, SHA-256 verification, and on-demand download.
//!
//! Prebuilt manifest entries are pinned directly to Google Perfetto's official release manifest
//! (`https://get.perfetto.dev/trace_processor`, Apache-2.0).

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process::run_with_timeout;
use crate::{ToolKind, cache_dir, discover, is_executable};

/// Pinned official Perfetto Trace Processor release version.
pub const TRACE_PROCESSOR_VERSION: &str = "v60.0";

const DOWNLOAD_TIMEOUT_SECS: u64 = 180;

/// Official prebuilt release metadata for a single host platform/architecture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrebuiltSpec {
    pub version: &'static str,
    pub arch: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub file_size: u64,
}

/// Official Perfetto v60.0 prebuilts from `tools/release/roll-prebuilts v60.0`.
pub const PREBUILTS: &[PrebuiltSpec] = &[
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-amd64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/linux-amd64/trace_processor_shell",
        sha256: "57f1f64decc7be0b8251d9ad15e2917efbb737c0ca7b320ad3211a419f3f20cf",
        file_size: 15_955_800,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-arm64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/linux-arm64/trace_processor_shell",
        sha256: "eb0f338765532d24d7509f2551d5c7cb315f11e67bae3906cd4c9e87aa98f9cc",
        file_size: 15_024_768,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "windows-amd64",
        file_name: "trace_processor_shell.exe",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/windows-amd64/trace_processor_shell.exe",
        sha256: "3227674c9abb7338a6e2480dc887b09bb0d9dc8fd7a4ec840c8684e747327f4e",
        file_size: 16_110_080,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-amd64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/mac-amd64/trace_processor_shell",
        sha256: "59d28b0a7b11db5851e16e4021abf78403f1b447328e9f90643494739bed9cea",
        file_size: 15_907_888,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-arm64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/mac-arm64/trace_processor_shell",
        sha256: "754ec17064748926fc4648b381e7f1987875d81d8a776366e4c0d85b170ae894",
        file_size: 14_460_232,
    },
];

/// Return the official prebuilt descriptor matching the current OS and CPU architecture.
pub fn current_prebuilt() -> Option<&'static PrebuiltSpec> {
    let arch = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-amd64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-amd64",
        ("macos", "x86_64") => "mac-amd64",
        ("macos", "aarch64") => "mac-arm64",
        _ => return None,
    };
    PREBUILTS.iter().find(|spec| spec.arch == arch)
}

/// Managed cache path where Echo Insights stores the verified prebuilt binary.
pub fn managed_install_path() -> Option<PathBuf> {
    let spec = current_prebuilt()?;
    let tools_dir = cache_dir()?.join("tools");
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let short_sha = &spec.sha256[..16];
    Some(tools_dir.join(format!(
        "trace_processor_shell-{}-{short_sha}{ext}",
        spec.version
    )))
}

/// Error returned when a Perfetto trace is opened but `trace_processor_shell` is not installed yet.
#[derive(Clone, Debug)]
pub struct TraceProcessorMissing {
    pub spec: Option<PrebuiltSpec>,
    pub install_path: Option<PathBuf>,
}

impl TraceProcessorMissing {
    pub fn current() -> Self {
        Self {
            spec: current_prebuilt().copied(),
            install_path: managed_install_path(),
        }
    }
}

impl fmt::Display for TraceProcessorMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(spec) = &self.spec {
            write!(
                f,
                "Perfetto Trace Processor ({}) is required to open .pftrace files. \
                 Run `insights doctor --download-trace-processor` (or set INSIGHTS_TRACE_PROCESSOR) \
                 to download the official Apache-2.0 binary ({:.1} MB) from {}",
                spec.version,
                spec.file_size as f64 / (1024.0 * 1024.0),
                spec.url
            )
        } else {
            write!(
                f,
                "Perfetto Trace Processor (`trace_processor_shell`) was not found on PATH. \
                 Install it or set INSIGHTS_TRACE_PROCESSOR to its absolute path."
            )
        }
    }
}

impl std::error::Error for TraceProcessorMissing {}

/// Discover Echo Insights' SHA-256 verified managed `trace_processor_shell` binary.
pub(crate) fn discover_managed_binary() -> Option<PathBuf> {
    managed_install_path().filter(|managed| is_executable(managed))
}

/// Discover an installed `trace_processor_shell` binary in trusted locations:
/// 1. `INSIGHTS_TRACE_PROCESSOR` env var or saved Settings override.
/// 2. Echo Insights' SHA-256 verified managed cache (`cache_dir()/tools/trace_processor_shell-*`).
/// 3. `PATH` / standard system install directories.
pub fn discover_binary() -> Option<PathBuf> {
    discover(ToolKind::TraceProcessor).map(|inst| inst.executable)
}

/// Download the pinned official `trace_processor_shell` prebuilt binary, verify its exact SHA-256
/// digest, mark it executable, and atomically store it in Echo Insights' managed cache.
pub fn download_prebuilt() -> io::Result<PathBuf> {
    let spec = current_prebuilt().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "no official Perfetto prebuilt available for {}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        )
    })?;
    let dest = managed_install_path().ok_or_else(|| {
        io::Error::other("could not determine user cache directory for trace_processor_shell")
    })?;
    if is_executable(&dest)
        && sha256_file_hex(&dest).is_ok_and(|digest| digest.eq_ignore_ascii_case(spec.sha256))
    {
        return Ok(dest);
    }

    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("managed cache path has no parent directory"))?;
    fs::create_dir_all(parent)?;

    let temp_dir = tempfile::tempdir_in(parent)?;
    let staged = temp_dir.path().join(spec.file_name);

    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl);
    cmd.args(["-fsSL", "--retry", "2", "-o"])
        .arg(&staged)
        .arg(spec.url);

    let out = run_with_timeout(&mut cmd, Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        .map_err(|e| io::Error::other(format!("failed to download {}: {e}", spec.url)))?;
    if !out.status.success() {
        let stderr = out.stderr_lossy();
        return Err(io::Error::other(format!(
            "downloading {} failed ({}): {}",
            spec.url,
            out.status,
            if stderr.is_empty() {
                "curl exited with error"
            } else {
                &stderr
            }
        )));
    }

    verify_and_install_staged(&staged, &dest, spec.sha256)?;
    Ok(dest)
}

/// Verify `staged`'s SHA-256 against `expected_sha256`, mark executable on Unix, and atomically move to `dest`.
pub(crate) fn verify_and_install_staged(
    staged: &Path,
    dest: &Path,
    expected_sha256: &str,
) -> io::Result<()> {
    let actual = sha256_file_hex(staged)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        let _ = fs::remove_file(staged);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "SHA-256 mismatch for trace_processor_shell: expected {expected_sha256}, got {actual}"
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))?;
    }
    crate::cache::promote_file(staged, dest)
}

/// Compute lowercase hex SHA-256 of a file using pure-Rust FIPS 180-4 SHA-256.
pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            block_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let b = self.block;
                self.compress(&b);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let (chunk, rest) = data.split_at(64);
            let mut b = [0_u8; 64];
            b.copy_from_slice(chunk);
            self.compress(&b);
            data = rest;
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0_u32; 64];
        for (slot, &chunk) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k, &word) in Self::K.iter().zip(&w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finalize_hex(mut self) -> String {
        let total_bits = self.total_bytes.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            self.block[self.block_len..].fill(0);
            let b = self.block;
            self.compress(&b);
            self.block = [0; 64];
            self.block_len = 0;
        } else {
            self.block[self.block_len..56].fill(0);
        }
        self.block[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let b = self.block;
        self.compress(&b);

        let mut hex = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{word:08x}");
        }
        hex
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        let mut empty = Sha256::new();
        empty.update(b"");
        assert_eq!(
            empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(
            abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let mut multi = Sha256::new();
        multi.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            multi.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn verify_and_install_rejects_bad_digest_and_accepts_good_digest() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let dest = dir.path().join("bin").join("trace_processor_shell");
        fs::write(&staged, b"abc").unwrap();

        let err = verify_and_install_staged(
            &staged,
            &dest,
            "0000000000000000000000000000000000000000000000000000000000000000",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!dest.exists());

        fs::write(&staged, b"abc").unwrap();
        verify_and_install_staged(
            &staged,
            &dest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
    }
}
