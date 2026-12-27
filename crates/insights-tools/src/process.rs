//! Subprocess runner with process-tree isolation, cancellation, wall-clock timeout,
//! and deadlock-free output capture.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Upper bound per stdout/stderr pipe read (64 MiB) to guard against runaway subprocesses.
const MAX_CAPTURE_BYTES: u64 = 64 * 1024 * 1024;
/// Upper bound read from a file-backed stderr log (64 KiB).
const MAX_STDERR_FILE_BYTES: usize = 64 * 1024;

/// Cooperative cancellation token shared between callers and supervised subprocesses.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Captured output from a completed subprocess.
#[derive(Clone, Debug)]
pub struct RunOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl RunOutput {
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_owned()
    }
}

/// Outcome of [`run_with_output_file`].
#[derive(Clone, Debug)]
pub struct OutputFileRun {
    /// Exit status if the process exited on its own; `None` if it was reaped after
    /// the atomic output file appeared and the teardown grace period elapsed.
    pub status: Option<ExitStatus>,
    /// Whether `output_path` exists on disk after the run finished.
    pub output_ready: bool,
    /// Bounded diagnostic text captured from the file-backed stderr log.
    pub stderr: String,
}

/// Failure modes for subprocess runners in this module.
#[derive(Debug)]
pub enum RunError {
    Spawn(io::Error),
    TimedOut(Duration),
    Cancelled,
    Io(io::Error),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(e) => write!(f, "failed to launch subprocess: {e}"),
            Self::TimedOut(d) => write!(f, "subprocess timed out after {}s", d.as_secs()),
            Self::Cancelled => write!(f, "subprocess cancelled"),
            Self::Io(e) => write!(f, "subprocess I/O error: {e}"),
        }
    }
}

impl std::error::Error for RunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(e) | Self::Io(e) => Some(e),
            Self::TimedOut(_) | Self::Cancelled => None,
        }
    }
}

/// Process-tree ownership guard: Unix process group (`kill(-pgid, SIGKILL)`) or
/// Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
#[cfg(unix)]
pub struct ProcessTreeGuard {
    pgid: i32,
}

#[cfg(unix)]
impl ProcessTreeGuard {
    pub fn prepare(command: &mut Command) {
        use std::os::unix::process::CommandExt;
        // Put the child in its own process group (pgid == child pid) so timeout/cancel kills descendants too.
        command.process_group(0);
    }

    pub fn attach(child: &Child) -> Self {
        Self {
            pgid: i32::try_from(child.id()).unwrap_or(0),
        }
    }

    pub fn terminate(&self, child: &mut Child) {
        if self.pgid > 0 {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            const SIGKILL: i32 = 9;
            // SAFETY: `self.pgid` is a dedicated process group created for this child via `process_group(0)`.
            unsafe {
                let _ = kill(-self.pgid, SIGKILL);
            }
        }
        let _ = child.kill();
    }
}

#[cfg(windows)]
pub struct ProcessTreeGuard {
    job: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl ProcessTreeGuard {
    pub fn prepare(command: &mut Command) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Prevent console window flashes and QuickEdit stalls when invoked from GUI apps.
        command.creation_flags(CREATE_NO_WINDOW);
    }

    pub fn attach(child: &Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        // Best-effort Job Object so closing or terminating the job kills the entire process tree.
        // If the host sandbox disallows nested jobs, we cleanly fall back to direct child.kill().
        // SAFETY: Win32 Job Object APIs called with valid pointers and checked return values.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Self {
                    job: std::ptr::null_mut(),
                };
            }
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if configured == 0 {
                let _ = CloseHandle(job);
                return Self {
                    job: std::ptr::null_mut(),
                };
            }
            let assigned = AssignProcessToJobObject(job, child.as_raw_handle().cast());
            if assigned == 0 {
                let _ = CloseHandle(job);
                return Self {
                    job: std::ptr::null_mut(),
                };
            }
            Self { job }
        }
    }

    pub fn terminate(&self, child: &mut Child) {
        if !self.job.is_null() {
            // SAFETY: `self.job` is a valid Job Object handle owned by this guard.
            unsafe {
                let _ = windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
            }
        }
        let _ = child.kill();
    }
}

#[cfg(not(any(unix, windows)))]
pub struct ProcessTreeGuard;

#[cfg(not(any(unix, windows)))]
impl ProcessTreeGuard {
    pub fn prepare(_command: &mut Command) {}
    pub fn attach(_child: &Child) -> Self {
        Self
    }
    pub fn terminate(&self, child: &mut Child) {
        let _ = child.kill();
    }
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            // SAFETY: `self.job` is owned by this guard and closed exactly once on drop.
            unsafe {
                let _ = windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
            self.job = std::ptr::null_mut();
        }
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(r) = pipe {
            let _ = r.take(MAX_CAPTURE_BYTES).read_to_end(&mut buf);
        }
        buf
    })
}

fn read_bounded_stderr(path: &Path) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let mut captured = Vec::new();
    let mut probe = [0_u8; 1];
    let _ = (&mut file)
        .take(MAX_STDERR_FILE_BYTES as u64)
        .read_to_end(&mut captured);
    let truncated = matches!(file.read(&mut probe), Ok(1..));
    let mut text = String::from_utf8_lossy(&captured).into_owned();
    if truncated {
        text.push_str("\n... [stderr truncated]");
    }
    text
}

/// Execute `command` with `stdin=null`, bounded piped `stdout`/`stderr`, process-tree isolation,
/// and a hard wall-clock `timeout`.
pub fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<RunOutput, RunError> {
    run_with_timeout_and_cancel(command, timeout, None)
}

/// Like [`run_with_timeout`], with optional cooperative cancellation.
pub fn run_with_timeout_and_cancel(
    command: &mut Command,
    timeout: Duration,
    cancel: Option<&CancelToken>,
) -> Result<RunOutput, RunError> {
    run_with_stdout(command, Stdio::piped(), timeout, cancel)
}

/// Redirect a potentially large data export directly to a file, retaining
/// bounded stderr, process-tree cleanup, timeout and cancellation. The
/// returned stdout is empty. The caller publishes the file only on success.
pub fn run_stdout_to_file(
    command: &mut Command,
    output: File,
    timeout: Duration,
    cancel: Option<&CancelToken>,
) -> Result<RunOutput, RunError> {
    run_with_stdout(command, output.into(), timeout, cancel)
}

fn run_with_stdout(
    command: &mut Command,
    stdout: Stdio,
    timeout: Duration,
    cancel: Option<&CancelToken>,
) -> Result<RunOutput, RunError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(RunError::Cancelled);
    }
    ProcessTreeGuard::prepare(command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(RunError::Spawn)?;
    let tree_guard = ProcessTreeGuard::attach(&child);

    let out_thread = spawn_pipe_reader(child.stdout.take());
    let err_thread = spawn_pipe_reader(child.stderr.take());

    let start = Instant::now();
    let status = loop {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            tree_guard.terminate(&mut child);
            let _ = child.wait();
            drop(tree_guard);
            drop(out_thread);
            drop(err_thread);
            return Err(RunError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    tree_guard.terminate(&mut child);
                    let _ = child.wait();
                    drop(tree_guard);
                    // Detach reader threads so an escaped descendant holding pipe FDs cannot hang the caller.
                    drop(out_thread);
                    drop(err_thread);
                    return Err(RunError::TimedOut(timeout));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                tree_guard.terminate(&mut child);
                let _ = child.wait();
                drop(tree_guard);
                drop(out_thread);
                drop(err_thread);
                return Err(RunError::Io(e));
            }
        }
    };

    drop(tree_guard);
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(RunOutput {
        status,
        stdout,
        stderr,
    })
}

/// Run an isolated worker whose result is written atomically to `output_path`.
///
/// Key invariants:
/// - `stderr` is redirected to `stderr_path` instead of an inheritable OS pipe, preventing
///   Windows pipe-inheritance hangs after the child exits.
/// - The child runs inside a [`ProcessTreeGuard`] (Windows Job Object / Unix process group)
///   so cancellation, timeout, or post-output teardown hangs reap the entire process tree.
/// - Once `output_path` appears on disk, the worker gets up to `output_grace` to exit cleanly;
///   if it lingers in driver/Qt teardown, the tree is terminated and the completed output is kept.
pub fn run_with_output_file(
    command: &mut Command,
    output_path: &Path,
    stderr_path: &Path,
    timeout: Duration,
    output_grace: Duration,
    cancel: Option<&CancelToken>,
) -> Result<OutputFileRun, RunError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(RunError::Cancelled);
    }
    ProcessTreeGuard::prepare(command);
    let stderr_stdio = File::create(stderr_path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_stdio)
        .spawn()
        .map_err(RunError::Spawn)?;
    let tree_guard = ProcessTreeGuard::attach(&child);

    let start = Instant::now();
    let mut output_seen_at: Option<Instant> = None;
    let (status, output_ready) = loop {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            tree_guard.terminate(&mut child);
            let _ = child.wait();
            drop(tree_guard);
            return Err(RunError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), output_path.is_file()),
            Ok(None) => {
                if output_path.is_file() {
                    let seen = *output_seen_at.get_or_insert_with(Instant::now);
                    if seen.elapsed() >= output_grace {
                        tree_guard.terminate(&mut child);
                        let _ = child.wait();
                        break (None, true);
                    }
                }
                if start.elapsed() >= timeout {
                    let ready = output_path.is_file();
                    tree_guard.terminate(&mut child);
                    let _ = child.wait();
                    if ready {
                        break (None, true);
                    }
                    drop(tree_guard);
                    return Err(RunError::TimedOut(timeout));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                tree_guard.terminate(&mut child);
                let _ = child.wait();
                drop(tree_guard);
                return Err(RunError::Io(e));
            }
        }
    };

    drop(tree_guard);
    let stderr = read_bounded_stderr(stderr_path);
    Ok(OutputFileRun {
        status,
        output_ready,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn captures_stdout_and_enforces_timeout() {
        let mut ok = Command::new("/bin/sh");
        ok.args(["-c", "printf 'hello'; printf 'warn' >&2"]);
        let out = run_with_timeout(&mut ok, Duration::from_secs(5)).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hello");
        assert_eq!(out.stderr_lossy(), "warn");

        let mut slow = Command::new("/bin/sh");
        slow.args(["-c", "sleep 10"]);
        let err = run_with_timeout(&mut slow, Duration::from_millis(100)).unwrap_err();
        assert!(matches!(err, RunError::TimedOut(_)));
    }

    #[cfg(unix)]
    #[test]
    fn file_export_preserves_stdout_past_the_pipe_limit() {
        use std::io::{Seek, SeekFrom};
        let mut sink = tempfile::tempfile().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "dd if=/dev/zero bs=1048576 count=64 2>/dev/null && printf 'tail'; printf 'diagnostic' >&2"]);
        let out = run_stdout_to_file(
            &mut command,
            sink.try_clone().unwrap(),
            Duration::from_secs(15),
            None,
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stderr_lossy(), "diagnostic");
        assert!(out.stdout.is_empty());
        assert_eq!(sink.metadata().unwrap().len(), MAX_CAPTURE_BYTES + 4);
        sink.seek(SeekFrom::Start(MAX_CAPTURE_BYTES)).unwrap();
        let mut tail = [0; 4];
        sink.read_exact(&mut tail).unwrap();
        assert_eq!(&tail, b"tail");
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_grandchild_holding_stdout_without_hanging() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & printf 'spawned'; wait"]);
        let started = Instant::now();
        let err = run_with_timeout(&mut cmd, Duration::from_millis(150)).unwrap_err();
        assert!(matches!(err, RunError::TimedOut(_)));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout must return promptly without waiting on grandchild pipes"
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_file_runner_reaps_lingering_teardown_and_supports_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("result.json");
        let err_log = dir.path().join("stderr.log");

        // 1. Worker writes output atomically, emits stderr, then hangs in teardown.
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            &format!(
                "printf 'diag\\n' >&2; printf '{{\"ok\":true}}' > '{}.tmp' && mv '{}.tmp' '{}'; sleep 30",
                out.display(),
                out.display(),
                out.display()
            ),
        ]);
        let started = Instant::now();
        let run = run_with_output_file(
            &mut cmd,
            &out,
            &err_log,
            Duration::from_secs(15),
            Duration::from_millis(150),
            None,
        )
        .unwrap();
        assert!(run.output_ready);
        assert!(run.status.is_none());
        assert_eq!(run.stderr.trim(), "diag");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "must reap hanging teardown right after output grace window"
        );

        // 2. Cooperative cancellation stops a slow worker promptly.
        let cancel = CancelToken::new();
        let cancel_bg = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            cancel_bg.cancel();
        });
        let out2 = dir.path().join("cancelled.json");
        let err2 = dir.path().join("stderr2.log");
        let mut slow = Command::new("/bin/sh");
        slow.args(["-c", "sleep 30"]);
        let started = Instant::now();
        let res = run_with_output_file(
            &mut slow,
            &out2,
            &err2,
            Duration::from_secs(15),
            Duration::from_secs(1),
            Some(&cancel),
        );
        assert!(matches!(res, Err(RunError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
