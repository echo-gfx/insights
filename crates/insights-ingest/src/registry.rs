//! Single source of truth for supported capture/trace formats, extensions, and labels.

use std::path::Path;

use crate::manifest::ManifestAssetKind;

/// Declarative metadata for a supported capture or trace format.
#[derive(Clone, Copy, Debug)]
pub struct FormatSpec {
    pub kind: ManifestAssetKind,
    pub label: &'static str,
    pub extensions: &'static [&'static str],
    pub timeline_capable: bool,
}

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
    "pix3",
    "wpix",
    "ngfx-gputrace",
    "ngfx-capture",
    "ngfx-bincap",
    "rdc",
    "jfr",
];

/// Declarative registry mapping asset kinds to their extensions, labels, and capabilities.
pub const FORMAT_SPECS: &[FormatSpec] = &[
    FormatSpec {
        kind: ManifestAssetKind::Perfetto,
        label: "Perfetto trace",
        extensions: &["pftrace", "perfetto-trace", "pb"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::Tracy,
        label: "Tracy trace",
        extensions: &["tracy"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::RadeonGpuProfiler,
        label: "RGP trace",
        extensions: &["rgp"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::RenderDoc,
        label: "RenderDoc capture",
        extensions: &["rdc"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::ChromeTrace,
        label: "Chrome Trace",
        extensions: &["json"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::Csv,
        label: "CSV",
        extensions: &["csv"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::FrameLog,
        label: "Frame log",
        extensions: &[],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::PresentMon,
        label: "PresentMon",
        extensions: &["etl"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::MangoHud,
        label: "MangoHud",
        extensions: &[],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::Jfr,
        label: "JDK Flight Recorder",
        extensions: &["jfr"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::NsightSystems,
        label: "Nsight Systems",
        extensions: &["nsys-rep", "sqlite", "sqlite3"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::NsightGraphics,
        label: "Nsight Graphics",
        extensions: &["ngfx-gputrace", "ngfx-capture", "ngfx-bincap"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::Pix,
        label: "PIX",
        extensions: &["wpix", "pix3"],
        timeline_capable: true,
    },
    FormatSpec {
        kind: ManifestAssetKind::Attachment,
        label: "Attachment",
        extensions: &[],
        timeline_capable: false,
    },
];

/// Returns the [`FormatSpec`] for `kind`.
pub const fn spec_for(kind: ManifestAssetKind) -> &'static FormatSpec {
    let mut i = 0;
    while i < FORMAT_SPECS.len() {
        let spec = &FORMAT_SPECS[i];
        if spec.kind as u8 == kind as u8 {
            return spec;
        }
        i += 1;
    }
    &FORMAT_SPECS[FORMAT_SPECS.len() - 1]
}

/// Returns the display label for `kind`.
pub const fn label_for(kind: ManifestAssetKind) -> &'static str {
    spec_for(kind).label
}

/// Infers the [`ManifestAssetKind`] for a file path from its extension(s).
pub fn kind_from_path(path: &Path) -> ManifestAssetKind {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let trimmed = name.trim_end_matches(".gz");
    if trimmed.ends_with(".jfr.json") {
        return ManifestAssetKind::Jfr;
    }
    let ext = trimmed.rsplit_once('.').map_or("", |(_, ext)| ext);
    if !ext.is_empty() {
        for spec in FORMAT_SPECS {
            if spec.extensions.contains(&ext) {
                return spec.kind;
            }
        }
    }
    ManifestAssetKind::Attachment
}
