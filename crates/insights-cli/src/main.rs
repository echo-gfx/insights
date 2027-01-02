//! Echo Insights command line.
mod output;
mod tools;

use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use insights_ingest::{OpenOptions, sqlite};
use insights_model::{TraceSession, TrackDomain};
use insights_query::{
    analysis::{DEFAULT_BUDGET_NS, analyze},
    comparison::compare,
};
use insights_tools::trace_processor;
use output::Output;
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "insights",
    version,
    about = "Inspect performance traces and export JSON"
)]
#[cfg_attr(
    feature = "gui",
    command(after_help = "Run insights without arguments to open the workbench.")
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open recordings or start a live session
    #[cfg(feature = "gui")]
    Gui(Gui),
    /// Analyze frame pacing, spikes and counters
    Analyze {
        path: PathBuf,
        /// Maximum number of episodes to report
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[command(flatten)]
        options: AnalyzeOptions,
    },
    /// Compare frame times and markers
    Compare {
        base: PathBuf,
        head: PathBuf,
        #[arg(long, default_value = "all")]
        domain: Domain,
        #[command(flatten)]
        options: AnalyzeOptions,
    },
    /// Inspect local tools, replay backends and cache usage
    Doctor {
        /// Install Perfetto Trace Processor for the current user
        #[arg(long)]
        download_trace_processor: bool,
        /// Clear cached decodes and replays
        #[arg(long)]
        clear_cache: bool,
        #[command(flatten)]
        output: Output,
    },
    /// Export actions or one event from a trusted RenderDoc capture
    Replay(tools::Replay),
}

#[cfg(feature = "gui")]
#[derive(Args)]
struct Gui {
    /// Trace, manifest or capture directory
    source: Option<PathBuf>,
    /// Open a second recording in Compare
    #[arg(long, value_name = "HEAD", conflicts_with_all = ["add_source", "offset_ns"])]
    compare: Option<PathBuf>,
    /// Add a timeline from the same run (repeatable)
    #[arg(long, value_name = "PATH", requires = "source")]
    add_source: Vec<PathBuf>,
    /// Signed offset from the primary start, one per added source
    #[arg(
        long,
        value_name = "NS",
        requires = "add_source",
        allow_negative_numbers = true
    )]
    offset_ns: Vec<i64>,
    #[command(flatten)]
    live: Option<Live>,
}

#[cfg(feature = "gui")]
#[derive(Args)]
#[group(conflicts_with_all = ["source", "compare", "add_source", "offset_ns"])]
struct Live {
    /// Connect to a live Tracy target
    #[arg(long, value_name = "HOST:PORT", value_parser = parse_tracy_endpoint)]
    tracy: Option<(String, u16)>,
    /// Attach to a local JVM with JDK 17+
    #[arg(long, value_name = "PID", conflicts_with_all = ["launch", "target_arg", "no_jfr"])]
    jfr_pid: Option<u32>,
    /// Start a target and attach JFR
    #[arg(long, value_name = "PATH")]
    launch: Option<PathBuf>,
    /// Pass an argument to the launched target (repeatable)
    #[arg(long, value_name = "ARG", requires = "launch")]
    target_arg: Vec<String>,
    /// Launch a Tracy target without attaching JFR
    #[arg(long, requires_all = ["launch", "tracy"])]
    no_jfr: bool,
}

#[cfg(feature = "gui")]
impl Gui {
    fn run(self) -> Result<()> {
        ensure!(
            self.offset_ns.is_empty() || self.offset_ns.len() == self.add_source.len(),
            "Supply one --offset-ns per --add-source, or omit all offsets."
        );
        let additional = self
            .add_source
            .into_iter()
            .enumerate()
            .map(|(index, path)| insights_gui::AdditionalSource {
                path,
                offset_ns: self.offset_ns.get(index).copied(),
            })
            .collect();
        let live = self.live.map(|live| insights_gui::LiveConfig {
            tracy: live.tracy,
            jfr_pid: live.jfr_pid,
            launch: live.launch.map(|program| insights_gui::LiveTarget {
                program,
                args: live.target_arg,
            }),
            attach_launched_jfr: !live.no_jfr,
        });
        insights_gui::run_with_live_sources(self.source, self.compare, additional, live);
        Ok(())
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
struct AnalyzeOptions {
    /// Frame budget in milliseconds
    #[arg(long, conflicts_with = "fps")]
    budget_ms: Option<f64>,
    /// Target frame rate (default 60)
    #[arg(long)]
    fps: Option<u32>,
    /// Minimum number of initial frames to skip
    #[arg(long, default_value_t = 0)]
    warmup_frames: usize,
    /// Bypass decode and replay caches
    #[arg(long)]
    no_cache: bool,
    #[command(flatten)]
    output: Output,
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

    fn open(&self, path: &Path) -> Result<TraceSession> {
        let options = OpenOptions {
            no_cache: self.no_cache,
            ..Default::default()
        };
        let open = || insights_ingest::open_with_options(path, options.clone());
        let bundle = match open() {
            Err(err)
                if insights_ingest::perfetto::is_missing_trace_processor(&err)
                    && std::env::var("INSIGHTS_AUTO_DOWNLOAD_TRACE_PROCESSOR")
                        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")) =>
            {
                trace_processor::download_prebuilt()?;
                open()?
            }
            result => result?,
        };
        self.output.check_bundle(&bundle)?;
        Ok(bundle.session)
    }
}

fn try_run_internal_worker() -> Option<Result<()>> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    if first == "--internal-tool" {
        return Some(insights_tools::downloads::run_worker(args).map_err(Into::into));
    }
    if first != sqlite::INTERNAL_PIX_WORKER_ARG {
        return None;
    }
    let (Some(capture), Some(dll), Some(out_json)) = (args.next(), args.next(), args.next()) else {
        return Some(Err(anyhow::anyhow!(
            "internal PIX SQLite worker expects <capture> <dll> <out_json>"
        )));
    };
    Some(sqlite::run_pix_sqlite_worker(
        Path::new(&capture),
        Path::new(&dll),
        Path::new(&out_json),
    ))
}

fn main() -> ExitCode {
    let result = if let Some(result) = try_run_internal_worker() {
        result
    } else {
        sqlite::enable_self_worker_isolation();
        match Cli::try_parse() {
            Ok(cli) => run(cli.command),
            Err(err) => {
                let _ = err.print();
                return if err.use_stderr() {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                };
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Option<Command>) -> Result<()> {
    let Some(command) = command else {
        #[cfg(feature = "gui")]
        insights_gui::run(None, None);
        #[cfg(not(feature = "gui"))]
        <Cli as clap::CommandFactory>::command().print_help()?;
        return Ok(());
    };
    match command {
        #[cfg(feature = "gui")]
        Command::Gui(gui) => gui.run(),
        Command::Analyze { path, top, options } => {
            let budget = options.budget()?;
            let session = options.open(&path)?;
            options
                .output
                .write(&analyze(&session, budget, options.warmup_frames, top))
        }
        Command::Compare {
            base,
            head,
            domain,
            options,
        } => {
            let budget = options.budget()?;
            let base = options.open(&base)?;
            let head = options.open(&head)?;
            options.output.write(&compare(
                &base,
                &head,
                options.warmup_frames,
                budget,
                domain.optional(),
            ))
        }
        Command::Doctor {
            download_trace_processor,
            clear_cache,
            output,
        } => {
            if clear_cache {
                insights_tools::cache::clear_decode_caches()?;
            }
            if download_trace_processor {
                trace_processor::download_prebuilt()?;
            }
            output.write(&tools::diagnostics())
        }
        Command::Replay(args) => args.run(),
    }
}

#[cfg(feature = "gui")]
fn parse_tracy_endpoint(endpoint: &str) -> Result<(String, u16)> {
    let (address, port) = if let Some(rest) = endpoint.strip_prefix('[') {
        rest.split_once("]:")
    } else {
        endpoint.rsplit_once(':')
    }
    .ok_or_else(|| anyhow::anyhow!("Tracy endpoint must be HOST:PORT or [IPv6]:PORT"))?;
    ensure!(!address.is_empty(), "Tracy host must not be empty");
    let port = port.parse::<u16>()?;
    ensure!(port > 0, "Tracy port must be between 1 and 65535");
    Ok((address.to_owned(), port))
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "gui")]
    #[test]
    fn gui_accepts_jfr_tracy_and_launched_target_sources() {
        use clap::Parser;

        let parse =
            |args: &[&str]| super::Cli::try_parse_from(["insights", "gui"].iter().chain(args));
        for args in [
            &["--tracy", "127.0.0.1:8086", "--jfr-pid", "42"][..],
            &[
                "--tracy",
                "localhost:8086",
                "--launch",
                "./native-game",
                "--no-jfr",
            ],
            &[
                "--launch",
                "./target-app",
                "--target-arg=--windowed",
                "--target-arg=1280x720",
            ],
        ] {
            let Some(super::Command::Gui(gui)) = parse(args).unwrap().command else {
                panic!()
            };
            assert!(gui.live.is_some());
        }
        for args in [
            &[][..],
            &["trace.pftrace", "--compare", "head.pftrace"],
            &["main.tracy", "--add-source", "j.jfr", "--offset-ns", "-42"],
        ] {
            let Some(super::Command::Gui(gui)) = parse(args).unwrap().command else {
                panic!()
            };
            assert!(gui.live.is_none());
        }
        for args in [
            &["trace.pftrace", "--tracy", "localhost:8086"][..],
            &["--add-source", "j.jfr", "--launch", "app"],
            &["--tracy", "localhost:8086", "--jfr-pid", "42", "--no-jfr"],
            &["--no-jfr"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[cfg(feature = "gui")]
    #[test]
    fn parses_tracy_host_ports_including_bracketed_ipv6() {
        assert_eq!(
            super::parse_tracy_endpoint("localhost:8086").unwrap(),
            ("localhost".into(), 8086)
        );
        assert_eq!(
            super::parse_tracy_endpoint("[::1]:8086").unwrap(),
            ("::1".into(), 8086)
        );
        assert!(super::parse_tracy_endpoint("localhost:0").is_err());
        assert!(super::parse_tracy_endpoint("localhost").is_err());
    }

    #[test]
    fn validates_all_subcommand_argument_groups() {
        use clap::CommandFactory;
        super::Cli::command().debug_assert();
    }
}
