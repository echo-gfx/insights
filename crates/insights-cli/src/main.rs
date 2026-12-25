//! Echo Insights command line. Opening data never runs an embedded command.
mod capture;
mod report;
mod tools;

use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use insights_i18n::{Language, set_locale, tr, tr_format};
use insights_ingest::{
    manifest::{self, ManifestAssetKind},
    synthetic::{SyntheticConfig, generate},
};
use insights_ir::TrackDomain;
use insights_query::{
    analysis::{DEFAULT_BUDGET_NS, analyze},
    comparison::compare,
};
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "insights",
    version,
    about = tr("Follow a frame or pass from a local trace into a graphics debugger")
)]
struct Cli {
    #[arg(help = tr("Language of human-readable CLI output and reports. The GUI uses Settings"))]
    #[arg(long, global = true, value_parser = ["en", "zh-CN", "system"], default_value = "en")]
    lang: String,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = tr("Open a timeline or a pair of traces in the desktop workbench"))]
    #[cfg(feature = "gui")]
    Gui {
        source: Option<PathBuf>,
        #[arg(long)]
        compare: Option<PathBuf>,
    },
    #[command(about = tr("Print frame statistics, GPU event coverage and the most expensive markers"))]
    Summary {
        path: PathBuf,
        #[command(flatten)]
        options: SummaryOptions,
    },
    #[command(about = tr("Inspect spikes, over-budget runs, contributing passes, counters and flow delays"))]
    Analyze {
        path: PathBuf,
        #[command(flatten)]
        options: AnalyzeOptions,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = tr("Write an offline report, optionally comparing a second recording"))]
    Report {
        path: PathBuf,
        #[arg(long, short)]
        output: Option<PathBuf>,
        #[arg(long, default_value = "html")]
        format: Format,
        #[arg(long)]
        base: Option<PathBuf>,
        #[command(flatten)]
        options: AnalyzeOptions,
    },
    #[command(about = tr("Compare two recordings for investigation. Differences never set an exit code"))]
    Compare {
        base: PathBuf,
        head: PathBuf,
        #[arg(long, default_value = "all")]
        domain: Domain,
        #[arg(long, default_value_t = 0)]
        warmup_frames: usize,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = tr("List built-in readers and optional local tools, without launching any"))]
    Doctor {
        #[command(flatten)]
        output: Output,
    },
    #[command(about = tr("Save a directory of related captures as insights.manifest.json"))]
    Bundle {
        directory: PathBuf,
        #[arg(long)]
        primary: Option<PathBuf>,
    },
    #[command(about = tr("Show how linked evidence maps to the primary trace"))]
    Links {
        path: PathBuf,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = tr("Bind a linked asset to an explicit frame or marker in an existing manifest"))]
    Bind {
        manifest: PathBuf,
        asset: PathBuf,
        #[arg(long)]
        frame: u64,
        #[arg(long)]
        event: Option<u64>,
        #[arg(long)]
        pass_id: Option<u64>,
        #[arg(long)]
        queue: Option<String>,
        #[arg(long)]
        marker: Vec<String>,
        #[arg(long)]
        occurrence: Option<usize>,
        #[arg(long)]
        domain: Option<Domain>,
    },
    #[command(about = tr("Collect one recording using a trusted local TOML recipe"))]
    Capture {
        config: PathBuf,
        #[arg(help = tr("Parent for the new session directory"))]
        #[arg(long, short)]
        output: Option<PathBuf>,
        #[arg(help = tr("Request this frame from a cooperating engine or collector"))]
        #[arg(long)]
        frame: Option<u64>,
    },
    #[command(about = tr("List or look up events in a trusted RenderDoc capture"))]
    Replay(tools::Replay),
    #[command(about = tr("Use the installed official exporter for .tracy or .nsys-rep"))]
    Export {
        path: PathBuf,
        #[arg(long, short)]
        output: PathBuf,
        #[arg(long)]
        gpu: bool,
    },
    #[command(about = tr("Development helpers with synthetic data"))]
    Dev {
        #[command(subcommand)]
        command: Dev,
    },
}
#[derive(Subcommand)]
enum Dev {
    Summary {
        #[command(flatten)]
        options: SummaryOptions,
        #[command(flatten)]
        data: Synthetic,
    },
    #[cfg(feature = "gui")]
    Gui {
        #[arg(long, default_value_t = 100_000)]
        slices: usize,
        #[arg(long, default_value_t = 120)]
        frames: usize,
    },
}
#[derive(Args)]
struct Synthetic {
    #[arg(long, default_value_t = 0x4543_484f)]
    seed: u64,
    #[arg(long, default_value_t = 1_000_000)]
    slices: usize,
    #[arg(long, default_value_t = 120)]
    frames: usize,
}
impl Synthetic {
    fn config(&self) -> SyntheticConfig {
        SyntheticConfig {
            seed: self.seed,
            slice_count: self.slices,
            frame_count: self.frames,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Domain {
    All,
    Cpu,
    Gpu,
    Other,
}
impl Domain {
    fn optional(self) -> Option<TrackDomain> {
        match self {
            Self::All => None,
            Self::Cpu => Some(TrackDomain::Cpu),
            Self::Gpu => Some(TrackDomain::Gpu),
            Self::Other => Some(TrackDomain::Other),
        }
    }
}
#[derive(Args)]
struct SummaryOptions {
    #[arg(long, default_value_t = 10)]
    top: usize,
    #[arg(long, default_value = "all")]
    domain: Domain,
    #[command(flatten)]
    output: Output,
}
#[derive(Args)]
struct AnalyzeOptions {
    #[arg(long, conflicts_with = "fps")]
    budget_ms: Option<f64>,
    #[arg(long)]
    fps: Option<u32>,
    #[arg(long, default_value_t = 0)]
    warmup_frames: usize,
    #[arg(long, default_value_t = 10)]
    top: usize,
}
impl AnalyzeOptions {
    fn budget(&self) -> Result<u64> {
        if let Some(fps) = self.fps {
            ensure!((1..=1_000_000_000).contains(&fps), "invalid FPS");
            return Ok((1e9 / fps as f64).round() as u64);
        }
        if let Some(ms) = self.budget_ms {
            ensure!(
                ms.is_finite() && ms >= 0.000001 && ms < u64::MAX as f64 / 1e6,
                "invalid frame budget"
            );
            return Ok((ms * 1e6).round() as u64);
        }
        Ok(DEFAULT_BUDGET_NS)
    }
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Format {
    Markdown,
    Json,
    Html,
}
#[derive(Args)]
struct Output {
    #[arg(long, default_value = "markdown")]
    format: Format,
    #[arg(long, short)]
    output: Option<PathBuf>,
}
impl Output {
    fn write(&self, data: &impl serde::Serialize, markdown: impl FnOnce() -> String) -> Result<()> {
        let text = match self.format {
            Format::Json => serde_json::to_string_pretty(data)?,
            Format::Markdown => markdown(),
            Format::Html => report::page(
                "Echo Insights",
                &format!("<pre>{}</pre>", report::escape(&markdown())),
            ),
        };
        self.emit(&text)
    }
    fn emit(&self, text: &str) -> Result<()> {
        if let Some(file) = &self.output {
            fs::write(file, text)?;
        } else {
            println!("{text}");
        }
        Ok(())
    }
}

// Clap constructs help before returning a parsed Cli. Read the language
// early for help and migration notices, leaving validation to clap.
fn presentation_options() -> (Language, Option<String>) {
    let mut args = std::env::args_os().skip(1);
    let mut language = Language::English;
    let mut command = None;
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else { continue };
        if arg == "--" {
            break;
        }
        let value = if arg == "--lang" {
            args.next().and_then(|v| v.into_string().ok())
        } else if let Some(v) = arg.strip_prefix("--lang=") {
            Some(v.to_owned())
        } else {
            if command.is_none() {
                command = Some(arg.to_owned());
            }
            continue;
        };
        language = match value.as_deref() {
            Some("zh-CN") => Language::SimplifiedChinese,
            Some("system") => Language::System,
            _ => Language::English,
        };
    }
    (language, command)
}

fn main() -> ExitCode {
    let (language, command) = presentation_options();
    set_locale(language.resolve());
    // Git treats ordinary usage failures as bad revisions. Abort retired jobs explicitly.
    if let Some(command) = command.as_deref() {
        let migration = match command {
            "run" => Some(
                "use 'capture RECIPE' for one recording. Remove repeat, warmup_runs, diagnostic and policy from the recipe",
            ),
            "diff" => Some(
                "use 'compare BASE HEAD' for descriptive differences only. Move pass/fail decisions to your CI",
            ),
            "trend" | "history" => Some(
                "open an individual recording with 'report' or 'gui'. Existing history files are unchanged",
            ),
            "bisect" | "bisect-run" => {
                Some("use your own revision test. 'compare' does not classify revisions")
            }
            _ => None,
        };
        if let Some(message) = migration {
            eprintln!("error: '{command}' was removed. {message}.");
            return ExitCode::from(if command == "bisect-run" { 128 } else { 1 });
        }
    }
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            if e.kind() == clap::error::ErrorKind::UnknownArgument {
                let hint = match command.as_deref() {
                    Some("replay") => Some(
                        "Use 'replay CAPTURE.rdc [--event ID]' for action lookup. Inspect timings and resources in RenderDoc.",
                    ),
                    Some("compare" | "report") => Some(
                        "These commands compare two recordings. Keep thresholds and pass/fail decisions in the calling test system.",
                    ),
                    _ => None,
                };
                if let Some(hint) = hint {
                    eprintln!("{hint}");
                }
            }
            return if e.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Option<Command>) -> Result<()> {
    let Some(command) = command else {
        #[cfg(feature = "gui")]
        insights_ui::run(None, None);
        #[cfg(not(feature = "gui"))]
        <Cli as clap::CommandFactory>::command().print_help()?;
        return Ok(());
    };
    match command {
        #[cfg(feature = "gui")]
        Command::Gui { source, compare } => insights_ui::run(source, compare),
        Command::Summary { path, options } => {
            if ManifestAssetKind::from_path(&path) == ManifestAssetKind::RenderDoc {
                let meta = insights_ingest::rdc::scan_path(&path)?;
                options.output.write(&meta, || {
                    tr_format!(
                        "RenderDoc capture: {}\nSize: {} bytes\nHeader version: {:?}\nRenderDoc version: {}",
                        path.display(),
                        meta.file_size_bytes,
                        meta.header_version,
                        meta.renderdoc_version.as_deref().unwrap_or(tr("unknown"))
                    )
                })?;
            } else {
                report::summary(&insights_ingest::open(&path)?.session, &options)?;
            }
        }
        Command::Analyze {
            path,
            options,
            output,
        } => {
            let bundle = insights_ingest::open(&path)?;
            let a = analyze(
                &bundle.session,
                options.budget()?,
                options.warmup_frames,
                options.top,
            );
            if output.format == Format::Html {
                output.emit(&report::html(&bundle, &a, None))?;
            } else {
                output.write(&a, || report::analysis(&a))?;
            }
        }
        Command::Report {
            path,
            output,
            format,
            base,
            options,
        } => {
            let bundle = insights_ingest::open(&path)?;
            let budget = options.budget()?;
            let a = analyze(&bundle.session, budget, options.warmup_frames, options.top);
            let comparison = if let Some(path) = base {
                let base = insights_ingest::open(&path)?;
                Some(compare(
                    &base.session,
                    &bundle.session,
                    options.warmup_frames,
                    budget,
                    None,
                ))
            } else {
                None
            };
            let destination = Output { format, output };
            match format {
                Format::Html => {
                    destination.emit(&report::html(&bundle, &a, comparison.as_ref()))?
                }
                Format::Json => {
                    destination.emit(&serde_json::to_string_pretty(&serde_json::json!({
                        "metadata": bundle.session.metadata, "source": bundle.session.source_format,
                        "analysis": a, "comparison": comparison
                    }))?)?
                }
                Format::Markdown => {
                    let mut text = report::analysis(&a);
                    if let Some(c) = &comparison {
                        text.push_str(&report::diff(c));
                    }
                    destination.emit(&text)?;
                }
            }
        }
        Command::Compare {
            base,
            head,
            domain,
            warmup_frames,
            output,
        } => {
            let base = insights_ingest::open(&base)?;
            let head = insights_ingest::open(&head)?;
            let c = compare(
                &base.session,
                &head.session,
                warmup_frames,
                DEFAULT_BUDGET_NS,
                domain.optional(),
            );
            if output.format == Format::Html {
                output.emit(&report::page(
                    tr("Capture comparison"),
                    &report::diff_html(&c),
                ))?;
            } else {
                output.write(&c, || report::diff(&c))?;
            }
        }
        Command::Doctor { output } => tools::doctor(&output)?,
        Command::Bundle { directory, primary } => {
            let file = manifest::save_directory(&directory, primary.as_deref())?;
            println!("{}", file.display());
        }
        Command::Links { path, output } => report::links(&insights_ingest::open(&path)?, &output)?,
        Command::Bind {
            manifest: file,
            asset,
            frame,
            event,
            pass_id,
            queue,
            marker,
            occurrence,
            domain,
        } => {
            let bundle = manifest::load_bundle(&file)?;
            let b = manifest::Binding {
                manual: true,
                run_id: bundle.session.metadata.run_id.clone(),
                frame_id: Some(frame),
                pass_id,
                event_id: event,
                queue,
                marker_path: marker,
                occurrence,
                domain: domain.and_then(Domain::optional),
                ..Default::default()
            };
            manifest::save_binding(&file, &asset, &bundle.session, &b)?;
        }
        Command::Capture {
            config,
            output,
            frame,
        } => {
            let path = capture::collect(&config, output.as_deref(), frame)?;
            println!("{}", path.display());
        }
        Command::Replay(args) => tools::replay(args)?,
        Command::Export { path, output, gpu } => tools::export(&path, &output, gpu)?,
        Command::Dev { command } => match command {
            Dev::Summary { options, data } => {
                report::summary(&generate(&data.config())?, &options)?
            }
            #[cfg(feature = "gui")]
            Dev::Gui { slices, frames } => insights_ui::run_synthetic(slices, frames),
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn validates_all_subcommand_argument_groups() {
        use clap::CommandFactory;
        super::Cli::command().debug_assert();
    }
}
