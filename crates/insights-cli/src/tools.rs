use crate::Output;
use anyhow::{Context, Result, bail, ensure};
use insights_bridge::{ToolKind, discover};
use insights_i18n::{tr, tr_format};
use insights_ingest::manifest::ManifestAssetKind as Kind;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn tool(kind: ToolKind) -> Result<PathBuf> {
    discover(kind).map(|i| i.executable).with_context(|| {
        format!(
            "{} not found. Set {} to the absolute executable path",
            kind.display_name(),
            kind.environment_variable()
        )
    })
}

pub fn doctor(output: &Output) -> Result<()> {
    let mut lines = vec![
        format!(
            "Echo Insights {} · {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        ),
        tr_format!(
            "Offline: Perfetto, Chrome Trace, frame logs, timing CSV, RDC headers. Native Tracy {} · RGP {} · SQLite {} · desktop {}",
            cfg!(feature = "tracy"),
            cfg!(feature = "rgp"),
            cfg!(feature = "sqlite"),
            cfg!(feature = "gui")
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
        lines.push(tr_format!(
            "Linux perf_event_paranoid = {}. Kernel tracing may require separate permissions.",
            v
        ));
    }
    if cfg!(windows) {
        lines.push(tr("Allow ETW access for PresentMon. Run with the permissions appropriate for your machine.").into());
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
    output.write(&json!({"platform":std::env::consts::OS,"tracy":cfg!(feature="tracy"),"rgp":cfg!(feature="rgp"),"sqlite":cfg!(feature="sqlite"),"gui":cfg!(feature="gui"),"tools":entries,"settings":settings,"perf_event_paranoid":perf}),||lines.join("\n"))
}

pub fn export(path: &Path, output: &Path, gpu: bool) -> Result<()> {
    let path = path.canonicalize()?;
    ensure!(!output.exists(), "export destination exists");
    let status = match Kind::from_path(&path) {
        Kind::Tracy => {
            ensure!(
                output.extension().is_some_and(|s| s == "csv"),
                "Tracy export requires .csv"
            );
            let exe = tool(ToolKind::TracyExport)?;
            let tmp = tempfile::NamedTempFile::new_in(
                output
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?;
            let result = Command::new(exe)
                .arg(if gpu { "-g" } else { "-u" })
                .arg(path)
                .stdout(tmp.reopen()?)
                .status()?;
            if result.success() {
                tmp.persist_noclobber(output)?;
            }
            result
        }
        Kind::NsightSystems if path.extension().is_some_and(|s| s == "nsys-rep") => {
            ensure!(
                !gpu && output.extension().is_some_and(|s| s == "sqlite"),
                "nsys export requires .sqlite and no --gpu"
            );
            Command::new(tool(ToolKind::Nsys)?)
                .args(["export", "--type", "sqlite", "--output"])
                .arg(output)
                .arg(path)
                .status()?
        }
        _ => bail!("expected a .tracy or .nsys-rep file"),
    };
    ensure!(
        status.success() && output.metadata()?.len() > 0,
        "exporter failed: {status}"
    );
    Ok(())
}

#[derive(clap::Args)]
pub struct Replay {
    path: PathBuf,
    #[arg(help = tr("Absolute Python interpreter path with the matching RenderDoc module available"))]
    #[arg(long)]
    python: Option<PathBuf>,
    #[arg(help = tr("Look up a single action ID instead of listing all actions"))]
    #[arg(long)]
    event: Option<u32>,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

pub fn replay(args: Replay) -> Result<()> {
    insights_ingest::rdc::scan_path(&args.path)?;
    let exe=args.python.or_else(||std::env::var_os("INSIGHTS_RENDERDOC_PYTHON").map(PathBuf::from)).context("set INSIGHTS_RENDERDOC_PYTHON or --python to a trusted interpreter with the renderdoc module")?;
    ensure!(
        exe.is_absolute() && insights_bridge::is_executable(&exe),
        "expected absolute Python executable"
    );
    let mut cmd = Command::new(exe);
    cmd.env("PYTHONSAFEPATH", "1")
        .args(["-u", "-c", include_str!("rdc_worker.py")])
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
