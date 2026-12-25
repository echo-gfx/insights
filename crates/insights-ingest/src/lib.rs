//! Import trace data from supported formats and synthetic sources.

pub mod binding;
pub mod chrome;
mod events;
pub mod manifest;
pub mod perfetto;
mod perfetto_proto;
pub mod rdc;
pub mod synthetic;
pub mod tabular;

use insights_model::{SourceFormat, TraceSession};
use std::path::Path;

/// A trace source that can be converted into the shared intermediate representation.
pub trait Ingestor {
    fn can_ingest(&self, path: &Path) -> bool;
    fn ingest(&self, path: &Path) -> anyhow::Result<TraceSession>;
}

mod sqlite;

use anyhow::{Context, bail};
use manifest::{ManifestAssetKind as Kind, ManifestIngestor, SessionBundle};
use std::io::{BufRead, BufReader, Read};
use tabular::Columns;

type Reader = fn(&Path, Kind, &Columns) -> anyhow::Result<TraceSession>;

/// Open a trace file, manifest, or capture directory into a session bundle.
pub fn open(path: &Path) -> anyhow::Result<SessionBundle> {
    open_with(path, read_asset)
}

fn open_with(path: &Path, reader: Reader) -> anyhow::Result<SessionBundle> {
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
    if ManifestIngestor.can_ingest(path)
        || (kind == Kind::ChromeTrace && looks_like_manifest(path)?)
    {
        return manifest::assemble_with(path, manifest::load(path)?, reader);
    }
    let session = reader(path, kind, &Columns::default())
        .with_context(|| format!("loading '{}'", path.display()))?;
    let primary = manifest::LinkedAsset {
        kind,
        path: path.to_owned(),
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

fn input(path: &Path) -> anyhow::Result<BufReader<Box<dyn Read>>> {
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
    if let Some(prefix) = &columns.track_prefix {
        anyhow::ensure!(
            kind == Kind::Perfetto,
            "columns.track_prefix requires a Perfetto trace"
        );
        return perfetto::read_filtered(path, prefix);
    }
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    // Native reports can be opened in their own viewer even with no timeline reader.
    let native = match (kind, extension.as_str()) {
        (Kind::Unreal, "utrace") => Some(SourceFormat::Unreal),
        (Kind::NsightSystems, "nsys-rep") => Some(SourceFormat::NsightSystems),
        (Kind::NsightGraphics, "ngfx-gputrace" | "ngfx-bincap" | "ngfx-capture") => {
            Some(SourceFormat::NsightGraphics)
        }
        (Kind::Pix, "wpix" | "pix3")
            if !std::io::BufReader::new(std::fs::File::open(path)?)
                .fill_buf()?
                .starts_with(b"SQLite format 3\0") =>
        {
            Some(SourceFormat::Pix)
        }
        _ => None,
    };
    if let Some(format) = native {
        return viewer_only(
            path,
            format,
            &format!(
                "Open this native capture in {}. Import a timing export for timeline analysis.",
                kind.label()
            ),
        );
    }
    match kind {
        Kind::RenderDoc => {
            rdc::scan_path(path)?;
            let mut s = TraceSession::empty();
            s.source_format = SourceFormat::RenderDoc;
            s.warnings.push(
                "RenderDoc header only. Open in RenderDoc for replay, or link to a timed capture."
                    .into(),
            );
            Ok(s)
        }
        Kind::Perfetto => perfetto::PerfettoIngestor.ingest(path),
        Kind::Tracy => {
            let mut s = insights_tracy::parse_file(path).context("native Tracy reader supports 0.9.0–0.11.1. For newer files import tracy-csvexport -u or -g CSV from the matching version")?;
            if s.frames.is_empty() {
                perfetto::detect_frames(&mut s);
            } else {
                s.metadata.frame_source = Some("tracy_frame_set".into());
            }
            Ok(s)
        }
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
        Kind::Csv | Kind::PresentMon | Kind::MangoHud | Kind::Unreal => {
            tabular::csv(input(path)?, columns)
        }
        Kind::Pix | Kind::NsightSystems => sqlite::read(path, kind),
        _ => bail!(
            "{} is not a timeline source. Use a supported trace or frame log, and link additional captures in a manifest",
            kind.label()
        ),
    }
}
