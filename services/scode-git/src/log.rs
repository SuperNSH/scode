//! Commit history through the CLI (`git log --format` with NUL-separated fields), paged by a
//! skip cursor. gix keeps the repository handle (HEAD, refs) but the walk itself is left to
//! `git` so that `%D` decorations, `--skip` and rename-free paging come from one source.

use scode_proto::ScodeResult;

use crate::git::{Git, text};
use crate::model::Commit;
use crate::parse::parse_log;

/// The record format: 7 NUL-terminated fields per commit (see [`crate::parse::parse_log`]).
pub const FORMAT: &str = "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%s%x00%D%x00";

/// Commits `cursor..cursor + limit` newest first.
pub fn log(git: &Git, cursor: u64, limit: u64) -> ScodeResult<Vec<Commit>> {
    let out = git.run(&[
        "log",
        "--skip",
        &cursor.to_string(),
        "-n",
        &limit.to_string(),
        FORMAT,
    ])?;
    Ok(parse_log(&text(&out)))
}
