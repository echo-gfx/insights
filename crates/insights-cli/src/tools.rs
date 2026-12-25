use crate::output::Output;
use anyhow::{Context, Result, bail, ensure};
use insights_i18n::{t, tf, tr};
use insights_tools::{ToolKind, discover};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

pub fn doctor(output: &Output) -> Result<()> {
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
    let settings = ["INSIGHTS_RENDERDOC_PYTHON", "INSIGHTS_PIX_STORAGE"].map(|key| {
        let ok = std::env::var_os(key)
            .map(PathBuf::from)
            .is_some_and(|p| p.is_absolute() && p.is_file());
        lines.push(format!(
            "{key} · {}",
            tr(if ok { "configured" } else { "unset or invalid" })
        ));
        json!({"env":key,"configured":ok})
    });
    output.write(&json!({"platform":std::env::consts::OS,"tracy":true,"rgp":true,"sqlite":true,"gui":cfg!(feature="gui"),"tools":entries,"settings":settings,"perf_event_paranoid":perf}),||lines.join("\n"))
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
    #[arg(short, long)]
    output: Option<PathBuf>,
}

pub fn replay(args: Replay) -> Result<()> {
    insights_ingest::rdc::scan_path(&args.path)?;
    let exe=args.python.or_else(||std::env::var_os("INSIGHTS_RENDERDOC_PYTHON").map(PathBuf::from)).context("set INSIGHTS_RENDERDOC_PYTHON or --python to a trusted interpreter with the renderdoc module")?;
    ensure!(
        exe.is_absolute() && insights_tools::is_executable(&exe),
        "expected absolute Python executable"
    );
    let mut cmd = Command::new(exe);
    cmd.env("PYTHONSAFEPATH", "1")
        .args(["-u", "-c", include_str!("../assets/rdc_worker.py")])
        .arg(args.path.canonicalize()?);
    let request = json!({"event":args.event});
    let response = cmd
        .arg(request.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()?;
    ensure!(
        response.status.success(),
        "replay worker exited with {}",
        response.status
    );
    let result: serde_json::Value =
        serde_json::from_slice(&response.stdout).context("invalid replay worker response")?;
    if let Some(error) = result["error"].as_str() {
        bail!("{error}");
    }
    if let Some(file) = args.output {
        fs::write(file, serde_json::to_vec_pretty(&result)?)?;
    } else {
        println!("{}", serde_json::to_string_pretty(&result)?);
    }
    Ok(())
}
