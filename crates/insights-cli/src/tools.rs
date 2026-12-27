use crate::output::{Format, Output};
use anyhow::Result;
use insights_i18n::{t, tf, tr};
use insights_rdc::ReplayBackend;
use insights_tools::{ToolKind, discover, downloads::Scope};
use serde_json::json;
use std::{fs, path::PathBuf};

pub fn install_trace_processor(scope: Scope) -> Result<()> {
    let (installed, version) = insights_tools::trace_processor::install(scope)?;
    eprintln!(
        "{}",
        tf!(
            "cli.tools.installed_trace_processor",
            version = version,
            path = installed.display()
        )
    );
    Ok(())
}

pub fn doctor(output: &Output, download: Option<Scope>, clear_cache: bool) -> Result<()> {
    if clear_cache {
        let cleared = insights_tools::cache::clear_decode_caches()?;
        let mb = format!("{:.2}", cleared.bytes as f64 / (1024.0 * 1024.0));
        eprintln!(
            "{}",
            tf!(
                "cli.tools.cleared_decode_cache",
                files = cleared.files,
                mb = mb
            )
        );
    }
    if let Some(scope) = download {
        install_trace_processor(scope)?;
    }
    let mut lines = vec![
        format!(
            "Echo Insights {} · {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        ),
        tf!(
            "cli.tools.built_in_readers_perfetto_chrome",
            v = cfg!(feature = "gui")
        ),
    ];
    let mut entries = vec![];
    for &kind in ToolKind::ALL {
        let key = kind.environment_variable();
        let path = discover(kind).map(|v| v.executable);
        let override_set = std::env::var_os(key).is_some();
        let supported = kind.supported();
        let status = if !supported {
            "other platform"
        } else if path.is_some() {
            "found"
        } else if override_set {
            "invalid override"
        } else {
            "optional, missing"
        };
        lines.push(format!(
            "- {} ({}) · {} · {}",
            kind.display_name(),
            tr(kind.role()),
            tr(status),
            path.as_ref().and_then(|p| p.to_str()).unwrap_or(key)
        ));
        entries.push(json!({"name":kind.display_name(),"role":kind.role(),"env":key,"executable":path,"status":status}));
    }
    let perf = fs::read_to_string("/proc/sys/kernel/perf_event_paranoid")
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok());
    if let Some(v) = perf {
        lines.push(tf!("cli.tools.linux_perf_event_paranoid_kernel", v = v));
    }
    if cfg!(windows) {
        lines.push(t!("cli.tools.allow_etw_access_for_presentmon_run").into());
    }
    let rdc_replay = insights_rdc::backend_status();
    let (rdc_kind, rdc_detail) = match &rdc_replay.active {
        Some(ReplayBackend::Python { executable }) => {
            (tr("python"), executable.display().to_string())
        }
        Some(ReplayBackend::QRenderDoc { executable }) => {
            (tr("qrenderdoc fallback"), executable.display().to_string())
        }
        None => (
            tr("Unavailable"),
            "INSIGHTS_RENDERDOC_PYTHON / INSIGHTS_QRENDERDOC".to_owned(),
        ),
    };
    lines.push(tf!(
        "cli.tools.renderdoc_replay_backend",
        kind = rdc_kind,
        detail = rdc_detail
    ));
    let settings = ["INSIGHTS_RENDERDOC_PYTHON", "INSIGHTS_PIX_STORAGE"].map(|key| {
        let resolved = if key == "INSIGHTS_PIX_STORAGE" {
            insights_tools::resolve_pix_storage().ok().flatten()
        } else {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
        };
        let ok = resolved.is_some();
        lines.push(format!(
            "{key} · {}",
            tr(if ok { "configured" } else { "unset or invalid" })
        ));
        json!({"env":key,"configured":ok,"path":resolved})
    });
    let cache_stats = insights_tools::cache::decode_cache_stats();
    let cache_mb = format!("{:.2}", cache_stats.bytes as f64 / (1024.0 * 1024.0));
    let cache_path = cache_stats
        .root
        .as_ref()
        .map(|p| format!(" · {}", p.display()))
        .unwrap_or_default();
    lines.push(tf!(
        "cli.tools.decode_cache_line",
        files = cache_stats.files,
        mb = cache_mb,
        path = cache_path
    ));
    output.write(&json!({"platform":std::env::consts::OS,"tracy":true,"rgp":true,"rdc":true,"rdc_replay":rdc_replay,"sqlite":true,"gui":cfg!(feature="gui"),"tools":entries,"settings":settings,"decode_cache":{"files":cache_stats.files,"bytes":cache_stats.bytes,"path":cache_stats.root},"perf_event_paranoid":perf}),||lines.join("\n"))
}

#[derive(clap::Args)]
pub struct Replay {
    path: PathBuf,
    #[arg(help = t!("cli.tools.absolute_python_interpreter_path"))]
    #[arg(long)]
    python: Option<PathBuf>,
    #[arg(help = t!("cli.tools.look_up_a_single_action_id_instead"))]
    #[arg(long)]
    event: Option<u32>,
    #[arg(help = t!("cli.app.bypass_rdc_replay_cache"))]
    #[arg(long)]
    no_cache: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

pub fn replay(args: Replay) -> Result<()> {
    let output = Output {
        format: Format::Json,
        output: args.output,
    };
    output.check_input(&args.path)?;
    let use_cache = !args.no_cache && args.python.is_none();
    let options = insights_rdc::ReplayOptions {
        python: args.python,
        event: args.event,
        use_cache,
        ..insights_rdc::ReplayOptions::default()
    };
    let (capture, _) = insights_rdc::replay_with_options(&args.path, &options)?;
    output.emit(&serde_json::to_string_pretty(&capture)?)
}
