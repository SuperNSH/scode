//! Diffs through the CLI: `--name-status -M -z` joined with `--numstat -z`, and the text of
//! one file's patch. The `BigFile` rule of gitublo `core/src/bigfile.rs` (MIT OR Apache-2.0,
//! Noéwen Boisnard 2026) is kept as the guard `plan`: a file above [`BIG_FILE`] is never
//! read — not even by `git` — and answers `binary: true`. Not taken: the strided line index
//! (the log-viewer use case of upstream).
//!
//! Adapted from gitublo `core/src/diff.rs` (`join_files`: name-status + numstat with renames)
//! and comonad `git_parse.rs` (`parse_numstat`'s `- -` binary marker and rename shape).

use std::path::Path;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::Answer;
use serde_json::{Value, json};

use crate::git::{Git, text};
use crate::model::DiffFile;
use crate::parse::{parse_name_status, parse_numstat};

/// Files above this size are never read for their patch.
pub const BIG_FILE: u64 = 16 << 20;
/// Default bytes of patch text per `diff_text`.
pub const DEFAULT_MAX_BYTES: u64 = 256 << 10;
/// Largest bytes of patch text per `diff_text`.
pub const MAX_BYTES: u64 = 1 << 20;

/// Whether a file of `size` bytes gets its patch read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Run `git diff` for it.
    Read,
    /// Answer `binary: true` without touching it.
    Refuse,
}

/// The `BigFile` decision.
#[must_use]
pub const fn plan(size: u64) -> Plan {
    if size > BIG_FILE {
        Plan::Refuse
    } else {
        Plan::Read
    }
}

/// Files of the working-tree diff (or the staged diff), renames detected.
pub fn diff(
    git: &Git,
    staged_base: Option<&str>,
    staged: bool,
    path: Option<&str>,
) -> ScodeResult<Vec<DiffFile>> {
    let mut common: Vec<String> = vec![
        "diff".into(),
        "-M".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
    ];
    if staged {
        common.push("--cached".into());
        if let Some(base) = staged_base {
            common.push(base.to_owned());
        }
    }
    let names = run_joined(
        git,
        &common,
        path,
        vec!["--name-status".into(), "-z".into()],
    )?;
    let stats = run_joined(git, &common, path, vec!["--numstat".into(), "-z".into()])?;
    let stats: std::collections::HashMap<String, (Option<u32>, Option<u32>)> =
        parse_numstat(&text(&stats))
            .into_iter()
            .map(|s| (s.path, (s.added, s.removed)))
            .collect();
    Ok(parse_name_status(&text(&names))
        .into_iter()
        .map(|(change, similarity)| {
            let (additions, deletions) = change
                .from
                .as_ref()
                .and_then(|from| stats.get(from))
                .or_else(|| stats.get(&change.path))
                .copied()
                .unwrap_or((None, None));
            DiffFile {
                path: change.path,
                status: change.status,
                from: change.from,
                binary: additions.is_none() && deletions.is_none(),
                additions,
                deletions,
                similarity,
            }
        })
        .collect())
}

fn run_joined(
    git: &Git,
    common: &[String],
    path: Option<&str>,
    mut args: Vec<String>,
) -> ScodeResult<Vec<u8>> {
    let mut all: Vec<String> = common.to_vec();
    all.append(&mut args);
    all.push("--".into());
    if let Some(path) = path {
        all.push(path.to_owned());
    }
    git.run(&all)
}

/// The patch of one file as the `patch` field of the result (UTF-8, lossy; an oversized
/// result travels in the frame payload as JSON, see `scode-service` H3), cut at the last newline
/// within `max_bytes`. `size` is what the `BigFile` guard measures: the working-tree file for
/// a work-tree diff, the blob at `:path` for a staged one, the blob at `HEAD:path` for a
/// deletion; `None` when none exists (an addition that was staged then unstaged).
pub fn diff_text(
    git: &Git,
    staged_base: Option<&str>,
    staged: bool,
    path: &str,
    max_bytes: u64,
    size: Option<u64>,
) -> ScodeResult<Answer> {
    let size = size.unwrap_or(0);
    let answer = |binary: bool, truncated: bool, patch: &str| Answer {
        result: json!({
            "path": path,
            "staged": staged,
            "binary": binary,
            "truncated": truncated,
            "len": patch.len(),
            "sizeBytes": size,
            "patch": patch,
        }),
        pixels: None,
        payload: Vec::new(),
        fds: Vec::new(),
    };
    if plan(size) == Plan::Refuse {
        return Ok(answer(true, false, ""));
    }
    let mut args: Vec<String> = vec![
        "diff".into(),
        "--no-color".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
    ];
    if staged {
        args.push("--cached".into());
        if let Some(base) = staged_base {
            args.push(base.to_owned());
        }
    }
    args.push("--".into());
    args.push(path.to_owned());
    let out = git.run(&args)?;
    let binary = out
        .split(|&b| b == b'\n')
        .any(|line| line.starts_with(b"Binary files "));
    if binary {
        return Ok(answer(true, false, ""));
    }
    let (bytes, truncated) = cut(&out, max_bytes);
    Ok(answer(false, truncated, &text(&bytes)))
}

/// Keeps at most `max_bytes`, ending on a line boundary when there is one.
fn cut(out: &[u8], max_bytes: u64) -> (Vec<u8>, bool) {
    let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    if out.len() <= max {
        return (out.to_vec(), false);
    }
    let head = &out[..max];
    let end = head
        .iter()
        .rposition(|&b| b == b'\n')
        .filter(|&i| i > 0)
        .map_or(max, |i| i + 1);
    (out[..end].to_vec(), true)
}

/// Size of a working-tree file, `None` when absent.
pub fn worktree_size(root: &Path, path: &str) -> Option<u64> {
    let full = root.join(path);
    std::fs::symlink_metadata(&full).ok().map(|m| m.len())
}

/// Size in bytes of the blob `spec` names (`:path`, `HEAD:path`), `None` when there is none.
pub fn blob_size(git: &Git, spec: &str) -> Option<u64> {
    let out = git.run_tolerating(&["cat-file", "-s", spec], &[128]).ok()?;
    String::from_utf8_lossy(&out).trim().parse().ok()
}

/// `E_PARSE` with the number in `detail`.
pub fn parse(message: impl Into<String>, detail: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message).with_detail(detail)
}

/// Joins `files` into the wire list.
#[must_use]
pub fn to_value(files: &[DiffFile]) -> Vec<Value> {
    files
        .iter()
        .map(|f| serde_json::to_value(f).expect("serializable"))
        .collect()
}
