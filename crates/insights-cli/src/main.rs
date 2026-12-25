//! Echo Insights command line. Opening data never runs an embedded command.
mod report;
mod tools;

use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use insights_i18n::{Language, set_locale, t, tf};
use insights_ingest::manifest::{self, ManifestAssetKind};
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
    about = t!("cli.app.follow_a_frame_or_pass_from_a_local")
)]
struct Cli {
    #[arg(help = t!("cli.app.language_of_human_readable_cli"))]
    #[arg(long, global = true, value_parser = ["en", "zh-CN", "system"], default_value = "en")]
    lang: String,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = t!("cli.app.open_a_timeline_or_a_pair_of_traces"))]
    #[cfg(feature = "gui")]
    Gui {
        source: Option<PathBuf>,
        #[arg(long)]
        compare: Option<PathBuf>,
    },
    #[command(about = t!("cli.app.analyze_spikes_over_budget_runs"))]
    Analyze {
        path: PathBuf,
        #[command(flatten)]
        options: AnalyzeOptions,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = t!("cli.app.compare_two_recordings_for"))]
    Compare {
        base: PathBuf,
        head: PathBuf,
        #[arg(long, default_value = "all")]
        domain: Domain,
        #[command(flatten)]
        options: AnalyzeOptions,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = t!("cli.app.list_built_in_readers_and_optional"))]
    Doctor {
        #[command(flatten)]
        output: Output,
    },
    #[command(about = t!("cli.app.save_a_directory_of_related_captures"))]
    Bundle {
        directory: PathBuf,
        #[arg(long)]
        primary: Option<PathBuf>,
    },
    #[command(about = t!("cli.app.show_how_linked_evidence_maps_to_the"))]
    Links {
        path: PathBuf,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = t!("cli.app.bind_a_linked_asset_to_an_explicit"))]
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
    #[command(about = t!("cli.app.list_or_look_up_events_in_a_trusted"))]
    Replay(tools::Replay),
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

// Clap constructs help before returning a parsed Cli. Read --lang early so
// help output uses the requested locale, leaving validation to clap.
fn requested_language() -> Language {
    let mut args = std::env::args_os().skip(1);
    let mut language = Language::English;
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
            continue;
        };
        language = match value.as_deref() {
            Some("zh-CN") => Language::SimplifiedChinese,
            Some("system") => Language::System,
            _ => Language::English,
        };
    }
    language
}

fn main() -> ExitCode {
    set_locale(requested_language().resolve());
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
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
        Command::Analyze {
            path,
            options,
            output,
        } => {
            if ManifestAssetKind::from_path(&path) == ManifestAssetKind::RenderDoc {
                let meta = insights_ingest::rdc::scan_path(&path)?;
                output.write(&meta, || {
                    tf!(
                        "cli.app.renderdoc_capture_size_bytes_header",
                        p0 = path.display(),
                        p1 = meta.file_size_bytes,
                        p2 = format!("{:?}", meta.header_version),
                        p3 = meta
                            .renderdoc_version
                            .as_deref()
                            .unwrap_or(t!("cli.app.unknown"))
                    )
                })?;
            } else {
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
        }
        Command::Compare {
            base,
            head,
            domain,
            options,
            output,
        } => {
            let base = insights_ingest::open(&base)?;
            let head = insights_ingest::open(&head)?;
            let budget = options.budget()?;
            let c = compare(
                &base.session,
                &head.session,
                options.warmup_frames,
                budget,
                domain.optional(),
            );
            if output.format == Format::Html {
                let a = analyze(&head.session, budget, options.warmup_frames, options.top);
                output.emit(&report::html(&head, &a, Some(&c)))?;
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
        Command::Replay(args) => tools::replay(args)?,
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
