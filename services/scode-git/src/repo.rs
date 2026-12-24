//! Opening a repository with gix (minimal features: `revision`, `sha1`): location, HEAD,
//! upstream, bare/shallow, plus the CLI version. Adapted from gitublo `core/src/gitx.rs`
//! (MIT OR Apache-2.0, Noéwen Boisnard 2026): `open` with a bounded object cache, the
//! unborn-branch handling of `log`; the per-call `gix::open` of upstream is replaced by one
//! `Repository` kept per open panel and dropped on `close`.

use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Serialize;

use crate::git::Git;
use crate::parse::parse_version;

/// Object cache of the one open repository (gitublo's 4 MiB, now shared by every call).
const OBJECT_CACHE: usize = 4 * 1024 * 1024;

/// An open repository.
#[derive(Debug)]
pub struct Repo {
    /// The gix handle. `Send` only with gix's `parallel` feature (`Arc` instead of `Rc`
    /// inside the object database and ref store); without it the repository could not live
    /// on the worker thread.
    pub gix: gix::Repository,
    /// Path handed over by the host (work tree root, a sub-directory, or a bare repository).
    pub root: PathBuf,
    /// Work tree root, `None` for a bare repository.
    pub workdir: Option<PathBuf>,
    /// Common git dir (shared by linked work trees).
    pub common_dir: PathBuf,
    /// Private git dir of this work tree.
    pub git_dir: PathBuf,
}

/// Result of `open`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OpenInfo {
    /// Work tree root (or the bare repository's directory).
    pub root: String,
    /// Work tree root, `null` for a bare repository.
    pub workdir: Option<String>,
    /// Common git dir.
    #[serde(rename = "commonDir")]
    pub common_dir: String,
    /// Git dir.
    #[serde(rename = "gitDir")]
    pub git_dir: String,
    /// HEAD: the oid (peeled) and the symbolic ref it points at (`null` when detached).
    pub head: Head,
    /// Short branch name, `null` when detached or unborn.
    pub branch: Option<String>,
    /// Upstream ref, short (`origin/main`).
    pub upstream: Option<String>,
    /// HEAD points at no branch.
    pub detached: bool,
    /// No work tree.
    pub bare: bool,
    /// A shallow clone.
    pub shallow: bool,
    /// Version of the `git` CLI (`2.47.3`); `None` when the folder is not trusted, because
    /// then no `git` was run.
    #[serde(rename = "gitVersion")]
    pub git_version: Option<String>,
    /// The host trusts this repository; until then the service runs no `git` on it.
    pub trusted: bool,
}

/// HEAD of an open repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Head {
    /// Peeled oid; `null` before the first commit.
    pub oid: Option<String>,
    /// Symbolic ref HEAD points at (`refs/heads/main`); `null` when detached.
    #[serde(rename = "symbolicRef")]
    pub symbolic_ref: Option<String>,
}

fn short(name: &gix::bstr::BStr) -> String {
    let name = name.to_str_lossy();
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(&name)
        .to_owned()
}

/// Opens `root` (a work tree, one of its sub-directories, or a bare repository) with the
/// `git` runner `git` (whose invocation counter `git --version` feeds). Without a runner the
/// repository is described by gix alone (`trusted: false`, no `gitVersion`): the folder's
/// config is only read, nothing it names is run.
pub fn open_with(root: &Path, trusted: bool, git: Option<&Git>) -> ScodeResult<(Repo, OpenInfo)> {
    let gix_repo = gix::open(root)
        .or_else(|_| gix::discover(root))
        .map_err(|e| {
            ScodeError::new(
                ErrorCode::Parse,
                format!("not a git repository: {}", root.display()),
            )
            .with_detail(e.to_string())
        })?;
    describe(gix_repo, root, trusted, git)
}

/// [`open_with`] with a fresh runner (no shared counter) for a trusted repository.
pub fn open(root: &Path, trusted: bool) -> ScodeResult<(Repo, OpenInfo)> {
    match trusted {
        true => open_with(root, true, Some(&Git::new(root))),
        false => open_with(root, false, None),
    }
}

/// Wraps an already-open gix repository.
pub fn describe(
    mut gix_repo: gix::Repository,
    root: &Path,
    trusted: bool,
    git: Option<&Git>,
) -> ScodeResult<(Repo, OpenInfo)> {
    gix_repo.object_cache_size_if_unset(OBJECT_CACHE);
    let workdir = gix_repo.workdir().map(Path::to_path_buf);
    let common_dir = gix_repo.common_dir().to_path_buf();
    let git_dir = gix_repo.git_dir().to_path_buf();
    let root = workdir.clone().unwrap_or_else(|| root.to_path_buf());
    let symbolic_ref = gix_repo
        .head_ref()
        .unwrap_or(None)
        .filter(|r| !r.name().as_bstr().is_empty())
        .map(|r| r.name().to_string())
        .or_else(|| {
            let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
            let target = head.strip_prefix("ref: ")?.trim();
            (!target.is_empty()).then(|| target.to_owned())
        });
    let detached = symbolic_ref.is_none();
    let oid = gix_repo.head_id().ok().map(|id| id.to_string());
    let branch = symbolic_ref
        .as_deref()
        .and_then(|n| n.strip_prefix("refs/heads/"))
        .map(str::to_owned);
    let upstream = match branch.as_deref() {
        Some(b) => gix::refs::FullName::try_from(format!("refs/heads/{b}").as_str())
            .ok()
            .and_then(|full| {
                gix_repo
                    .branch_remote_tracking_ref_name(full.as_ref(), gix::remote::Direction::Fetch)
            })
            .and_then(Result::ok)
            .map(|n| short(n.as_bstr())),
        None => None,
    };
    let bare = gix_repo.is_bare();
    let shallow = gix_repo.is_shallow().unwrap_or(false);
    let git_version = git
        .map(|git| git.text(&["--version"]))
        .transpose()?
        .map(|out| {
            parse_version(&out).ok_or_else(|| {
                ScodeError::new(ErrorCode::Parse, "git --version: unexpected output")
            })
        })
        .transpose()?;
    let to_string = |p: &Path| p.to_string_lossy().into_owned();
    let info = OpenInfo {
        root: to_string(&root),
        workdir: workdir.as_deref().map(to_string),
        common_dir: to_string(&common_dir),
        git_dir: to_string(&git_dir),
        head: Head { oid, symbolic_ref },
        branch,
        upstream,
        detached,
        bare,
        shallow,
        git_version,
        trusted,
    };
    let repo = Repo {
        gix: gix_repo,
        root,
        workdir,
        common_dir,
        git_dir,
    };
    Ok((repo, info))
}

impl Repo {
    /// The directory `git -C` runs in: the work tree, or the bare repository itself.
    pub fn git_dir_or_root(&self) -> PathBuf {
        self.workdir.clone().unwrap_or_else(|| self.root.clone())
    }

    /// The tree a staged diff is taken against: HEAD, or the empty tree before the first commit.
    pub fn staged_base(&self) -> ScodeResult<String> {
        match self.gix.head_id() {
            Ok(id) => Ok(id.to_string()),
            Err(_) => Ok(self.gix.empty_tree().id().to_string()),
        }
    }
}
