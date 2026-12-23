//! Working tree state through the CLI (`git status --porcelain=v2 -z --branch`), parsed by
//! [`crate::parse::parse_status`]. Adapted from gitublo `core/src/status.rs` (MIT OR
//! Apache-2.0, Noéwen Boisnard 2026) and comonad `git_parse.rs` (MIT): the record split and
//! the `1`/`2`/`u`/`?` shapes; not taken: the untracked line counting (reads files).

use scode_proto::ScodeResult;

use crate::git::{Git, text};
use crate::model::StatusParse;
use crate::parse::parse_status;

/// Runs `git status` and parses it.
pub fn status(git: &Git) -> ScodeResult<StatusParse> {
    let out = git.run(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
    ])?;
    Ok(parse_status(&text(&out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FileStatus;

    #[test]
    fn porcelain_v2() {
        let out = "# branch.oid abc\0# branch.head feat/x\0# branch.upstream origin/feat/x\0# branch.ab +2 -3\0\
1 .M N... 100644 100644 100644 a b src/a.rs\0\
2 R. N... 100644 100644 100644 a b R100 new name.rs\0old.rs\0\
1 D. N... 100644 000000 000000 a b gone.rs\0\
? new file.txt\0";
        let s = parse_status(out);
        assert_eq!(s.branch.head.as_deref(), Some("feat/x"));
        assert_eq!((s.branch.ahead, s.branch.behind), (2, 3));
        assert_eq!(s.staged.len(), 2);
        assert_eq!(s.staged[0].status, FileStatus::Renamed);
        assert_eq!(s.staged[0].from.as_deref(), Some("old.rs"));
        assert_eq!(s.staged[1].status, FileStatus::Deleted);
        assert_eq!(
            s.unstaged,
            vec![crate::model::Change::new("src/a.rs", FileStatus::Modified)]
        );
        assert_eq!(s.untracked[0].path, "new file.txt");
    }

    #[test]
    fn no_upstream_no_sync() {
        let s = parse_status("# branch.oid (initial)\0# branch.head main\0");
        assert!(s.branch.upstream.is_none());
        assert!(s.branch.oid.is_none());
    }
}
