//! Echo Insights command line.
use insights_cli::{output::Output, report, tools};

use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use insights_i18n::{Language, set_locale, t, tf};
use insights_ingest::{OpenOptions, manifest};
use insights_model::TrackDomain;
use insights_query::{
    analysis::{DEFAULT_BUDGET_NS, analyze},
    comparison::compare,
};
use insights_tools::downloads::Scope;
use std::{path::PathBuf, process::ExitCode};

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
    Gui(Gui),
    #[command(about = t!("cli.app.analyze_spikes_over_budget_runs"))]
    Analyze {
        path: PathBuf,
        #[arg(long, default_value_t = 10)]
        top: usize,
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
        #[arg(long, help = t!("cli.tools.download_trace_processor_help"))]
        download_trace_processor: bool,
        #[arg(long, requires = "download_trace_processor", help = t!("cli.tools.all_users_help"))]
        all_users: bool,
        #[arg(long, help = t!("cli.tools.clear_decode_cache_help"))]
        clear_cache: bool,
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

#[cfg(feature = "gui")]
#[derive(Args)]
struct Gui {
    source: Option<PathBuf>,
    #[arg(long, value_name = "HEAD", conflicts_with_all = ["add_source", "offset_ns"])]
    compare: Option<PathBuf>,
    #[arg(long, value_name = "PATH", requires = "source", help = t!("cli.app.add_source"))]
    add_source: Vec<PathBuf>,
    #[arg(
        long,
        value_name = "NS",
        requires = "add_source",
        allow_negative_numbers = true,
        help = t!("cli.app.offset_ns")
    )]
    offset_ns: Vec<i64>,
    #[command(flatten)]
    live: Option<Live>,
}

#[cfg(feature = "gui")]
#[derive(Args)]
#[group(conflicts_with_all = ["source", "compare", "add_source", "offset_ns"])]
struct Live {
    #[arg(long, value_name = "HOST:PORT", value_parser = parse_tracy_endpoint, help = t!("cli.app.live_tracy"))]
    tracy: Option<(String, u16)>,
    #[arg(long, value_name = "PID", conflicts_with_all = ["launch", "target_arg", "no_jfr"], help = t!("cli.app.live_jfr_pid"))]
    jfr_pid: Option<u32>,
    #[arg(long, value_name = "PATH", help = t!("cli.app.live_launch"))]
    launch: Option<PathBuf>,
    #[arg(long, value_name = "ARG", requires = "launch", help = t!("cli.app.live_target_arg"))]
    target_arg: Vec<String>,
    #[arg(long, requires_all = ["launch", "tracy"], help = t!("cli.app.live_no_jfr"))]
    no_jfr: bool,
}

#[cfg(feature = "gui")]
impl Gui {
    fn run(self) -> Result<()> {
        ensure!(
            self.offset_ns.is_empty() || self.offset_ns.len() == self.add_source.len(),
            t!("cli.app.offset_count")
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
    #[arg(long, conflicts_with = "fps")]
    budget_ms: Option<f64>,
    #[arg(long)]
    fps: Option<u32>,
    #[arg(long, default_value_t = 0)]
    warmup_frames: usize,
    #[arg(long, help = t!("cli.app.bypass_rdc_replay_cache"))]
    no_cache: bool,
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

fn try_run_internal_worker() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    if first == "--internal-tool" {
        return Some(match insights_tools::downloads::run_worker(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        });
    }
    if first != insights_ingest::sqlite::INTERNAL_PIX_WORKER_ARG {
        return None;
    }
    let (Some(capture), Some(dll), Some(out_json)) = (args.next(), args.next(), args.next()) else {
        eprintln!("error: internal PIX SQLite worker expects <capture> <dll> <out_json>");
        return Some(ExitCode::FAILURE);
    };
    match insights_ingest::sqlite::run_pix_sqlite_worker(
        std::path::Path::new(&capture),
        std::path::Path::new(&dll),
        std::path::Path::new(&out_json),
    ) {
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("error: {e:#}");
            Some(ExitCode::FAILURE)
        }
    }
}

fn main() -> ExitCode {
    if let Some(code) = try_run_internal_worker() {
        return code;
    }
    insights_ingest::sqlite::enable_self_worker_isolation();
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

fn open_with_trace_processor_prompt(
    path: &std::path::Path,
    options: OpenOptions,
) -> Result<manifest::SessionBundle> {
    match insights_ingest::open_with_options(path, options.clone()) {
        Ok(bundle) => Ok(bundle),
        Err(err) if insights_ingest::perfetto::is_missing_trace_processor(&err) => {
            use std::io::{IsTerminal, Write};
            let auto = std::env::var("INSIGHTS_AUTO_DOWNLOAD_TRACE_PROCESSOR")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
            if !auto && !interactive {
                return Err(err);
            }
            let confirmed = if auto {
                true
            } else if let Some(spec) = insights_tools::trace_processor::current_prebuilt() {
                eprintln!(
                    "{}",
                    tf!("cli.tools.trace_processor_missing_prompt", arch = spec.arch)
                );
                eprint!("{}", t!("cli.tools.trace_processor_download_confirm"));
                let _ = std::io::stderr().flush();
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                let trimmed = answer.trim();
                trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes")
            } else {
                false
            };
            if !confirmed {
                return Err(err);
            }
            tools::install_trace_processor(Scope::User)?;
            insights_ingest::open_with_options(path, options)
        }
        Err(err) => Err(err),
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
        Command::Gui(gui) => gui.run()?,
        Command::Analyze {
            path,
            top,
            options,
            output,
        } => {
            let bundle = open_with_trace_processor_prompt(
                &path,
                OpenOptions {
                    no_cache: options.no_cache,
                    ..OpenOptions::default()
                },
            )?;
            output.check_bundle(&bundle)?;
            let a = analyze(
                &bundle.session,
                options.budget()?,
                options.warmup_frames,
                top,
            );
            output.write(&a, || report::analysis(&a))?;
        }
        Command::Compare {
            base,
            head,
            domain,
            options,
            output,
        } => {
            let open_opts = OpenOptions {
                no_cache: options.no_cache,
                ..OpenOptions::default()
            };
            let base = open_with_trace_processor_prompt(&base, open_opts.clone())?;
            let head = open_with_trace_processor_prompt(&head, open_opts)?;
            output.check_bundle(&base)?;
            output.check_bundle(&head)?;
            let c = compare(
                &base.session,
                &head.session,
                options.warmup_frames,
                options.budget()?,
                domain.optional(),
            );
            output.write(&c, || report::diff(&c))?;
        }
        Command::Doctor {
            download_trace_processor,
            all_users,
            clear_cache,
            output,
        } => {
            let scope = if all_users {
                Scope::System
            } else {
                Scope::User
            };
            tools::doctor(
                &output,
                download_trace_processor.then_some(scope),
                clear_cache,
            )?;
        }
        Command::Bundle { directory, primary } => {
            let file = manifest::save_directory(&directory, primary.as_deref())?;
            println!("{}", file.display());
        }
        Command::Links { path, output } => {
            let bundle = open_with_trace_processor_prompt(&path, OpenOptions::default())?;
            output.check_bundle(&bundle)?;
            report::links(&bundle, &output)?;
        }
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
            let mut b = manifest::Binding {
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
            if matches!(domain, Some(Domain::All)) {
                b = insights_ingest::binding::bind_any_domain(&bundle.session, &b)?;
            }
            manifest::save_binding(&file, &asset, &bundle.session, &b)?;
        }
        Command::Replay(args) => tools::replay(args)?,
    }
    Ok(())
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
