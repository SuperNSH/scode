//! Runs read-only `git` commands, bounded.
//!
//! Adapted from gitublo `core/src/git.rs` (MIT OR Apache-2.0, Noéwen Boisnard 2026): the
//! `--no-optional-locks` / `-c` discipline, so even `git status` never refreshes the index.
//! Added here: an empty environment (only `PATH` and `HOME` of this process are kept,
//! `GIT_CONFIG_NOSYSTEM=1`), a 10 s wall deadline and a 64 MiB output cap, both enforced with
//! `poll(2)` on the two pipes (no reader thread); the child is killed on a breach and the
//! error carries the number.
//!
//! `why:` no self-sandbox: this is a panel service that must `exec` `git` on a repository
//! path. The §6.3 viewer sandbox (Landlock + seccomp denying `execve`) is inherited across
//! `exec` and so cannot apply; containment is the supervisor's process group, per-request
//! deadline and sticky quarantine, plus the read-only `git` discipline below. Recorded
//! decision, same as `scode-acp` (see `research/notes/core-git.md`).
//!
//! The repository's own config is data, not instruction: [`Git::new`] produces a runner
//! that must only be used on an untrusted repository for commands that read nothing from it
//! ([`Git::filter_keys`]); the service gates every other command on trust and arms the runner
//! with [`Git::with_overrides`] from the configured filter commands, so no `filter.<driver>.*`
//! program and no signature program (`log.showSignature=false`) is ever run.

use std::ffi::OsStr;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Wall deadline of one `git` invocation.
pub const DEADLINE: Duration = Duration::from_secs(10);
/// Largest stdout + stderr accepted from one invocation (the child is killed above it).
pub const MAX_OUTPUT: usize = 64 << 20;
/// stderr kept for an error detail.
pub const STDERR_TAIL: usize = 4096;
const CHUNK: usize = 64 * 1024;

/// A read-only `git` runner bound to one work tree.
#[derive(Clone, Debug)]
pub struct Git {
    /// Directory `git -C` runs in.
    pub root: PathBuf,
    /// Config keys every invocation blanks (`filter.<driver>.clean`, …).
    pub overrides: Vec<String>,
    /// Invocations so far (shared by every clone).
    pub runs: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

/// Whether `key` (as `git config --name-only` prints it) names a filter command.
fn is_filter_command(key: &str) -> bool {
    if key.contains(['\n', '\r', '\0']) {
        return false;
    }
    let Some(rest) = key.strip_prefix("filter.") else {
        return false;
    };
    let Some((driver, command)) = rest.rsplit_once('.') else {
        return false;
    };
    !driver.is_empty() && matches!(command, "clean" | "smudge" | "process")
}

/// Builds the `git` command line: no optional locks, literal pathspecs (a path holding `*`,
/// `[` or `?` is a path, never a glob), no fsmonitor daemon, no quoting, no colour, no
/// automatic gc or maintenance, no signature verification; then one `-c key=` per entry of
/// `overrides` (blanks a configured command); never prompts; `LC_ALL=C`; an empty environment.
fn command(root: &Path, overrides: &[String]) -> Command {
    let mut c = Command::new("git");
    c.arg("--no-optional-locks")
        .arg("--literal-pathspecs")
        .arg("-C")
        .arg(root)
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.quotePath=false"])
        .args(["-c", "color.ui=false"])
        .args(["-c", "gc.auto=0"])
        .args(["-c", "maintenance.auto=false"])
        .args(["-c", "log.showSignature=false"]);
    for key in overrides {
        c.args(["-c", &format!("{key}=")]);
    }
    c.env_clear();
    for key in ["PATH", "HOME"] {
        if let Some(value) = std::env::var_os(key) {
            c.env(key, value);
        }
    }
    c.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C");
    c
}

/// Why a run ended early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Breach {
    Deadline,
    Output,
}

/// stdout, the stderr tail and the total bytes read of a run.
struct Buffers {
    out: Vec<u8>,
    err: Vec<u8>,
    total: usize,
}

impl Buffers {
    fn push_out(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
        self.total += bytes.len();
    }

    fn push_err(&mut self, bytes: &[u8]) {
        self.err.extend_from_slice(bytes);
        self.total += bytes.len();
        if self.err.len() > STDERR_TAIL * 2 {
            let cut = self.err.len() - STDERR_TAIL;
            self.err.drain(..cut);
        }
    }
}

/// The two pipes of a running child, drained with `poll` until both are at EOF.
struct Pipes {
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    buffers: Buffers,
}

impl Pipes {
    fn pump(self, deadline: Instant) -> (Buffers, Option<Breach>) {
        let Pipes {
            stdout,
            stderr,
            buffers,
        } = self;
        let mut stdout = stdout;
        let mut stderr = stderr;
        let mut buffers = buffers;
        let mut buf = [0u8; CHUNK];
        let breach = loop {
            if buffers.total > MAX_OUTPUT {
                break Some(Breach::Output);
            }
            if stdout.is_none() && stderr.is_none() {
                break None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(remaining) = rustix::event::Timespec::try_from(remaining) else {
                break Some(Breach::Deadline);
            };
            let readied = {
                let mut fds = Vec::with_capacity(2);
                if let Some(out) = &stdout {
                    fds.push(PollFd::new(out, PollFlags::IN));
                }
                if let Some(err) = &stderr {
                    fds.push(PollFd::new(err, PollFlags::IN));
                }
                poll(&mut fds, Some(&remaining)).ok().map(|_| {
                    fds.iter()
                        .map(|fd| !fd.revents().is_empty())
                        .collect::<Vec<bool>>()
                })
            };
            let Some(ready) = readied else {
                break Some(Breach::Deadline);
            };
            if ready.iter().all(|r| !r) {
                break Some(Breach::Deadline);
            }
            let mut idx = 0;
            if stdout.is_some() {
                if ready[idx]
                    && read_side(
                        stdout.as_ref().expect("checked"),
                        &mut buf,
                        &mut buffers,
                        false,
                        deadline,
                    )
                {
                    stdout = None;
                }
                idx += 1;
            }
            if stderr.is_some()
                && ready[idx]
                && read_side(
                    stderr.as_ref().expect("checked"),
                    &mut buf,
                    &mut buffers,
                    true,
                    deadline,
                )
            {
                stderr = None;
            }
        };
        (buffers, breach)
    }
}

/// Reads what is available on `fd` (stderr when `err`) into `buffers` until the pipe drains,
/// the deadline passes or the output cap is reached; `true` at EOF or on an error. The
/// deadline and the cap hold inside this loop too: a writer that keeps the pipe full never
/// lets a single `read` come back short.
fn read_side(
    fd: impl AsFd,
    buf: &mut [u8],
    buffers: &mut Buffers,
    err: bool,
    deadline: Instant,
) -> bool {
    loop {
        if Instant::now() >= deadline || buffers.total > MAX_OUTPUT {
            return false;
        }
        match rustix::io::read(fd.as_fd(), &mut *buf) {
            Ok(0) => return true,
            Ok(n) => {
                if err {
                    buffers.push_err(&buf[..n]);
                } else {
                    buffers.push_out(&buf[..n]);
                }
                if n < buf.len() {
                    return false;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return true,
        }
    }
}

impl Git {
    /// A runner for `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            overrides: Vec::new(),
            runs: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        }
    }

    /// The same counter on another directory.
    #[must_use]
    pub fn with_root(&self, root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            overrides: self.overrides.clone(),
            runs: self.runs.clone(),
        }
    }

    /// The same runner blanking `overrides` (`filter.<driver>.clean`, …) on every invocation.
    #[must_use]
    pub fn with_overrides(mut self, overrides: Vec<String>) -> Self {
        self.overrides = overrides;
        self
    }

    /// Every filter command the repository configures (`filter.<driver>.clean`, `.smudge`,
    /// `.process`): the keys to hand to [`Self::with_overrides`]. Runs `git config`, which
    /// executes nothing from the config; `required` and other non-command keys are left out.
    pub fn filter_keys(&self) -> ScodeResult<Vec<String>> {
        let out = self.run_tolerating(
            &[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                "^filter\\.",
            ],
            &[1],
        )?;
        Ok(text(&out)
            .split('\0')
            .filter(|key| is_filter_command(key))
            .map(str::to_owned)
            .collect())
    }

    /// Invocations so far.
    #[must_use]
    pub fn runs(&self) -> u32 {
        self.runs.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Runs `git <args>` and returns stdout. Errors: `E_IO` when git cannot be spawned or exits
    /// non-zero (the stderr tail is the detail); `E_TIMEOUT` when it exceeds [`DEADLINE`] (the
    /// child is killed first); `E_UNSUPPORTED` when its output exceeds [`MAX_OUTPUT`] (the child
    /// is killed first).
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> ScodeResult<Vec<u8>> {
        self.run_inner(args, &[])
    }

    /// [`Self::run`] where exiting with one of `allowed` codes is not an error (empty stdout).
    pub fn run_tolerating<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        allowed: &[i32],
    ) -> ScodeResult<Vec<u8>> {
        self.run_inner(args, allowed)
    }

    fn run_inner<S: AsRef<OsStr>>(&self, args: &[S], allowed: &[i32]) -> ScodeResult<Vec<u8>> {
        let joined = args
            .iter()
            .map(|a| a.as_ref().to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        let mut command = command(&self.root, &self.overrides);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.run_command(&mut command, &format!("git {joined}"), DEADLINE, allowed)
    }

    /// Runs `command` (stdout and stderr piped) under the same bounds as [`Self::run`]: the
    /// pipes are drained until EOF, then the child is reaped before `deadline` elapses. `label`
    /// names the command in errors; exiting with one of `allowed` codes is not an error.
    fn run_command(
        &self,
        command: &mut Command,
        label: &str,
        deadline: Duration,
        allowed: &[i32],
    ) -> ScodeResult<Vec<u8>> {
        let deadline_at = Instant::now() + deadline;
        let expired = || {
            ScodeError::new(ErrorCode::Timeout, format!("{label}: deadline"))
                .with_detail(format!("deadline:{} ms", deadline.as_millis()))
        };
        let spawned = command.spawn().map_err(|e| {
            ScodeError::new(ErrorCode::Io, format!("{label}: {e}"))
                .with_detail(format!("spawn {label}: {e}"))
        });
        self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut child = spawned?;
        let pipes = Pipes {
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            buffers: Buffers {
                out: Vec::new(),
                err: Vec::new(),
                total: 0,
            },
        };
        let (buffers, breach) = pipes.pump(deadline_at);
        if let Some(breach) = breach {
            let _ = child.kill();
            let _ = child.wait();
            return Err(match breach {
                Breach::Deadline => expired(),
                Breach::Output => {
                    ScodeError::new(ErrorCode::Unsupported, format!("{label}: output too large"))
                        .with_detail(format!("output > {MAX_OUTPUT} bytes; git killed"))
                }
            });
        }
        let status = match wait_bounded(&mut child, deadline_at) {
            Ok(Some(status)) => status,
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(expired());
            }
            Err(e) => {
                return Err(ScodeError::new(ErrorCode::Io, format!("{label}: {e}"))
                    .with_detail(e.to_string()));
            }
        };
        if !status.success() && !status.code().is_some_and(|code| allowed.contains(&code)) {
            let detail = String::from_utf8_lossy(&buffers.err).trim().to_owned();
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!("{label}: exit {}", status.code().unwrap_or(-1)),
            )
            .with_detail(if detail.is_empty() {
                "no stderr".to_owned()
            } else {
                detail
            }));
        }
        Ok(buffers.out)
    }

    /// [`Self::run`] and UTF-8 (lossy) stdout.
    pub fn text<S: AsRef<OsStr>>(&self, args: &[S]) -> ScodeResult<String> {
        self.run(args)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }
}

/// How long [`wait_bounded`] sleeps between two `try_wait` calls.
const WAIT_POLL: Duration = Duration::from_millis(5);

/// Reaps `child` before `deadline`: `Ok(Some(status))` once it exited, `Ok(None)` when it was
/// still running at the deadline (the caller kills it).
fn wait_bounded(
    child: &mut std::process::Child,
    deadline: Instant,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(WAIT_POLL);
    }
}

/// UTF-8 of git's output, lossy.
#[must_use]
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_output_is_killed_fast() {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let root = dir.path();
        let run = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        run(&["init", "-q", "-b", "main"]);
        let message = "x".repeat(70_000);
        let mut stream = String::from("blob\nmark :100000\ndata 3\nhi\n");
        for i in 1..=1000u32 {
            let from = if i == 1 {
                String::new()
            } else {
                format!("from :{}\n", i - 1)
            };
            stream.push_str(&format!("commit refs/heads/main\nmark :{i}\nauthor Ada <ada@example.org> 1766224800 +0000\ncommitter Ada <ada@example.org> 1766224800 +0000\ndata {}\n{message}\n{from}M 100644 :100000 file.txt\n", message.len()));
        }
        stream.push_str("done\n");
        let path = root.join("stream");
        std::fs::write(&path, &stream).unwrap();
        let ok = std::process::Command::new("git")
            .args(["fast-import", "--quiet", "--force"])
            .current_dir(root)
            .stdin(std::process::Stdio::from(
                std::fs::File::open(&path).unwrap(),
            ))
            .status()
            .unwrap();
        assert!(ok.success());
        let git = Git::new(root);
        let started = Instant::now();
        let err = git
            .run(&[
                "log",
                "--skip",
                "0",
                "-n",
                "1000",
                "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%s%x00%D%x00",
            ])
            .unwrap_err();
        eprintln!("oversized log: {err:?} in {:?}", started.elapsed());
        assert_eq!(err.code, ErrorCode::Unsupported);
        let started = Instant::now();
        let out = git.run(&["log", "-n", "10", "--format=%H"]).unwrap();
        eprintln!("second log: {} bytes in {:?}", out.len(), started.elapsed());
        assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 10);
    }

    #[test]
    fn child_alive_after_pipe_eof_is_killed_at_the_deadline() {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let pidfile = dir.path().join("pid");
        let git = Git::new(dir.path());
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                &format!(
                    "echo $$ > '{}'; exec 1>&- 2>&-; exec sleep 30",
                    pidfile.display()
                ),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let err = git
            .run_command(&mut command, "stall", Duration::from_millis(300), &[])
            .unwrap_err();
        let elapsed = started.elapsed();
        eprintln!("stalled child: {err:?} after {elapsed:?}");
        assert_eq!(err.code, ErrorCode::Timeout, "{err:?}");
        assert!(err.message.starts_with("stall: deadline"), "{err:?}");
        assert_eq!(err.detail.as_deref(), Some("deadline:300 ms"));
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut alive = true;
        for _ in 0..200 {
            alive = std::fs::metadata(format!("/proc/{pid}/stat")).is_ok();
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive, "the child past the deadline was killed");
        assert_eq!(git.runs(), 1);
    }

    #[test]
    fn a_pipe_that_is_always_full_cannot_escape_the_deadline_or_the_cap() {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let pidfile = dir.path().join("pid");
        let git = Git::new(dir.path());
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                &format!("echo $$ > '{}'; exec python3 -c \"import os,fcntl\nfcntl.fcntl(1, 1031, 1<<20)\nb=b'x'*(1<<20)\nwhile True: os.write(1,b)\"", pidfile.display()),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel::<ScodeResult<Vec<u8>>>();
        std::thread::spawn(move || {
            let _ =
                tx.send(git.run_command(&mut command, "endless", Duration::from_millis(300), &[]));
        });
        let result = rx.recv_timeout(Duration::from_secs(15));
        let elapsed = started.elapsed();
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        if result.is_err() {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .output();
        }
        let error = result
            .expect("an endless writer escaped the deadline")
            .unwrap_err();
        eprintln!("endless writer: {error:?} after {elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
        assert!(
            matches!(error.code, ErrorCode::Timeout | ErrorCode::Unsupported),
            "{error:?}"
        );
        let mut alive = true;
        for _ in 0..200 {
            alive = std::fs::metadata(format!("/proc/{pid}/stat")).is_ok();
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive, "the writer was killed");
    }

    #[test]
    fn child_exiting_after_pipe_eof_is_reaped_with_its_status() {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let git = Git::new(dir.path());
        let mut command = Command::new("sh");
        command
            .args(["-c", "exec 1>&- 2>&-; sleep 0.2; exit 3"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let err = git
            .run_command(&mut command, "late", Duration::from_secs(5), &[])
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Io, "{err:?}");
        assert!(err.message.ends_with("exit 3"), "{err:?}");
        let mut command = Command::new("sh");
        command
            .args(["-c", "exec 1>&- 2>&-; exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        assert_eq!(
            git.run_command(&mut command, "quiet", Duration::from_secs(5), &[])
                .unwrap(),
            Vec::<u8>::new()
        );
    }
}
