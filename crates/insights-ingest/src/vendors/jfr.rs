use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use insights_model::{SourceFormat, TraceSession};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::process::{CancelToken, run_stdout_to_file};
use insights_tools::{ToolKind, canonical_path, discover};

use super::{CONVERTER_SCHEMA_VERSION, converter_timeout, ensure_non_empty_file};

/// Open a JFR recording through the official `jfr print --json` exporter.
/// When the JDK CLI is unavailable, leave the recording available to JDK Mission Control.
pub fn open_jfr(
    path: &Path,
    use_cache: bool,
    cancel: Option<&CancelToken>,
) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::Jfr) else {
        return crate::viewer_only(
            path,
            SourceFormat::Jfr,
            "Open this recording in JDK Mission Control, or install the JDK `jfr` command and set INSIGHTS_JFR for timeline import.",
        );
    };

    let events = crate::jfr::EVENTS.join(",");
    let flags = ["print", "--json", "--stack-depth", "8", "--events", &events];
    let key = cache::cache_key(
        CONVERTER_SCHEMA_VERSION,
        path,
        &FileFingerprint::from_path(path)?,
        &cache::tool_variant_with(&tool.executable, flags.join(" ").as_bytes()),
        "json",
    );
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let mut parsed = None;
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "jfr",
        Some("INSIGHTS_JFR_CACHE_DIR"),
        &key,
        "events.json",
        use_cache,
        |staged| {
            let mut command = Command::new(&tool.executable);
            let output = run_stdout_to_file(
                command.args(flags).arg(&capture),
                fs::File::create(staged)?,
                converter_timeout(),
                cancel,
            )
            .with_context(|| format!("running jfr print via '{}'", tool.executable.display()))?;
            ensure!(
                output.status.success(),
                "jfr print failed ({}): {}",
                output.status,
                output.stderr_lossy()
            );
            // A truncated or malformed export must never poison the cache.
            parsed = Some(crate::jfr::parse_file(staged, cancel)?);
            Ok(())
        },
    )?;
    match parsed {
        Some(session) => Ok(session),
        None => crate::jfr::parse_file(artifact.path(), cancel),
    }
}
