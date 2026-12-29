use std::path::Path;
use std::process::Command;

use anyhow::Result;
use insights_model::{SourceFormat, TraceSession};
use insights_tools::cache;
use insights_tools::{ToolKind, canonical_path, discover};

use crate::tabular::Columns;

use super::{cache_key_for, ensure_non_empty_file, run_converter_to};

/// Open a Windows `.etl` recording transparently via Intel PresentMon CLI (`--etl_file`) + disk cache.
/// Falls back to `viewer_only` when PresentMon is not installed.
pub fn open_presentmon_etl(
    path: &Path,
    use_cache: bool,
    columns: &Columns,
) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::PresentMon) else {
        return crate::viewer_only(
            path,
            SourceFormat::PresentMon,
            "Install Intel PresentMon (or set INSIGHTS_PRESENTMON) to convert .etl recordings into frame-pacing timelines, or import an exported PresentMon CSV.",
        );
    };

    let key = cache_key_for(path, &tool.executable, "csv")?;
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "etl",
        Some("INSIGHTS_ETL_CACHE_DIR"),
        &key,
        "presentmon.csv",
        use_cache,
        |staged| {
            let mut cmd = Command::new(&tool.executable);
            cmd.arg("--etl_file")
                .arg(&capture)
                .arg("--output_file")
                .arg(staged);
            run_converter_to(&mut cmd, staged, "PresentMon ETL conversion")
        },
    )?;

    crate::tabular::csv(crate::input(artifact.path())?, columns)
}
