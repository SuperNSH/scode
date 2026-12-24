//! The data the git panel shows. Every type serializes to the wire shape of its operation
//! (see `service.rs` for the op table).

use serde::{Deserialize, Serialize};

/// Working-tree state of one path, as porcelain v2, `--name-status` or numstat report it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    /// New in the index (`A`).
    Added,
    /// Removed (`D`).
    Deleted,
    /// Content or mode changed (`M`, `T`).
    Modified,
    /// Renamed (`R`); `from` holds the old path.
    Renamed,
    /// Copied (`C`); `from` holds the source path.
    Copied,
    /// Not tracked (`?`).
    Untracked,
    /// Unmerged (`u`).
    Conflicted,
}

/// One changed path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Path relative to the work tree root, `/` separated.
    pub path: String,
    /// Status.
    pub status: FileStatus,
    /// Old path of a rename or copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl Change {
    /// A change without an old path.
    pub fn new(path: impl Into<String>, status: FileStatus) -> Self {
        Self {
            path: path.into(),
            status,
            from: None,
        }
    }

    /// A rename or copy.
    pub fn from_to(from: impl Into<String>, path: impl Into<String>, status: FileStatus) -> Self {
        Self {
            path: path.into(),
            status,
            from: Some(from.into()),
        }
    }
}

/// The `# branch.*` headers of `git status --porcelain=v2 --branch`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchHeader {
    /// HEAD oid; `None` before the first commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oid: Option<String>,
    /// Branch HEAD points at; `None` when detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Upstream ref, short (`origin/main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// Commits ahead of the upstream.
    pub ahead: u32,
    /// Commits behind the upstream.
    pub behind: u32,
    /// Stash entries.
    pub stash: u32,
}

/// Parsed porcelain v2 output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusParse {
    /// Headers.
    pub branch: BranchHeader,
    /// Index changes (`X`).
    pub staged: Vec<Change>,
    /// Work tree changes (`Y`).
    pub unstaged: Vec<Change>,
    /// Untracked paths.
    pub untracked: Vec<Change>,
    /// Unmerged paths.
    pub conflicted: Vec<Change>,
}

/// One line of `git diff --numstat -z`; `None` counts mean binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineStat {
    /// New path (a rename is listed under its new path).
    pub path: String,
    /// Added lines.
    pub added: Option<u32>,
    /// Deleted lines.
    pub removed: Option<u32>,
}

/// One file of a diff: `--name-status -M` joined with numstat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    /// Path.
    pub path: String,
    /// Status.
    pub status: FileStatus,
    /// Old path of a rename or copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Added lines; absent for binary files and untracked paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u32>,
    /// Deleted lines; absent for binary files and untracked paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u32>,
    /// Git reported no line counts (`-`): a binary file.
    pub binary: bool,
    /// Rename similarity score (0..=100) when git printed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<u32>,
}

/// One commit of `git log`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// Full oid.
    pub oid: String,
    /// Parent oids, at most [`crate::parse::MAX_PARENTS`].
    pub parents: Vec<String>,
    /// Author name, cut at [`crate::parse::MAX_IDENTITY`] bytes.
    pub author: String,
    /// Author email, cut at [`crate::parse::MAX_IDENTITY`] bytes.
    pub email: String,
    /// Author time, seconds since the epoch.
    pub time: i64,
    /// Subject line, cut at [`crate::parse::MAX_SUBJECT`] bytes.
    pub subject: String,
    /// The subject was cut.
    #[serde(rename = "subjectTruncated", default, skip_serializing_if = "is_false")]
    pub subject_truncated: bool,
    /// Decorations (`%D`), without the `HEAD -> ` marker; at most [`crate::parse::MAX_REFS`].
    pub refs: Vec<String>,
}

/// One local branch of `git for-each-ref refs/heads`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    /// Short name.
    pub name: String,
    /// Tip oid.
    pub oid: String,
    /// Upstream, short, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// HEAD points at it.
    #[serde(rename = "isHead")]
    pub is_head: bool,
    /// Checked out in another linked work tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// One remote of `git remote -v`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
    /// Name.
    pub name: String,
    /// Fetch URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch: Option<String>,
    /// Push URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}
