//! Pure parsers of `git` output: no I/O, no panics on hostile input (a malformed record is
//! skipped, never indexed out of range). Everything here reads the `-z` (NUL-separated) forms.
//!
//! Adapted from comonad `ext/comonad-native/src/git_parse.rs` (MIT, Yinghai Zhao 2026):
//! `fields`, `parse_status`, `parse_name_status`, `parse_numstat`, the 100 k-change budget; and
//! from gitublo `core/src/status.rs` (MIT OR Apache-2.0, Noéwen Boisnard 2026): the
//! `# branch.*` headers and the `1`/`2`/`u`/`?` record split.

use crate::model::{
    Branch, BranchHeader, Change, Commit, FileStatus, LineStat, Remote, StatusParse,
};

/// Kind of a porcelain v2 change: index (`X`), work tree (`Y`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Staged,
    Unstaged,
}

fn status_of(letter: u8, from: Option<String>, path: &str) -> Option<Change> {
    match letter {
        b'A' => Some(Change::new(path, FileStatus::Added)),
        b'D' => Some(Change::new(path, FileStatus::Deleted)),
        b'M' | b'T' => Some(Change::new(path, FileStatus::Modified)),
        b'R' => Some(Change::from_to(from?, path, FileStatus::Renamed)),
        b'C' => Some(Change::from_to(from?, path, FileStatus::Copied)),
        _ => None,
    }
}

fn xy(bytes: &[u8]) -> (u8, u8) {
    (
        bytes.first().copied().unwrap_or(b'.'),
        bytes.get(1).copied().unwrap_or(b'.'),
    )
}

fn push(side: Side, change: Change, out: &mut StatusParse) {
    match side {
        Side::Staged => out.staged.push(change),
        Side::Unstaged => out.unstaged.push(change),
    }
}

/// Parses `git status --porcelain=v2 -z --branch --untracked-files=all` output.
#[must_use]
pub fn parse_status(out: &str) -> StatusParse {
    let mut s = StatusParse::default();
    let mut upstream = false;
    let mut records = out.split('\0');
    while let Some(rec) = records.next() {
        if let Some(h) = rec.strip_prefix("# ") {
            parse_header(h, &mut s.branch, &mut upstream);
            continue;
        }
        let Some(&kind) = rec.as_bytes().first() else {
            continue;
        };
        match kind {
            b'1' => {
                let Some(f) = fields(rec, 8) else { continue };
                let (x, y) = xy(f[1].as_bytes());
                let path = f[8];
                if let Some(c) = status_of(x, None, path) {
                    push(Side::Staged, c, &mut s);
                }
                if let Some(c) = status_of(y, None, path) {
                    push(Side::Unstaged, c, &mut s);
                }
            }
            b'2' => {
                let Some(f) = fields(rec, 9) else { continue };
                let Some(orig) = records.next() else { continue };
                let (x, y) = xy(f[1].as_bytes());
                let path = f[9];
                match (x, y) {
                    (b'.', _) => {
                        if let Some(c) = status_of(y, Some(orig.to_owned()), path) {
                            push(Side::Unstaged, c, &mut s);
                        }
                    }
                    (_, b'.') | (_, b'R') | (_, b'C') => {
                        if let Some(c) = status_of(x, Some(orig.to_owned()), path) {
                            push(Side::Staged, c, &mut s);
                        }
                    }
                    _ => {
                        if let Some(c) = status_of(x, Some(orig.to_owned()), path) {
                            push(Side::Staged, c, &mut s);
                        }
                        if let Some(c) = status_of(y, None, path) {
                            push(Side::Unstaged, c, &mut s);
                        }
                    }
                }
            }
            b'u' => {
                let Some(f) = fields(rec, 10) else { continue };
                s.conflicted
                    .push(Change::new(f[10], FileStatus::Conflicted));
            }
            b'?' => {
                if let Some(path) = rec.get(2..).filter(|p| !p.is_empty()) {
                    s.untracked.push(Change::new(path, FileStatus::Untracked));
                }
            }
            _ => {}
        }
    }
    s
}

fn parse_header(h: &str, branch: &mut BranchHeader, upstream: &mut bool) {
    if let Some(v) = h.strip_prefix("branch.oid ") {
        branch.oid = (v != "(initial)").then(|| v.to_owned());
    } else if let Some(v) = h.strip_prefix("branch.head ") {
        branch.head = (v != "(detached)").then(|| v.to_owned());
    } else if let Some(v) = h.strip_prefix("branch.upstream ") {
        *upstream = !v.is_empty();
        branch.upstream = (!v.is_empty()).then(|| v.to_owned());
    } else if let Some(v) = h.strip_prefix("branch.ab ") {
        let mut it = v.split(' ');
        branch.ahead = it
            .next()
            .and_then(|a| a.trim_start_matches('+').parse().ok())
            .unwrap_or(0);
        branch.behind = it
            .next()
            .and_then(|b| b.trim_start_matches('-').parse().ok())
            .unwrap_or(0);
        if !*upstream {
            branch.ahead = 0;
            branch.behind = 0;
        }
    } else if let Some(v) = h.strip_prefix("stash ") {
        branch.stash = v.trim().parse().unwrap_or(0);
    }
}

/// The first `n` space-separated fields, then the rest (the path, which may hold spaces).
/// `None` when the record has fewer than `n` spaces or any of the first `n` fields is empty.
#[must_use]
pub fn fields(record: &str, n: usize) -> Option<Vec<&str>> {
    let mut out = Vec::with_capacity(n + 1);
    let mut at = 0;
    for _ in 0..n {
        let space = record[at..].find(' ')? + at;
        if space == at {
            return None;
        }
        out.push(&record[at..space]);
        at = space + 1;
    }
    if at >= record.len() {
        return None;
    }
    out.push(&record[at..]);
    Some(out)
}

/// Parses `git diff --name-status -z -M` output: `R100\0old\0new\0`, `A\0path\0`, ….
#[must_use]
pub fn parse_name_status(out: &str) -> Vec<(Change, Option<u32>)> {
    let mut parts = out.split('\0');
    let mut out = Vec::new();
    while let Some(status) = parts.next() {
        let status = status.trim_matches('\n');
        if status.is_empty() {
            continue;
        }
        let letter = status.as_bytes()[0];
        let score = status.get(1..).and_then(|rest| rest.parse().ok());
        if letter == b'R' || letter == b'C' {
            let (Some(old), Some(new)) = (parts.next(), parts.next()) else {
                break;
            };
            let (old, new) = (old.trim_end_matches('\n'), new.trim_end_matches('\n'));
            if old.is_empty() || new.is_empty() {
                break;
            }
            let kind = if letter == b'R' {
                FileStatus::Renamed
            } else {
                FileStatus::Copied
            };
            out.push((Change::from_to(old, new, kind), score));
            continue;
        }
        let Some(path) = parts.next() else { break };
        let path = path.trim_end_matches('\n');
        if path.is_empty() {
            break;
        }
        let kind = match letter {
            b'A' => FileStatus::Added,
            b'D' => FileStatus::Deleted,
            b'T' | b'M' => FileStatus::Modified,
            _ => continue,
        };
        out.push((Change::new(path, kind), score));
    }
    out
}

/// Parses `git diff --numstat -z -M` output: `a\td\tpath\0`, binary as `-\t-\tpath\0`, a rename
/// as `a\td\tpath\0old\0new\0` (git lists the new path under the old one, so `path` is `old`).
#[must_use]
pub fn parse_numstat(out: &str) -> Vec<LineStat> {
    let mut parts = out.split('\0');
    let mut stats = Vec::new();
    while let Some(record) = parts.next() {
        let record = record.trim_start_matches('\n');
        if record.is_empty() {
            continue;
        }
        let mut f = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let parse = |v: &str| (v != "-").then(|| v.trim().parse().ok()).flatten();
        // A rename writes no path here: the old and the new one follow.
        let path = if path.is_empty() {
            let _old = parts.next();
            match parts.next() {
                Some(new) => new.trim_end_matches('\n'),
                None => break,
            }
        } else {
            path.trim_end_matches('\n')
        };
        stats.push(LineStat {
            path: path.to_owned(),
            added: parse(added),
            removed: parse(removed),
        });
    }
    stats
}

/// Longest subject kept (bytes, on a char boundary).
pub const MAX_SUBJECT: usize = 1024;
/// Most decorations kept per commit.
pub const MAX_REFS: usize = 64;
/// Longest author name and email kept (bytes, on a char boundary).
pub const MAX_IDENTITY: usize = 256;
/// Most parent oids kept per commit (an octopus merge can name thousands).
pub const MAX_PARENTS: usize = 128;

/// Parses `git log --format=%H%x00%P%x00%an%x00%ae%x00%at%x00%s%x00%D%x00` output (7 NUL-terminated
/// fields per commit). A trailing partial record is dropped; the subject is cut at
/// [`MAX_SUBJECT`] bytes, the author name and email at [`MAX_IDENTITY`], the parents at
/// [`MAX_PARENTS`] and the decorations at [`MAX_REFS`]: every field of a commit is bounded
/// whatever the object holds, so one commit always fits a header.
#[must_use]
pub fn parse_log(out: &str) -> Vec<Commit> {
    let parts: Vec<&str> = out.split('\0').collect();
    parts
        .as_chunks::<7>()
        .0
        .iter()
        .map(|f| Commit {
            oid: f[0].trim_start_matches('\n').to_owned(),
            parents: f[1]
                .split(' ')
                .filter(|p| !p.is_empty())
                .take(MAX_PARENTS)
                .map(str::to_owned)
                .collect(),
            author: cut_utf8(f[2], MAX_IDENTITY),
            email: cut_utf8(f[3], MAX_IDENTITY),
            time: f[4].parse().unwrap_or(0),
            subject: cut_utf8(f[5], MAX_SUBJECT),
            subject_truncated: f[5].len() > MAX_SUBJECT,
            refs: f[6]
                .split(", ")
                .map(|r| r.trim().strip_prefix("HEAD -> ").unwrap_or(r.trim()))
                .filter(|r| !r.is_empty())
                .take(MAX_REFS)
                .map(str::to_owned)
                .collect(),
        })
        .collect()
}

/// Parses `git for-each-ref --format=%(refname:short)%00%(objectname)%00%(upstream:short)%00%(HEAD)%00%(worktreepath)%00 refs/heads`.
#[must_use]
pub fn parse_branches(out: &str) -> Vec<Branch> {
    out.split('\0')
        .collect::<Vec<_>>()
        .as_chunks::<5>()
        .0
        .iter()
        .filter_map(|f| {
            let name = f[0].trim_start_matches('\n');
            if name.is_empty() || !matches!(f[1].len(), 40 | 64) {
                return None;
            }
            Some(Branch {
                name: name.to_owned(),
                oid: f[1].to_owned(),
                upstream: (!f[2].is_empty()).then(|| f[2].to_owned()),
                is_head: f[3] == "*",
                worktree: (!f[4].is_empty()).then(|| f[4].to_owned()),
            })
        })
        .collect()
}

/// Parses `git remote -v` output: `name\turl (fetch)` / `name\turl (push)` lines.
#[must_use]
pub fn parse_remotes(out: &str) -> Vec<Remote> {
    let mut remotes: Vec<Remote> = Vec::new();
    for line in out.lines() {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let Some((url, kind)) = rest.rsplit_once(' ') else {
            continue;
        };
        let entry = match remotes.iter_mut().find(|r| r.name == name) {
            Some(r) => r,
            None => {
                remotes.push(Remote {
                    name: name.to_owned(),
                    fetch: None,
                    push: None,
                });
                remotes.last_mut().expect("just pushed")
            }
        };
        let url = url.trim();
        if url.is_empty() {
            continue;
        }
        match kind {
            "(fetch)" => entry.fetch = Some(url.to_owned()),
            "(push)" => entry.push = Some(url.to_owned()),
            _ => {}
        }
    }
    remotes
}

/// The version out of `git version 2.47.3` (anything after the first word).
#[must_use]
pub fn parse_version(out: &str) -> Option<String> {
    let line = out.lines().next()?;
    let rest = line.strip_prefix("git version ")?;
    let v = rest.trim();
    (!v.is_empty()).then(|| v.to_owned())
}

/// The first `max` bytes of `text` on a char boundary.
#[must_use]
pub fn cut_utf8(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_format_round_trip() {
        let out =
            "a1\0\0Alice\0a@x\x00100\0first\0HEAD -> main\0b2\0a1\0Bob\0b@x\x00200\0second\0\0";
        let commits = parse_log(out);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].parents, Vec::<String>::new());
        assert_eq!(commits[0].refs, vec!["main"]);
        assert_eq!(commits[1].parents, vec!["a1"]);
        assert!(commits[1].refs.is_empty());
    }

    #[test]
    fn log_bounds_every_field_of_a_hostile_commit() {
        let wide = "é".repeat(70_000);
        let parents: Vec<String> = (0..1_000).map(|i| format!("{i:040x}")).collect();
        let commits = parse_log(&format!(
            "a\0{}\0{wide}\0{wide}\0t\0s\0{}\0",
            parents.join(" "),
            (0..1_000)
                .map(|i| format!("r{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let c = &commits[0];
        assert!(c.author.len() <= MAX_IDENTITY && c.email.len() <= MAX_IDENTITY);
        assert_eq!(c.parents.len(), MAX_PARENTS);
        assert_eq!(c.refs.len(), MAX_REFS);
        assert!(serde_json::to_string(c).unwrap().len() < 8192);
    }

    #[test]
    fn log_drops_a_partial_trailing_record() {
        assert!(parse_log("a\0\0n\0e\0t\0").is_empty());
        assert!(parse_log("").is_empty());
    }
}
