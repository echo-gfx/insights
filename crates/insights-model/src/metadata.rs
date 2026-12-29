//! Format identification, device info, capture metadata, and resource lifetime events.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceFormat {
    Synthetic,
    Perfetto,
    Tracy,
    RadeonGpuProfiler,
    RenderDoc,
    Manifest,
    ChromeTrace,
    PresentMon,
    MangoHud,
    FrameLog,
    NsightSystems,
    NsightGraphics,
    Pix,
    Unreal,
    TracyCsv,
    Jfr,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: Option<String>,
    pub vendor: Option<String>,
    pub backend: Option<String>,
}

/// Capture context shared by standalone traces and manifests.
/// A missing field is unknown. Never infer GPU model from the executable name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureMetadata {
    /// Producer application name, independent of per-run process and swapchain IDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    pub backend: Option<String>,
    pub commit_hash: Option<String>,
    pub branch: Option<String>,
    pub baseline_frame: Option<u64>,
    pub marker_namespace: Option<String>,
    pub run_id: Option<String>,
    pub scenario: Option<String>,
    pub phase: Option<String>,
    pub gpu: Option<String>,
    pub driver: Option<String>,
    pub resolution: Option<String>,
    pub quality: Option<String>,
    pub seed: Option<u64>,
    pub capture_mode: Option<String>,
    pub frame_source: Option<String>,
    /// Set by the reader when choosing a preview from multiple viable streams.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_stream: bool,
    /// Explicit trace subset. A restricted and a full trace are not equivalent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_prefix: Option<String>,
    pub clock_id: Option<String>,
    pub clock_origin_ns: Option<u64>,
    pub clock_error_ns: Option<u64>,
    pub warmup_frames: usize,
}

/// Explicit resource lifetime notifications. Counts cover the observed window only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResourceEvent {
    pub timestamp_ns: u64,
    pub resource_id: u64,
    pub bytes: u64,
    pub created: bool,
}
