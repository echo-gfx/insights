use super::{Package, ToolKind::*, trace_processor};
use crate::process::{CancelToken, run_with_timeout_and_cancel};
use serde::Deserialize;
use std::{fs, io, path::Path, process::Command, time::Duration};

pub(super) struct Release {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub prefix: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

impl Package {
    pub(super) fn release(self, cancel: &CancelToken) -> io::Result<Release> {
        if !self.downloadable() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        // These vendors publish versioned archives without a machine-readable
        // digest. Advance the URL, length and verified digest together.
        let repository = match self.kind {
            RenderDoc => {
                let (prefix, suffix, size, digest) = if cfg!(windows) {
                    (
                        "RenderDoc_1.47_64",
                        "zip",
                        101729763,
                        "b51712e58d40066b34ca30c7869d15f72e4b5c001b2d92232f6783a636d5a3c1",
                    )
                } else {
                    (
                        "renderdoc_1.47",
                        "tar.gz",
                        83597576,
                        "200361c2761da1ca77a2acfe0c37e8db5839ba7cb9f204e8394d66dad7e6336a",
                    )
                };
                return Ok(Release {
                    version: "1.47".into(),
                    url: format!("https://renderdoc.org/stable/1.47/{prefix}.{suffix}"),
                    size,
                    sha256: digest.into(),
                    prefix: prefix.into(),
                });
            }
            RadeonGpuProfiler => {
                let version = "2026-12-15-8";
                let prefix = format!("RadeonDeveloperToolSuite-{version}");
                let (suffix, size, digest) = if cfg!(windows) {
                    (
                        "zip",
                        424905084,
                        "f5bc737a467fde2fd58f4b8634027b5a650c49b8c796b7c5feb294b60201e2ff",
                    )
                } else {
                    (
                        "tgz",
                        457651323,
                        "ba5ce6c19fc2f1378cb6ea67228b035abff3886a7e8fd1e91da5986520a8a32a",
                    )
                };
                return Ok(Release {
                    version: version.into(),
                    url: format!("https://gpuopen.com/download/{prefix}.{suffix}"),
                    size,
                    sha256: digest.into(),
                    prefix,
                });
            }
            TraceProcessor => "google/perfetto",
            Tracy => "wolfpld/tracy",
            PresentMon => "GameTechDev/PresentMon",
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        let url = format!("https://api.github.com/repos/{repository}/releases/latest");
        let bytes = fetch(&url, None, 4 << 20, false, cancel)?;
        self.github_release(repository, serde_json::from_slice(&bytes)?)
    }

    fn github_release(self, repo: &str, release: GithubRelease) -> io::Result<Release> {
        let tag = release.tag_name;
        let version = tag.strip_prefix('v').unwrap_or(&tag);
        if release.draft
            || release.prerelease
            || !version.split('.').all(|s| s.parse::<u32>().is_ok())
        {
            return Err(io::Error::other("Expected a stable release"));
        }
        let mut prefix = "";
        let name = match self.kind {
            TraceProcessor => {
                prefix = trace_processor::current_prebuilt()
                    .ok_or(io::ErrorKind::Unsupported)?
                    .arch;
                format!("{prefix}.zip")
            }
            Tracy => {
                let platform = if cfg!(target_os = "linux") {
                    "linux"
                } else if cfg!(target_arch = "aarch64") {
                    "windows-arm64"
                } else {
                    "windows"
                };
                format!("{platform}-{version}.zip")
            }
            PresentMon => format!("PresentMon-{version}-x64.exe"),
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        let url = format!("https://github.com/{repo}/releases/download/{tag}/{name}");
        let asset = release
            .assets
            .into_iter()
            .find(|a| a.name == name && a.browser_download_url == url && a.size > 0)
            .ok_or_else(|| io::Error::other(format!("Missing official release asset: {name}")))?;
        let sha256 = asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| io::Error::other(format!("Missing SHA-256 for {name}")))?;
        Ok(Release {
            version: tag,
            url,
            size: asset.size,
            sha256: sha256.to_ascii_lowercase(),
            prefix: prefix.into(),
        })
    }
}

impl Release {
    pub fn download(&self, file: &Path, cancel: &CancelToken) -> io::Result<()> {
        // Resume interrupted large vendor archives. Always verify the entire
        // resulting file, including the prefix from the previous attempt.
        for attempt in 0..3 {
            if file.metadata().is_ok_and(|meta| meta.len() == self.size)
                && self.verify(file, cancel).is_ok()
            {
                return Ok(());
            }
            let resume = file
                .metadata()
                .is_ok_and(|meta| meta.len() > 0 && meta.len() < self.size);
            match fetch(&self.url, Some(file), self.size, resume, cancel) {
                Ok(_) => match self.verify(file, cancel) {
                    Ok(()) => return Ok(()),
                    Err(error)
                        if error.kind() == io::ErrorKind::Interrupted
                            || cancel.is_cancelled()
                            || attempt == 2 =>
                    {
                        return Err(error);
                    }
                    Err(_) => {
                        let _ = fs::remove_file(file);
                    }
                },
                Err(e) if cancel.is_cancelled() || attempt == 2 || !file.exists() => return Err(e),
                Err(_) => {
                    // Some mirrors reject HTTP range requests. Drop the
                    // partial file before the next attempt and retry cleanly.
                    if resume {
                        let _ = fs::remove_file(file);
                    }
                }
            }
        }
        Err(io::Error::other("Download failed after retries"))
    }

    pub fn verify(&self, file: &Path, cancel: &CancelToken) -> io::Result<()> {
        if fs::metadata(file)?.len() != self.size
            || self.size == 0
            || super::install::digest(file, cancel)? != self.sha256
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Download size or SHA-256 mismatch",
            ));
        }
        Ok(())
    }
}

fn fetch(
    url: &str,
    dest: Option<&Path>,
    limit: u64,
    resume: bool,
    cancel: &CancelToken,
) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    let mut command = Command::new(super::windows::system_curl()?);
    #[cfg(not(windows))]
    let mut command = Command::new("curl");
    command
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--connect-timeout",
            "20",
            "--retry",
            "2",
            "--retry-delay",
            "1",
            "--max-filesize",
        ])
        .arg(limit.to_string());
    if let Some(dest) = dest {
        if resume {
            command.args(["-C", "-", "-o"]).arg(dest);
        } else {
            command.arg("-o").arg(dest);
        }
    }
    let timeout = Duration::from_secs(if dest.is_some() { 1800 } else { 60 });
    let result = run_with_timeout_and_cancel(command.arg(url), timeout, Some(cancel))
        .map_err(io::Error::other)?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "{url}: {}",
            result.stderr_lossy()
        )));
    }
    Ok(result.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_requires_matching_platform_url_and_digest() -> io::Result<()> {
        let package = super::super::package_for(TraceProcessor).unwrap();
        let Some(spec) = trace_processor::current_prebuilt() else {
            return Ok(());
        };
        let name = format!("{}.zip", spec.arch);
        let mut data = serde_json::json!({
            "tag_name":"v60.0", "draft":false, "prerelease":false,
            "assets":[{"name":name, "size":124, "digest":format!("sha256:{}", "a".repeat(64)),
                "browser_download_url":format!("https://github.com/google/perfetto/releases/download/v60.0/{name}")}]
        });
        let resolve =
            |data| package.github_release("google/perfetto", serde_json::from_value(data).unwrap());
        assert_eq!(resolve(data.clone())?.version, "v60.0");
        for (field, invalid) in [
            ("name", "other.zip"),
            ("browser_download_url", "https://example.org/"),
            ("digest", "sha256:bad"),
        ] {
            let mut bad = data.clone();
            bad["assets"][0][field] = invalid.into();
            assert!(resolve(bad).is_err());
        }
        data["prerelease"] = true.into();
        assert!(resolve(data).is_err());
        Ok(())
    }
}
