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
    /// Invocations so far (shared by every clone).
    pub runs: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

/// Builds the `git` command line: no optional locks, no fsmonitor daemon, no quoting, no colour,
/// no automatic gc or maintenance; never prompts; `LC_ALL=C`; an empty environment.
fn command(root: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("--no-optional-locks")
        .arg("-C")
        .arg(root)
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.quotePath=false"])
        .args(["-c", "color.ui=false"])
        .args(["-c", "gc.auto=0"])
        .args(["-c", "maintenance.auto=false"])
        .env_clear();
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
                    && read_into(stdout.as_ref().expect("checked"), &mut buf, &mut |bytes| {
                        buffers.push_out(bytes)
                    })
                {
                    stdout = None;
                }
                idx += 1;
            }
            if stderr.is_some()
                && ready[idx]
                && read_into(stderr.as_ref().expect("checked"), &mut buf, &mut |bytes| {
                    buffers.push_err(bytes)
                })
            {
                stderr = None;
            }
        };
        (buffers, breach)
    }
}

/// Reads what is available on `fd`, handing each chunk to `sink`; `true` at EOF or on an
/// error.
fn read_into(fd: impl AsFd, buf: &mut [u8], sink: &mut dyn FnMut(&[u8])) -> bool {
    loop {
        match rustix::io::read(fd.as_fd(), &mut *buf) {
            Ok(0) => return true,
            Ok(n) => {
                sink(&buf[..n]);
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
            runs: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        }
    }

    /// The same counter on another directory.
    #[must_use]
    pub fn with_root(&self, root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            runs: self.runs.clone(),
        }
    }

    /// Invocations so far.
    #[must_use]
    pub fn runs(&self) -> u32 {
        self.runs.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Runs `git <args>` and returns stdout. Errors: `E_IO` when git cannot be spawned, exits
    /// non-zero (the stderr tail is the detail) or exceeds [`DEADLINE`]; `E_UNSUPPORTED` when
    /// its output exceeds [`MAX_OUTPUT`] (the child is killed first).
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> ScodeResult<Vec<u8>> {
        let joined = args
            .iter()
            .map(|a| a.as_ref().to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        let spawned = command(&self.root)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                ScodeError::new(ErrorCode::Io, format!("git {joined}: {e}"))
                    .with_detail(format!("spawn git: {e}"))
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
        let (buffers, breach) = pipes.pump(Instant::now() + DEADLINE);
        if let Some(breach) = breach {
            let _ = child.kill();
            let _ = child.wait();
            return Err(match breach {
                Breach::Deadline => {
                    ScodeError::new(ErrorCode::Timeout, format!("git {joined}: deadline"))
                        .with_detail(format!("deadline:{} ms", DEADLINE.as_millis()))
                }
                Breach::Output => ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("git {joined}: output too large"),
                )
                .with_detail(format!("output > {MAX_OUTPUT} bytes; git killed")),
            });
        }
        let status = child.wait().map_err(|e| {
            ScodeError::new(ErrorCode::Io, format!("git {joined}: {e}")).with_detail(e.to_string())
        })?;
        if !status.success() {
            let detail = String::from_utf8_lossy(&buffers.err).trim().to_owned();
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!("git {joined}: exit {}", status.code().unwrap_or(-1)),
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
}
