//! JSON workspace manifests that associate captures from different tools.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use insights_model::TraceSession;
use serde::{Deserialize, Serialize};

use crate::rdc::{RdcMetadata, scan_path};
use crate::tabular::Columns;
pub use insights_model::CaptureMetadata as ManifestMetadata;

pub const MANIFEST_FILE_NAME: &str = "insights.manifest.json";
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Canonical list of capture, timeline, and manifest file extensions supported by Echo Insights.
/// Shared by `ManifestAssetKind::from_path` and desktop file dialogs so new formats stay in sync.
pub const SUPPORTED_TRACE_EXTENSIONS: &[&str] = &[
    "pftrace",
    "perfetto-trace",
    "pb",
    "gz",
    "json",
    "csv",
    "etl",
    "tracy",
    "rgp",
    "sqlite",
    "sqlite3",
    "nsys-rep",
    "utrace",
    "pix3",
    "wpix",
    "ngfx-gputrace",
    "ngfx-capture",
    "ngfx-bincap",
    "rdc",
    "jfr",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InsightsManifest {
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub metadata: ManifestMetadata,
    pub assets: Vec<ManifestAsset>,
}

/// Explicit association for a capture or event. Relative times alone are
/// not comparable across different runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Binding {
    pub run_id: Option<String>,
    pub frame_id: Option<u64>,
    pub pass_id: Option<u64>,
    pub checkpoint: Option<String>,
    pub domain: Option<insights_model::TrackDomain>,
    pub marker_path: Vec<String>,
    pub occurrence: Option<usize>,
    pub queue: Option<String>,
    pub timestamp_ns: Option<u64>,
    pub clock_id: Option<String>,
    pub clock_error_ns: Option<u64>,
    pub manual: bool,
    pub event_id: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManifestAsset {
    pub kind: ManifestAssetKind,
    pub path: PathBuf,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub columns: Columns,
    #[serde(default)]
    pub binding: Option<Binding>,
}
impl ManifestAsset {
    fn priority(&self) -> u8 {
        let ext = self
            .path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        match self.kind {
            ManifestAssetKind::Perfetto => 0,
            ManifestAssetKind::ChromeTrace => 1,
            ManifestAssetKind::Csv
            | ManifestAssetKind::FrameLog
            | ManifestAssetKind::MangoHud
            | ManifestAssetKind::PresentMon => 2,
            ManifestAssetKind::Unreal if ext == "csv" => 2,
            ManifestAssetKind::Tracy => 3,
            // Prefer frame-bearing traces when discovering a Tracy + JFR directory.
            ManifestAssetKind::Jfr => 4,
            ManifestAssetKind::NsightSystems if matches!(ext.as_str(), "sqlite" | "sqlite3") => 4,
            ManifestAssetKind::Pix => 5,
            ManifestAssetKind::RadeonGpuProfiler => 6,
            ManifestAssetKind::Attachment => 8,
            _ => 7,
        }
    }
    pub fn new(kind: ManifestAssetKind, path: PathBuf) -> Self {
        Self {
            kind,
            path,
            label: None,
            primary: false,
            columns: Columns::default(),
            binding: None,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestAssetKind {
    Perfetto,
    Tracy,
    #[serde(alias = "rgp")]
    RadeonGpuProfiler,
    #[serde(alias = "renderdoc", alias = "rdc")]
    RenderDoc,
    ChromeTrace,
    Csv,
    FrameLog,
    #[serde(alias = "presentmon")]
    PresentMon,
    #[serde(alias = "mangohud")]
    MangoHud,
    Unreal,
    Jfr,
    NsightSystems,
    NsightGraphics,
    Pix,
    Attachment,
}
impl ManifestAssetKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Perfetto => "Perfetto trace",
            Self::Tracy => "Tracy trace",
            Self::RadeonGpuProfiler => "RGP trace",
            Self::RenderDoc => "RenderDoc capture",
            Self::ChromeTrace => "Chrome Trace",
            Self::Csv => "CSV",
            Self::FrameLog => "Frame log",
            Self::PresentMon => "PresentMon",
            Self::MangoHud => "MangoHud",
            Self::Unreal => "Unreal Insights",
            Self::Jfr => "JDK Flight Recorder",
            Self::NsightSystems => "Nsight Systems",
            Self::NsightGraphics => "Nsight Graphics",
            Self::Pix => "PIX",
            Self::Attachment => "Attachment",
        }
    }
    pub fn from_path(path: &Path) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        if name.trim_end_matches(".gz").ends_with(".jfr.json") {
            return Self::Jfr;
        }
        match name
            .trim_end_matches(".gz")
            .rsplit_once('.')
            .map_or("", |(_, ext)| ext)
        {
            "pftrace" | "perfetto-trace" | "pb" => Self::Perfetto,
            "tracy" => Self::Tracy,
            "rgp" => Self::RadeonGpuProfiler,
            "rdc" => Self::RenderDoc,
            "json" => Self::ChromeTrace,
            "csv" => Self::Csv,
            "etl" => Self::PresentMon,
            "nsys-rep" | "sqlite" | "sqlite3" => Self::NsightSystems,
            "wpix" | "pix3" => Self::Pix,
            "ngfx-gputrace" | "ngfx-capture" | "ngfx-bincap" => Self::NsightGraphics,
            "utrace" => Self::Unreal,
            "jfr" => Self::Jfr,
            _ => Self::Attachment,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LinkedAsset {
    pub kind: ManifestAssetKind,
    pub path: PathBuf,
    pub columns: Columns,
    pub label: Option<String>,
    pub rdc_metadata: Option<RdcMetadata>,
    pub binding: Option<Binding>,
}

/// Complete workspace session loaded from a manifest, preserving metadata and linked captures.
#[derive(Clone, Debug)]
pub struct SessionBundle {
    pub name: String,
    pub manifest_path: Option<PathBuf>,
    pub metadata: ManifestMetadata,
    pub session: TraceSession,
    pub primary: LinkedAsset,
    pub linked_assets: Vec<LinkedAsset>,
}

impl InsightsManifest {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.schema_version == CURRENT_SCHEMA_VERSION,
            "unsupported manifest schema version {}",
            self.schema_version
        );
        anyhow::ensure!(
            !self.name.trim().is_empty(),
            "manifest name cannot be empty"
        );
        anyhow::ensure!(
            !self.assets.is_empty(),
            "manifest must contain at least one asset"
        );
        anyhow::ensure!(
            self.assets.iter().filter(|a| a.primary).count() <= 1,
            "only one primary asset is allowed"
        );
        Ok(())
    }

    fn primary(&self) -> anyhow::Result<&ManifestAsset> {
        self.assets
            .iter()
            .find(|a| a.primary)
            .or_else(|| {
                self.assets
                    .iter()
                    .find(|a| a.kind == ManifestAssetKind::Perfetto)
            })
            .or_else(|| {
                self.assets.iter().find(|a| {
                    !matches!(
                        a.kind,
                        ManifestAssetKind::RenderDoc
                            | ManifestAssetKind::Attachment
                            | ManifestAssetKind::NsightGraphics
                            | ManifestAssetKind::RadeonGpuProfiler
                    )
                })
            })
            .or_else(|| self.assets.first())
            .context("missing primary asset")
    }

    pub fn resolve_asset_path(&self, manifest_path: &Path, asset: &ManifestAsset) -> PathBuf {
        if asset.path.is_absolute() {
            asset.path.clone()
        } else {
            manifest_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(&asset.path)
        }
    }

    pub fn rdc_metadata(
        &self,
        manifest_path: &Path,
    ) -> anyhow::Result<Vec<(ManifestAsset, RdcMetadata)>> {
        self.validate()?;
        self.assets
            .iter()
            .filter(|asset| asset.kind == ManifestAssetKind::RenderDoc)
            .map(|asset| {
                let path = self.resolve_asset_path(manifest_path, asset);
                let metadata = scan_path(&path).with_context(|| {
                    format!("failed to scan RenderDoc asset '{}'", path.display())
                })?;
                Ok((asset.clone(), metadata))
            })
            .collect()
    }
}

pub fn load(path: &Path) -> anyhow::Result<InsightsManifest> {
    let reader = crate::input(path)
        .with_context(|| format!("failed to read manifest '{}'", path.display()))?;
    let manifest: InsightsManifest = serde_json::from_reader(reader)
        .with_context(|| format!("failed to decode manifest '{}'", path.display()))?;
    manifest.validate()?;
    Ok(manifest)
}

/// Loads a manifest into a [`SessionBundle`], preserving metadata and linked tool captures.
pub fn load_bundle(path: &Path) -> anyhow::Result<SessionBundle> {
    let manifest = load(path)?;
    assemble(path, manifest)
}
pub fn assemble(path: &Path, manifest: InsightsManifest) -> anyhow::Result<SessionBundle> {
    assemble_with(path, manifest, &crate::read_asset)
}

pub(crate) fn assemble_with(
    path: &Path,
    manifest: InsightsManifest,
    reader: crate::Reader<'_>,
) -> anyhow::Result<SessionBundle> {
    manifest.validate()?;
    let primary = manifest.primary()?;
    let trace_path = manifest.resolve_asset_path(path, primary);
    let mut session = reader(&trace_path, primary.kind, &primary.columns).with_context(|| {
        format!(
            "reading primary {} '{}'",
            primary.kind.label(),
            trace_path.display()
        )
    })?;
    merge_metadata(&mut session, &manifest.metadata)?;

    let original = LinkedAsset {
        kind: primary.kind,
        path: trace_path.clone(),
        columns: primary.columns.clone(),
        label: primary.label.clone(),
        rdc_metadata: (primary.kind == ManifestAssetKind::RenderDoc)
            .then(|| scan_path(&trace_path))
            .transpose()?,
        binding: None,
    };
    let linked_assets = manifest
        .assets
        .iter()
        .filter(|asset| !std::ptr::eq(*asset, primary) && asset.path != primary.path)
        .map(|asset| {
            let resolved = manifest.resolve_asset_path(path, asset);
            let rdc_metadata = if asset.kind == ManifestAssetKind::RenderDoc {
                match scan_path(&resolved) {
                    Ok(meta) => Some(meta),
                    Err(err) => {
                        session
                            .warnings
                            .push(format!("{}: {err}", resolved.display()));
                        None
                    }
                }
            } else {
                None
            };
            LinkedAsset {
                kind: asset.kind,
                path: resolved,
                columns: asset.columns.clone(),
                label: asset.label.clone(),
                binding: asset.binding.clone(),
                rdc_metadata,
            }
        })
        .collect();

    Ok(SessionBundle {
        name: manifest.name,
        manifest_path: Some(path.to_path_buf()),
        primary: original,
        metadata: session.metadata.clone(),
        session,
        linked_assets,
    })
}

pub fn merge_metadata(
    session: &mut TraceSession,
    metadata: &ManifestMetadata,
) -> anyhow::Result<()> {
    let m = &mut session.metadata;
    macro_rules! merge {
        ($($field:ident),*) => {$(if let Some(value)=metadata.$field.as_ref(){
            if m.$field.as_ref().is_some_and(|existing|existing!=value){
                bail!("conflicting {} in trace and manifest",stringify!($field));
            }
            m.$field=Some(value.clone());
        })*};
    }
    merge!(
        application,
        backend,
        commit_hash,
        branch,
        baseline_frame,
        marker_namespace,
        run_id,
        scenario,
        phase,
        gpu,
        driver,
        resolution,
        quality,
        seed,
        capture_mode,
        frame_source,
        clock_id,
        clock_origin_ns,
        clock_error_ns
    );
    if metadata.warmup_frames > 0 {
        m.warmup_frames = m.warmup_frames.max(metadata.warmup_frames);
    }
    if let (Some(a), Some(b)) = (&session.device.backend, &m.backend) {
        anyhow::ensure!(
            a.eq_ignore_ascii_case(b),
            "conflicting graphics APIs in trace and manifest"
        );
    }
    session.device.backend = session.device.backend.clone().or_else(|| m.backend.clone());
    if let Some(gpu) = &m.gpu {
        session.device.name = Some(gpu.clone());
    }
    Ok(())
}

pub(crate) fn is_manifest_name(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = file_name.to_ascii_lowercase();
    let lower = lower.trim_end_matches(".gz");
    lower == MANIFEST_FILE_NAME
        || lower.ends_with(".manifest.json")
        || lower.ends_with(".insights.json")
}

/// Enumerate direct children only. Never execute files from an imported directory.
pub fn discover_directory(
    folder: &Path,
    primary: Option<&Path>,
) -> anyhow::Result<InsightsManifest> {
    let mut assets = vec![];
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = PathBuf::from(entry.file_name());
        let kind = ManifestAssetKind::from_path(&path);
        if kind == ManifestAssetKind::Attachment
            || is_manifest_name(&path)
            || matches!(
                path.to_str(),
                Some("summary.json" | "analysis.json" | "comparison.json")
            )
        {
            continue;
        }
        assets.push(ManifestAsset::new(kind, path));
    }
    assets.sort_by(|a, b| a.path.cmp(&b.path));
    let selected = if let Some(path) = primary {
        assets.iter_mut().find(|a| a.path == path)
    } else {
        assets.iter_mut().min_by_key(|a| a.priority())
    }
    .context("no matching capture in directory")?;
    selected.primary = true;
    Ok(InsightsManifest {
        schema_version: CURRENT_SCHEMA_VERSION,
        name: folder
            .canonicalize()?
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        metadata: Default::default(),
        assets,
    })
}

/// Persist a newly discovered directory, protecting any existing associations.
pub fn save_directory(folder: &Path, primary: Option<&Path>) -> anyhow::Result<PathBuf> {
    let manifest = discover_directory(folder, primary)?;
    manifest.validate()?;
    let path = folder.join(MANIFEST_FILE_NAME);
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut temp, &manifest)?;
    temp.persist_noclobber(&path)?;
    Ok(path)
}

/// Update only the requested association. Retain fields written by other
/// producers, including extensions unknown to this version.
pub fn save_binding(
    file: &Path,
    asset: &Path,
    session: &TraceSession,
    binding: &Binding,
) -> anyhow::Result<Binding> {
    save_binding_checked(file, asset, session, binding, None)
}

/// An editor can stay open while another window changes the same association.
pub fn save_binding_checked(
    file: &Path,
    asset: &Path,
    session: &TraceSession,
    binding: &Binding,
    loaded: Option<(&LinkedAsset, &LinkedAsset)>,
) -> anyhow::Result<Binding> {
    anyhow::ensure!(
        !session.metadata.ambiguous_stream,
        "select one application stream before binding a frame or pass"
    );
    let original = fs::read(file)?;
    let gzip = original.starts_with(&[31, 139]);
    let mut json: serde_json::Value = if gzip {
        serde_json::from_reader(flate2::read::MultiGzDecoder::new(original.as_slice()))?
    } else {
        serde_json::from_slice(&original)?
    };
    let manifest = InsightsManifest::deserialize(&json)?;
    manifest.validate()?;
    let primary = manifest.primary()?;
    let mut matching = manifest
        .assets
        .iter()
        .enumerate()
        .filter(|(_, a)| a.path == asset || manifest.resolve_asset_path(file, a) == asset);
    let (idx, linked) = matching.next().context("asset not found in manifest")?;
    anyhow::ensure!(
        !std::ptr::eq(linked, primary),
        "the primary trace cannot be bound to itself"
    );
    anyhow::ensure!(matching.next().is_none(), "ambiguous asset path");
    if let Some((source, previous)) = loaded {
        anyhow::ensure!(
            manifest.resolve_asset_path(file, primary) == source.path
                && primary.kind == source.kind
                && primary.columns == source.columns
                && linked.kind == previous.kind
                && linked.columns == previous.columns
                && linked.binding == previous.binding,
            "recording or binding changed, reload the manifest before saving"
        );
    }
    if linked.kind == ManifestAssetKind::RenderDoc
        && let Some(eid) = binding.event_id
    {
        anyhow::ensure!(
            (1..=u64::from(u32::MAX)).contains(&eid),
            "RenderDoc event ID must be between 1 and 4294967295"
        );
    }
    let mut updated = binding.clone();
    // Preserve the capture's provenance when re-binding. A new selection does not
    // make a diagnostic re-run part of the original recording.
    if let Some(run) = linked.binding.as_ref().and_then(|b| b.run_id.clone()) {
        updated.run_id = Some(run);
    }
    crate::binding::resolve(session, &updated).binding_target(&updated)?;
    let target = &mut json["assets"][idx]["binding"];
    let fields = serde_json::to_value(&updated)?;
    if let Some(object) = target.as_object_mut() {
        object.extend(fields.as_object().unwrap().clone());
    } else {
        *target = fields;
    }
    let folder = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(folder)?;
    if gzip {
        let mut encoder = flate2::write::GzEncoder::new(&mut tmp, flate2::Compression::default());
        serde_json::to_writer_pretty(&mut encoder, &json)?;
        encoder.finish()?;
    } else {
        serde_json::to_writer_pretty(&mut tmp, &json)?;
    }
    anyhow::ensure!(
        fs::read(file)? == original,
        "manifest changed during update"
    );
    tmp.persist(file)?;
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracy_and_jfr_keep_their_local_times_and_align_via_manifest_metadata() {
        use insights_model::{SourceFormat, TimeMapping};
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name);
        insights_tracy::write_sample_file(&path("engine.tracy")).unwrap();
        fs::write(
            path("runtime.jfr.json"),
            br#"{"recording":{"events":[
                {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00.002000001Z","duration":"PT0.003S"}}
            ]}}"#,
        ).unwrap();

        // Discover the frame-bearing file first. A directory alone does not
        // establish a clock association and opening it leaves JFR as a link.
        let bare = crate::open(root.path()).unwrap();
        assert_eq!(bare.primary.kind, ManifestAssetKind::Tracy);
        assert_eq!(bare.linked_assets.len(), 1);
        assert_eq!(bare.linked_assets[0].kind, ManifestAssetKind::Jfr);
        let raw = crate::open(&bare.linked_assets[0].path).unwrap().session;
        assert!(TimeMapping::calibrated(&bare.session, &raw).is_none());

        fs::write(path("engine.manifest.json"), br#"{
            "schema_version":1, "name":"engine",
            "metadata":{"run_id":"game","clock_id":"unix_realtime","clock_origin_ns":1767225600000000000,"clock_error_ns":7000},
            "assets":[{"kind":"tracy","path":"engine.tracy","primary":true}]
        }"#).unwrap();
        fs::write(
            path("runtime.manifest.json"),
            br#"{
            "schema_version":1, "name":"JVM",
            "metadata":{"run_id":"game","clock_error_ns":3000},
            "assets":[{"kind":"jfr","path":"runtime.jfr.json","primary":true}]
        }"#,
        )
        .unwrap();
        let engine = crate::open(&path("engine.manifest.json")).unwrap().session;
        let runtime = crate::open(&path("runtime.manifest.json")).unwrap().session;
        assert_eq!(engine.source_format, SourceFormat::Tracy);
        assert_eq!(runtime.source_format, SourceFormat::Jfr);
        let [frame] = engine.frames.as_slice() else {
            panic!("expected one frame")
        };
        assert_eq!((frame.start_ns, frame.end_ns), (1_000_000, 4_500_000));
        assert!(runtime.frames.is_empty());
        let park = runtime.tracks[0].slice(0, 0).unwrap();
        assert_eq!((park.start_ns, park.end_ns()), (0, 3_000_000));
        let (map, error) = TimeMapping::calibrated(&engine, &runtime).unwrap();
        assert_eq!(error, 10_000);
        assert_eq!(map.to_axis(park.start_ns.into()), 2_000_001);
        assert_eq!(
            map.clip_to_source(
                (frame.start_ns.into(), frame.end_ns.into()),
                (runtime.start_ns, runtime.end_ns)
            ),
            Some((0, 2_499_999))
        );
    }

    #[test]
    fn resolves_relative_assets_from_manifest_directory() {
        let manifest = InsightsManifest {
            schema_version: CURRENT_SCHEMA_VERSION,
            name: "Scene".to_owned(),
            metadata: ManifestMetadata::default(),
            assets: vec![ManifestAsset::new(
                ManifestAssetKind::Perfetto,
                "captures/frame.pftrace".into(),
            )],
        };
        assert_eq!(
            manifest.resolve_asset_path(
                Path::new("/tmp/session/insights.manifest.json"),
                &manifest.assets[0]
            ),
            PathBuf::from("/tmp/session/captures/frame.pftrace")
        );
    }

    #[test]
    fn primary_and_links_round_trip_without_rebinding_the_primary() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(MANIFEST_FILE_NAME);
        fs::write(root.path().join("trace.csv"), "FrameTime\n12\n14\n").unwrap();
        let original = r#"{"schema_version":1,"name":"v1","vendor":"intact","assets":[
            {"kind":"csv","path":"trace.csv","primary":true},
            {"kind":"rdc","path":"missing.rdc","binding":{"frame_id":0,"run_id":"rerun","event_id":17,"vendor_id":24}}
        ]}"#;
        fs::write(&file, original).unwrap();
        let bundle = load_bundle(&file).unwrap();
        assert!(bundle.primary.path.ends_with("trace.csv"));
        assert_eq!(bundle.linked_assets.len(), 1);
        let b = Binding {
            manual: true,
            frame_id: Some(1),
            ..Default::default()
        };
        assert!(save_binding(&file, &bundle.primary.path, &bundle.session, &b).is_err());
        let asset = &bundle.linked_assets[0].path;
        let mut wrong = b.clone();
        wrong.event_id = Some(29);
        assert!(save_binding(&file, asset, &bundle.session, &wrong).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        let stored = save_binding(&file, asset, &bundle.session, &b).unwrap();
        assert_eq!(stored.run_id.as_deref(), Some("rerun"));
        let updated: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(updated["vendor"], "intact");
        assert_eq!(updated["assets"][1]["binding"]["vendor_id"], 24);
        assert_eq!(updated["assets"][1]["binding"]["frame_id"], 1);
        assert!(updated["assets"][1]["binding"]["event_id"].is_null());
        assert_eq!(
            crate::open(&root.path().join("trace.csv"))
                .unwrap()
                .linked_assets
                .len(),
            0
        );
    }

    #[test]
    fn binding_requires_an_exact_marker_and_valid_renderdoc_event() {
        use crate::binding::{MatchKind, bind_any_domain, resolve};
        use insights_model::TrackDomain;

        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("trace.json"),
            r#"{"insights":{"run_id":"first"},"traceEvents":[
                {"ph":"X","name":"Frame","cat":"insights.frame","tid":1,"ts":0,"dur":10000,"args":{"frame_id":3,"domain":"cpu"}},
                {"ph":"X","name":"Draw","cat":"gpu","tid":2,"ts":100,"dur":9000,"args":{"frame_id":3,"domain":"gpu"}}
            ]}"#,
        )
        .unwrap();
        fs::write(root.path().join("linked.rdc"), "corrupt").unwrap();
        let file = save_directory(root.path(), Some(Path::new("trace.json"))).unwrap();
        assert!(save_directory(root.path(), None).is_err());
        let bundle = load_bundle(&file).unwrap();
        let save = |binding: &Binding| {
            save_binding(
                &file,
                &bundle.linked_assets[0].path,
                &bundle.session,
                binding,
            )
        };
        let mut binding = Binding {
            manual: true,
            run_id: bundle.session.metadata.run_id.clone(),
            frame_id: Some(3),
            marker_path: vec!["Frame".into()],
            ..Default::default()
        };
        let frame = bind_any_domain(&bundle.session, &binding).unwrap();
        assert_eq!(save(&frame).unwrap().domain, Some(TrackDomain::Cpu));

        let before = fs::read(&file).unwrap();
        binding.marker_path = vec!["CommandBuffer".into(), "Draw".into()];
        binding.event_id = Some(90);
        for err in [
            bind_any_domain(&bundle.session, &binding).unwrap_err(),
            save(&binding).unwrap_err(),
        ] {
            assert!(err.to_string().contains("exact marker path"));
        }
        binding.marker_path.remove(0);
        for id in [0, u64::from(u32::MAX) + 1] {
            binding.event_id = Some(id);
            assert!(
                save(&binding)
                    .unwrap_err()
                    .to_string()
                    .contains("RenderDoc event ID")
            );
        }
        assert_eq!(fs::read(&file).unwrap(), before);
        binding.event_id = Some(90);
        save(&binding).unwrap();
        let loaded = load_bundle(&file).unwrap();
        let stored = loaded.linked_assets[0].binding.as_ref().unwrap();
        assert_eq!(stored.event_id, Some(90));
        assert_eq!(resolve(&loaded.session, stored).kind, MatchKind::Manual);
        binding.frame_id = Some(90);
        assert!(save(&binding).is_err());
    }

    #[test]
    fn binding_a_preview_with_multiple_streams_leaves_the_manifest_intact() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("streams.csv"),
            "Application,ProcessID,FrameTime\none,1,12\ntwo,2,10\n",
        )
        .unwrap();
        fs::write(root.path().join("scene.rgp"), "test").unwrap();
        let file = save_directory(root.path(), None).unwrap();
        let before = fs::read(&file).unwrap();
        let bundle = load_bundle(&file).unwrap();
        let binding = Binding {
            manual: true,
            frame_id: Some(0),
            ..Default::default()
        };
        let err =
            save_binding(&file, Path::new("scene.rgp"), &bundle.session, &binding).unwrap_err();
        assert!(err.to_string().contains("select one application stream"));
        assert_eq!(fs::read(&file).unwrap(), before);
    }

    #[test]
    fn gzip_binding_preserves_edits_to_other_fields_and_rejects_stale_bindings() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("capture.manifest.json.gz");
        fs::write(root.path().join("trace.csv"), "FrameTime\n10\n12\n").unwrap();
        let write = |version| {
            let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({
                    "schema_version": 1, "name": "recording", "vendor": version,
                    "assets": [{"kind":"csv","path":"trace.csv","primary":true},
                               {"kind":"rdc","path":"sample.rdc"}]
                }),
            )
            .unwrap();
            fs::write(&file, out.finish().unwrap()).unwrap();
        };
        write(1);
        let discovered = discover_directory(root.path(), None).unwrap();
        assert_eq!(discovered.assets.len(), 1);
        assert_eq!(discovered.assets[0].path, Path::new("trace.csv"));
        let bundle = load_bundle(&file).unwrap();
        let asset = &bundle.linked_assets[0];
        let save = |id| {
            save_binding_checked(
                &file,
                &asset.path,
                &bundle.session,
                &Binding {
                    manual: true,
                    frame_id: Some(id),
                    ..Default::default()
                },
                Some((&bundle.primary, asset)),
            )
        };
        let mut changed = load(&file).unwrap();
        changed.assets[0].columns.process = Some("another process".into());
        let edited = serde_json::to_vec(&changed).unwrap();
        fs::write(&file, &edited).unwrap();
        assert!(save(1).is_err());
        assert_eq!(fs::read(&file).unwrap(), edited);
        write(2);
        save(1).unwrap();
        assert!(save(0).is_err());
        assert!(fs::read(&file).unwrap().starts_with(&[31, 139]));
        let json: serde_json::Value =
            serde_json::from_reader(crate::input(&file).unwrap()).unwrap();
        assert_eq!(json["vendor"], 2);
        assert_eq!(json["assets"][1]["binding"]["frame_id"], 1);
    }

    #[test]
    fn native_files_open_as_originals_without_fabricating_timing_data() {
        let root = tempfile::tempdir().unwrap();
        for file in [
            "demo.nsys-rep",
            "demo.utrace",
            "demo.ngfx-bincap",
            "demo.ngfx-gputrace",
            "demo.wpix",
        ] {
            let path = root.path().join(file);
            fs::write(&path, b"native viewer fixture").unwrap();
            let opened = crate::open(&path).unwrap();
            assert_eq!(opened.primary.path, path);
            assert!(opened.session.frames.is_empty());
            assert!(opened.linked_assets.is_empty());
        }
        fs::write(root.path().join("timing.csv"), "FrameTime\n10\n").unwrap();
        let preview = crate::open(root.path()).unwrap();
        assert!(preview.primary.path.ends_with("timing.csv"));
        assert_eq!(preview.linked_assets.len(), 5);
        assert!(!root.path().join(MANIFEST_FILE_NAME).exists());
    }

    #[test]
    fn manifest_name_check_rejects_arbitrary_json_files() {
        assert!(is_manifest_name(Path::new("insights.manifest.json")));
        assert!(is_manifest_name(Path::new("scene.insights.json")));
        assert!(!is_manifest_name(Path::new("package.json")));
        assert!(!is_manifest_name(Path::new("themes/echo.json")));
    }

    #[test]
    fn primary_rdc_fallback_merges_with_manifest_driver_without_conflict() {
        let root = tempfile::tempdir().unwrap();
        let rdc_path = root.path().join("capture.rdc");
        let mut bytes = b"RDOC\0\0\0\0".to_vec();
        bytes.extend_from_slice(&0x0102_u32.to_le_bytes());
        bytes.extend_from_slice(&32_u32.to_le_bytes());
        let mut version = [0_u8; 16];
        version[..5].copy_from_slice(b"v1.34");
        bytes.extend_from_slice(&version);
        fs::write(&rdc_path, bytes).unwrap();

        let manifest_path = root.path().join(MANIFEST_FILE_NAME);
        fs::write(
            &manifest_path,
            r#"{
                "schema_version": 1,
                "name": "rdc-with-driver",
                "metadata": { "driver": "Mesa 24.2.0" },
                "assets": [{ "kind": "rdc", "path": "capture.rdc", "primary": true }]
            }"#,
        )
        .unwrap();

        let manifest = load(&manifest_path).unwrap();
        let fallback_reader =
            |p: &Path, _kind: ManifestAssetKind, _cols: &crate::tabular::Columns| {
                insights_rdc::open_session(
                    p,
                    &insights_rdc::ReplayOptions {
                        python: Some(PathBuf::from("/nonexistent/insights-python")),
                        use_cache: false,
                        ..insights_rdc::ReplayOptions::default()
                    },
                )
            };
        let bundle = assemble_with(&manifest_path, manifest, &fallback_reader).unwrap();
        assert_eq!(bundle.metadata.driver.as_deref(), Some("Mesa 24.2.0"));
        assert_eq!(
            bundle
                .primary
                .rdc_metadata
                .as_ref()
                .and_then(|m| m.renderdoc_version.as_deref()),
            Some("v1.34")
        );
    }

    #[test]
    fn extensionless_names_are_attachments_and_gzipped_manifest_loads() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;

        for bare in ["json", "csv", "rdc", "pftrace", "tracy", "rgp"] {
            assert_eq!(
                ManifestAssetKind::from_path(Path::new(bare)),
                ManifestAssetKind::Attachment,
                "bare filename {bare:?} must not be misclassified"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let gz_path = dir.path().join("bundle.json.gz");
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(
            br#"{
                "schema_version": 1,
                "name": "gz-manifest",
                "assets": [{ "kind": "chrome_trace", "path": "trace.json", "primary": true }]
            }"#,
        )
        .unwrap();
        fs::write(&gz_path, enc.finish().unwrap()).unwrap();

        let loaded = load(&gz_path).expect("gzipped manifest must load cleanly");
        assert_eq!(loaded.name, "gz-manifest");
    }

    #[test]
    fn supported_trace_extensions_stay_in_sync_with_asset_kinds() {
        for &ext in SUPPORTED_TRACE_EXTENSIONS {
            if ext == "gz" {
                continue;
            }
            let sample = format!("capture.{ext}");
            assert_ne!(
                ManifestAssetKind::from_path(Path::new(&sample)),
                ManifestAssetKind::Attachment,
                "SUPPORTED_TRACE_EXTENSIONS entry {ext:?} must map to a known ManifestAssetKind"
            );
        }
    }
}
