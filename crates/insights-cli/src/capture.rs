//! Explicit, trusted TOML recipes only. An imported capture cannot select a child program.
use crate::tools::tool;
use anyhow::{Context, Result, bail, ensure};
use insights_bridge::ToolKind;
use insights_ingest::{
    manifest::{self, InsightsManifest, ManifestAsset, ManifestAssetKind as Kind},
    tabular::Columns,
};
use insights_ir::CaptureMetadata;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Capture {
    #[default]
    Engine,
    Presentmon,
    Mangohud,
    Tracy,
    Perfetto,
    Nsys,
    External,
}

fn timeout() -> u64 {
    300
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    output: Option<PathBuf>,
    #[serde(default)]
    warmup_frames: usize,
    #[serde(default = "timeout")]
    timeout_seconds: u64,
    #[serde(default)]
    metadata: CaptureMetadata,
    #[serde(default)]
    columns: Columns,
    #[serde(default)]
    capture: Collector,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Collector {
    kind: Capture,
    file: Option<String>,
    command: Option<PathBuf>,
    args: Vec<String>,
    start_delay_ms: Option<u64>,
    /// A post-export command runs only after both children have succeeded.
    after: Vec<String>,
}
fn stamp() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
fn filename(file: &str) -> Result<()> {
    let path = Path::new(file);
    ensure!(
        path.file_name().is_some_and(|n| n == file)
            && !matches!(
                file,
                "summary.json"
                    | "analysis.json"
                    | "history.jsonl"
                    | "insights.manifest.json"
                    | "report.html"
            )
            && !file.ends_with(".log"),
        "choose a single, non-reserved filename for capture output"
    );
    Ok(())
}
fn resolve_exe(cwd: &Path, path: &Path) -> PathBuf {
    if path.components().count() > 1 {
        cwd.join(path)
    } else {
        path.to_owned()
    }
}
struct Running {
    child: Child,
    name: String,
}
impl Running {
    fn start(mut cmd: Command, dir: &Path, name: &str) -> Result<Self> {
        cmd.stdout(File::create(dir.join(format!("{name}.stdout.log")))?)
            .stderr(File::create(dir.join(format!("{name}.stderr.log")))?)
            .stdin(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("starting {name} {:?}", cmd.get_program()))?;
        Ok(Self {
            child,
            name: name.into(),
        })
    }
    fn done(&mut self) -> Result<bool> {
        if let Some(status) = self.child.try_wait()? {
            ensure!(
                status.success(),
                "{} exited with {status}. See {}.stderr.log",
                self.name,
                self.name
            );
            return Ok(true);
        }
        Ok(false)
    }
    fn wait(&mut self, deadline: Instant) -> Result<()> {
        while !self.done()? {
            tick(deadline, &self.name)?;
        }
        Ok(())
    }
}
fn tick(deadline: Instant, name: &str) -> Result<()> {
    ensure!(Instant::now() < deadline, "timeout waiting for {name}");
    std::thread::sleep(Duration::from_millis(15));
    Ok(())
}
impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        #[cfg(unix)]
        {
            // SAFETY: each child is launched in its own process group. Target
            // only the group owned by this still unreaped child.
            if let Ok(pid) = i32::try_from(self.child.id())
                && pid > 1
            {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &self.child.id().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Recording<'a> {
    recipe: &'a Recipe,
    cwd: &'a Path,
    dir: PathBuf,
    id: String,
    mode: &'static str,
    frame: Option<u64>,
    file: PathBuf,
}
impl Recording<'_> {
    fn command(&self, exe: &Path, args: &[String]) -> Command {
        let mut c = Command::new(resolve_exe(self.cwd, exe));
        c.current_dir(self.cwd)
            .envs(&self.recipe.env)
            .env("INSIGHTS_OUTPUT", &self.file)
            .env("INSIGHTS_RUN_DIR", &self.dir)
            .env("INSIGHTS_RUN_ID", &self.id)
            .env("INSIGHTS_CAPTURE_MODE", self.mode)
            .env_remove("INSIGHTS_TARGET_FRAME");
        if let Some(n) = self.frame {
            c.env("INSIGHTS_TARGET_FRAME", n.to_string());
        }
        if let Some(seed) = self.recipe.metadata.seed {
            c.env("INSIGHTS_SEED", seed.to_string());
        }
        if let Some(scene) = &self.recipe.metadata.scenario {
            c.env("INSIGHTS_SCENARIO", scene);
        }
        for arg in args {
            c.arg(
                arg.replace("{output}", &self.file.to_string_lossy())
                    .replace("{dir}", &self.dir.to_string_lossy())
                    .replace("{run_id}", &self.id)
                    .replace(
                        "{frame}",
                        &self.frame.map(|n| n.to_string()).unwrap_or_default(),
                    ),
            );
        }
        c
    }
    fn execute(&self) -> Result<()> {
        fs::create_dir(&self.dir)?;
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(self.recipe.timeout_seconds))
            .context("timeout too large")?;
        let mut app = self.command(&self.recipe.command, &self.recipe.args);
        let collector = &self.recipe.capture;
        let exe = |kind| {
            collector
                .command
                .clone()
                .map(Ok)
                .unwrap_or_else(|| tool(kind))
        };
        let sidecar = match collector.kind {
            Capture::Engine => None,
            Capture::Presentmon => {
                ensure!(cfg!(windows), "PresentMon live capture requires Windows");
                let mut cmd = self.command(&exe(ToolKind::PresentMon)?, &collector.args);
                cmd.arg("--process_name")
                    .arg(
                        self.recipe
                            .command
                            .file_name()
                            .context("missing application name")?,
                    )
                    .arg("--output_file")
                    .arg(&self.file)
                    .args(["--terminate_on_proc_exit", "--session_name", &self.id]);
                Some(cmd)
            }
            Capture::Mangohud => {
                ensure!(
                    cfg!(target_os = "linux") && !self.dir.to_string_lossy().contains(','),
                    "MangoHud requires Linux and a path without commas"
                );
                // MangoHud 0.8.4 skips the autostart timer while no_display
                // is set. Keep its frame updates active with a transparent HUD.
                let mut wrapper = self.command(&exe(ToolKind::MangoHud)?, &collector.args);
                wrapper.arg(app.get_program()).args(app.get_args()).env(
                    "MANGOHUD_CONFIG",
                    format!(
                        "alpha=0,background_alpha=0,autostart_log=1,log_interval=0,output_folder={}",
                        self.dir.display()
                    ),
                );
                app = wrapper;
                None
            }
            Capture::Tracy => {
                let mut cmd = self.command(&exe(ToolKind::TracyCapture)?, &collector.args);
                cmd.arg("-o").arg(&self.file);
                Some(cmd)
            }
            Capture::Perfetto => {
                ensure!(
                    !collector.args.is_empty(),
                    "specify Perfetto config and duration in capture.args"
                );
                let mut cmd = self.command(&exe(ToolKind::Perfetto)?, &collector.args);
                cmd.arg("-o").arg(&self.file);
                Some(cmd)
            }
            Capture::Nsys => {
                let mut wrapper = self.command(&exe(ToolKind::Nsys)?, &[]);
                wrapper
                    .arg("profile")
                    .args(
                        self.command(&self.recipe.command, &collector.args)
                            .get_args(),
                    )
                    .arg("--output")
                    .arg(self.dir.join("capture"))
                    .arg(app.get_program())
                    .args(app.get_args());
                app = wrapper;
                None
            }
            Capture::External => Some(
                self.command(
                    collector
                        .command
                        .as_deref()
                        .context("external capture requires capture.command")?,
                    &collector.args,
                ),
            ),
        };
        let mut watcher = sidecar
            .map(|c| Running::start(c, &self.dir, "capture"))
            .transpose()?;
        if let Some(w) = &mut watcher {
            let delay = Duration::from_millis(collector.start_delay_ms.unwrap_or(200));
            let start = Instant::now();
            while start.elapsed() < delay {
                ensure!(!w.done()?, "collector exited before application launch");
                tick(deadline, "collector startup")?;
            }
        }
        let mut child = Running::start(app, &self.dir, "app")?;
        while !child.done()? {
            if let Some(w) = &mut watcher {
                w.done()?;
            }
            tick(deadline, "application")?;
        }
        if let Some(w) = &mut watcher {
            w.wait(deadline)?;
        }
        if collector.kind == Capture::Mangohud && !self.file.exists() {
            let mut logs = vec![];
            for e in fs::read_dir(&self.dir)? {
                let f = e?.path();
                if f.extension().is_some_and(|v| v == "csv")
                    && !f.to_string_lossy().ends_with("_summary.csv")
                {
                    logs.push(f);
                }
            }
            ensure!(
                logs.len() == 1,
                "expected one MangoHud log, found {}",
                logs.len()
            );
            fs::rename(&logs[0], &self.file)?;
        }
        if collector.kind == Capture::Nsys {
            let mut export = self.command(&exe(ToolKind::Nsys)?, &[]);
            export
                .args(["export", "--type", "sqlite", "--output"])
                .arg(&self.file)
                .arg(self.dir.join("capture.nsys-rep"));
            Running::start(export, &self.dir, "export")?.wait(deadline)?;
        }
        if let Some((exe, args)) = collector.after.split_first() {
            Running::start(self.command(Path::new(exe), args), &self.dir, "after")?
                .wait(deadline)?;
        }
        Ok(())
    }
}

pub fn collect(config: &Path, output: Option<&Path>, frame: Option<u64>) -> Result<PathBuf> {
    let config = config.canonicalize()?;
    let root = config.parent().context("expected recipe file")?;
    let r: Recipe = toml::from_str(&fs::read_to_string(&config)?).context(
        "invalid single-capture recipe. Remove repeat, warmup_runs, policy and diagnostic settings",
    )?;
    ensure!(
        r.timeout_seconds > 0 && !r.command.as_os_str().is_empty(),
        "specify command and a positive timeout"
    );
    let cwd = root
        .join(r.cwd.as_deref().unwrap_or(Path::new(".")))
        .canonicalize()?;
    let output = output
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(r.output.as_deref().unwrap_or(Path::new("captures"))));
    let default_file = match r.capture.kind {
        Capture::Presentmon | Capture::Mangohud => "frames.csv",
        Capture::Tracy => "trace.tracy",
        Capture::Perfetto => "trace.pftrace",
        Capture::Nsys => "capture.sqlite",
        _ => "trace.json",
    };
    let file = r.capture.file.as_deref().unwrap_or(default_file);
    filename(file)?;
    if r.capture.kind == Capture::Engine
        && (r.capture.command.is_some() || !r.capture.args.is_empty())
    {
        bail!("use capture.kind = 'external' to launch a sidecar");
    }
    if r.capture.kind == Capture::Tracy {
        ensure!(
            cfg!(feature = "tracy"),
            "enable tracy or use an external CSV exporter"
        );
    }
    if r.capture.kind == Capture::Nsys {
        ensure!(
            cfg!(feature = "sqlite"),
            "enable sqlite for Nsight Systems captures"
        );
    }
    fs::create_dir_all(&output)?;
    let output = output.canonicalize()?;
    let id = format!("{}-{}", stamp()?, std::process::id());
    let dir = output.join(&id);
    let mode = if r.capture.kind == Capture::Nsys {
        "profile"
    } else {
        "normal"
    };
    let recording = Recording {
        recipe: &r,
        cwd: &cwd,
        file: dir.join(file),
        dir: dir.clone(),
        id: id.clone(),
        mode,
        frame,
    };
    if let Some(n) = frame {
        eprintln!("Requesting frame {n}. Verify the captured frame in the producer.");
    }
    recording
        .execute()
        .with_context(|| format!("capture failed in {}", dir.display()))?;
    ensure!(
        recording.file.is_file() && recording.file.metadata()?.len() > 0,
        "missing or empty capture {}",
        recording.file.display()
    );
    let mut asset = ManifestAsset::new(Kind::from_path(&recording.file), file.into());
    ensure!(
        asset.kind != Kind::Attachment,
        "unsupported capture format. Raw output kept at {}",
        recording.file.display()
    );
    asset.primary = true;
    asset.columns = r.columns;
    let mut metadata = r.metadata;
    metadata.run_id = Some(id.clone());
    metadata.capture_mode = Some(mode.into());
    metadata.warmup_frames = metadata.warmup_frames.max(r.warmup_frames);
    let mut assets = vec![asset];
    if r.capture.kind == Capture::Nsys {
        ensure!(
            dir.join("capture.nsys-rep").is_file(),
            "missing native Nsight Systems report"
        );
        assets.push(ManifestAsset::new(
            Kind::NsightSystems,
            "capture.nsys-rep".into(),
        ));
    }
    let manifest = InsightsManifest {
        schema_version: manifest::CURRENT_SCHEMA_VERSION,
        name: format!(
            "{} / {id}",
            metadata.scenario.as_deref().unwrap_or("Capture")
        ),
        metadata,
        assets,
    };
    let path = dir.join(manifest::MANIFEST_FILE_NAME);
    // Check the output before publishing the manifest. A failed run leaves its logs and raw files.
    manifest::assemble(&path, manifest.clone())
        .with_context(|| format!("invalid recording in {}", dir.display()))?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(&mut temp, &manifest)?;
    temp.persist_noclobber(&path)?;
    Ok(dir)
}
