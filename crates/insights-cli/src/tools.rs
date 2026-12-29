use crate::output::Output;
use anyhow::Result;
use insights_tools::{ToolKind, discover};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

pub fn diagnostics() -> Value {
    let mut tools = Vec::new();
    for &kind in ToolKind::ALL {
        let key = kind.environment_variable();
        let path = discover(kind).map(|tool| tool.executable);
        let status = if !kind.supported() {
            "other platform"
        } else if path.is_some() {
            "found"
        } else if std::env::var_os(key).is_some() {
            "invalid override"
        } else {
            "optional, missing"
        };
        tools.push(json!({
            "name": kind.display_name(),
            "role": kind.role(),
            "env": key,
            "executable": path,
            "status": status,
        }));
    }
    let settings = ["INSIGHTS_RENDERDOC_PYTHON", "INSIGHTS_PIX_STORAGE"].map(|key| {
        let path = if key == "INSIGHTS_PIX_STORAGE" {
            insights_tools::resolve_pix_storage().ok().flatten()
        } else {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
        };
        json!({"env": key, "configured": path.is_some(), "path": path})
    });
    let perf = fs::read_to_string("/proc/sys/kernel/perf_event_paranoid")
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok());
    let cache = insights_tools::cache::decode_cache_stats();
    json!({
        "platform": std::env::consts::OS,
        "gui": cfg!(feature = "gui"),
        "tracy": true,
        "rgp": true,
        "rdc": true,
        "rdc_replay": insights_rdc::backend_status(),
        "sqlite": true,
        "tools": tools,
        "settings": settings,
        "decode_cache": {"files": cache.files, "bytes": cache.bytes, "path": cache.root},
        "perf_event_paranoid": perf,
    })
}

#[derive(clap::Args)]
pub struct Replay {
    path: PathBuf,
    /// Absolute path to Python with the RenderDoc module
    #[arg(long)]
    python: Option<PathBuf>,
    /// Return a single RenderDoc action by event ID
    #[arg(long)]
    event: Option<u32>,
    /// Bypass the replay cache
    #[arg(long)]
    no_cache: bool,
    #[command(flatten)]
    output: Output,
}

impl Replay {
    pub fn run(self) -> Result<()> {
        self.output.check_input(&self.path)?;
        let options = insights_rdc::ReplayOptions {
            use_cache: !self.no_cache && self.python.is_none(),
            python: self.python,
            event: self.event,
            ..Default::default()
        };
        let (capture, _) = insights_rdc::replay_with_options(&self.path, &options)?;
        self.output.write(&capture)
    }
}
