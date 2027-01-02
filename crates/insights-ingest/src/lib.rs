//! Import trace data from supported formats and synthetic sources.

pub mod binding;
pub mod chrome;
mod events;
pub mod jfr;
pub mod live;
pub mod manifest;
pub mod perfetto;
pub mod rdc;
pub mod registry;
pub mod sqlite;
#[cfg(feature = "synthetic")]
pub mod synthetic;
pub mod tabular;
mod vendors;

use insights_model::{SourceFormat, TraceSession};
use std::path::Path;

use anyhow::{Context, bail};
use manifest::{ManifestAssetKind as Kind, SessionBundle};
pub use registry::{FORMAT_SPECS, FormatSpec, SUPPORTED_TRACE_EXTENSIONS};
use std::io::{BufRead, BufReader, Read};
use tabular::Columns;

type Reader<'a> = &'a dyn Fn(&Path, Kind, &Columns) -> anyhow::Result<TraceSession>;

/// Options controlling how a capture or manifest is opened.
#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    /// Bypass local decode and replay caches and force a fresh conversion or replay.
    pub no_cache: bool,
    /// Optional cooperative cancellation token propagated to long-running backends.
    pub cancel: Option<insights_tools::process::CancelToken>,
}

/// Returns `true` if `err` was produced by cooperative cancellation.
pub fn is_cancelled(err: &anyhow::Error) -> bool {
    insights_rdc::is_cancelled(err)
}

/// Open a trace file, manifest, or capture directory into a session bundle.
pub fn open(path: &Path) -> anyhow::Result<SessionBundle> {
    open_with_options(path, OpenOptions::default())
}

/// Open a trace file, manifest, or capture directory with explicit ingest options.
pub fn open_with_options(path: &Path, options: OpenOptions) -> anyhow::Result<SessionBundle> {
    let reader = |p: &Path, kind: Kind, columns: &Columns| {
        read_asset_with_options(p, kind, columns, options.clone())
    };
    open_with(path, &reader).with_context(|| format!("loading '{}'", path.display()))
}

fn open_with(path: &Path, reader: Reader<'_>) -> anyhow::Result<SessionBundle> {
    if path.is_dir() {
        let file = path.join(manifest::MANIFEST_FILE_NAME);
        let manifest = if file.is_file() {
            manifest::load(&file)?
        } else {
            manifest::discover_directory(path, None)?
        };
        return manifest::assemble_with(&file, manifest, reader);
    }
    let kind = Kind::from_path(path);
    if manifest::is_manifest_name(path) || (kind == Kind::ChromeTrace && looks_like_manifest(path)?)
    {
        return manifest::assemble_with(path, manifest::load(path)?, reader);
    }
    let session = reader(path, kind, &Columns::default())?;
    let primary = manifest::LinkedAsset {
        kind,
        path: path.to_owned(),
        columns: Columns::default(),
        label: None,
        binding: None,
        rdc_metadata: (kind == Kind::RenderDoc)
            .then(|| rdc::scan_path(path))
            .transpose()?,
    };
    Ok(SessionBundle {
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
        manifest_path: None,
        metadata: session.metadata.clone(),
        session,
        primary,
        linked_assets: Vec::new(),
    })
}

pub(crate) fn input(path: &Path) -> anyhow::Result<BufReader<Box<dyn Read>>> {
    let mut r = BufReader::new(std::fs::File::open(path)?);
    let stream: Box<dyn Read> = if r.fill_buf()?.starts_with(&[31, 139]) {
        Box::new(flate2::read::MultiGzDecoder::new(r))
    } else {
        Box::new(r)
    };
    Ok(BufReader::with_capacity(65536, stream))
}

fn looks_like_manifest(path: &Path) -> anyhow::Result<bool> {
    let mut r = input(path)?;
    let start = String::from_utf8_lossy(r.fill_buf()?);
    Ok(start.trim_start().starts_with('{')
        && start.contains("\"schema_version\"")
        && start.contains("\"assets\"")
        && !start.contains("\"traceEvents\""))
}

fn viewer_only(path: &Path, format: SourceFormat, hint: &str) -> anyhow::Result<TraceSession> {
    let meta = path.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.len() > 0,
        "missing or empty capture {}",
        path.display()
    );
    let mut session = TraceSession::empty();
    session.source_format = format;
    session.warnings.push(hint.to_owned());
    Ok(session)
}

pub fn read_asset(path: &Path, kind: Kind, columns: &Columns) -> anyhow::Result<TraceSession> {
    read_asset_with_options(path, kind, columns, OpenOptions::default())
}

pub fn read_asset_with_options(
    path: &Path,
    kind: Kind,
    columns: &Columns,
    options: OpenOptions,
) -> anyhow::Result<TraceSession> {
    if options
        .cancel
        .as_ref()
        .is_some_and(insights_tools::process::CancelToken::is_cancelled)
    {
        return Err(insights_tools::process::RunError::Cancelled.into());
    }
    let use_cache = !options.no_cache;
    if let Some(prefix) = &columns.track_prefix {
        anyhow::ensure!(
            kind == Kind::Perfetto,
            "columns.track_prefix requires a Perfetto trace"
        );
        return perfetto::read_filtered_with_options(path, prefix, use_cache);
    }
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with(".insights.json"))
    {
        return Ok(serde_json::from_reader(input(path)?)?);
    }
    // Native vendor recordings delegate to official CLI exporters (with caching) when
    // installed, and otherwise stay available as viewer-only captures.
    match (kind, extension.as_str()) {
        (Kind::NsightSystems, "nsys-rep") => return vendors::open_nsys_rep(path, use_cache),
        (Kind::PresentMon, "etl") => {
            return vendors::open_presentmon_etl(path, use_cache, columns);
        }
        (Kind::Jfr, "jfr") => {
            return vendors::open_jfr(path, use_cache, options.cancel.as_ref());
        }
        (Kind::NsightGraphics, "ngfx-gputrace") => {
            return vendors::open_ngfx_gputrace(path, use_cache);
        }
        (Kind::NsightGraphics, "ngfx-bincap" | "ngfx-capture") => {
            return viewer_only(
                path,
                SourceFormat::NsightGraphics,
                &format!(
                    "Open this native capture in {}. Import a timing export for timeline analysis.",
                    kind.label()
                ),
            );
        }
        (Kind::Pix, "wpix" | "pix3")
            if !std::io::BufReader::new(std::fs::File::open(path)?)
                .fill_buf()?
                .starts_with(b"SQLite format 3\0") =>
        {
            return vendors::open_pix_gpu_capture(path, use_cache);
        }
        _ => {}
    }
    match kind {
        Kind::RenderDoc => insights_rdc::open_session(
            path,
            &insights_rdc::ReplayOptions {
                use_cache,
                cancel: options.cancel.clone(),
                ..insights_rdc::ReplayOptions::default()
            },
        ),
        Kind::Perfetto => perfetto::read_with_options(path, use_cache),
        Kind::Jfr => jfr::parse_file(path, options.cancel.as_ref()),
        Kind::Tracy => match insights_tracy::parse_file(path) {
            Ok(mut s) => {
                if s.frames.is_empty() {
                    perfetto::detect_frames(&mut s);
                } else {
                    s.metadata.frame_source = Some("tracy_frame_set".into());
                }
                Ok(s)
            }
            Err(insights_tracy::TracyError::VersionMismatch(detail)) => {
                vendors::open_tracy_via_csvexport(path, use_cache, &detail)
            }
            Err(err) => Err(err).with_context(|| {
                format!(
                    "native Tracy reader supports {}–{}. For other versions install `tracy-csvexport` (`INSIGHTS_TRACY_EXPORT`) or import `tracy-csvexport -u`/`-g` CSV",
                    insights_tracy::SUPPORTED_MIN_VERSION,
                    insights_tracy::SUPPORTED_MAX_VERSION,
                )
            }),
        },
        Kind::RadeonGpuProfiler => Ok(insights_rgp::parse_file(path)?),
        Kind::ChromeTrace | Kind::FrameLog => {
            let mut r = input(path)?;
            let prefix = String::from_utf8_lossy(r.fill_buf()?);
            if kind == Kind::FrameLog && Kind::from_path(path) == Kind::Csv {
                return tabular::csv(r, columns);
            }
            if kind == Kind::FrameLog
                || (!prefix.contains("\"traceEvents\"")
                    && (prefix.contains("\"frames\"")
                        || (prefix.trim_start().starts_with('[') && !prefix.contains("\"ph\""))))
            {
                tabular::json(serde_json::from_reader(r)?, columns)
            } else {
                chrome::parse(r)
            }
        }
        Kind::Csv | Kind::PresentMon | Kind::MangoHud => tabular::csv(input(path)?, columns),
        Kind::Pix | Kind::NsightSystems => sqlite::read_with_options(path, kind, use_cache),
        _ => bail!(
            "{} is not a timeline source. Use a supported trace or frame log, and link additional captures in a manifest",
            kind.label()
        ),
    }
}
