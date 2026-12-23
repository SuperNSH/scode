//! The pure parsers against the comonad `git_parse.rs` and gitublo `status.rs` fixtures, the
//! hostile-input rule (a malformed record is skipped, never a panic) and comonad's budget
//! (100 k changes in < 100 ms, release).

use scode_git::model::{Change, FileStatus};
use scode_git::parse::{
    fields, parse_branches, parse_log, parse_name_status, parse_numstat, parse_remotes,
    parse_status, parse_version,
};

fn statuses(changes: &[Change]) -> Vec<(&str, FileStatus)> {
    changes
        .iter()
        .map(|c| (c.path.as_str(), c.status))
        .collect()
}

#[test]
fn porcelain_v2() {
    let out = "# branch.oid abc\0# branch.head feat/x\0# branch.upstream origin/feat/x\0# branch.ab +2 -3\0\
1 .M N... 100644 100644 100644 a b src/a.rs\0\
2 R. N... 100644 100644 100644 a b R100 new name.rs\0old.rs\0\
1 D. N... 100644 000000 000000 a b gone.rs\0\
? new file.txt\0";
    let s = parse_status(out);
    assert_eq!(s.branch.head.as_deref(), Some("feat/x"));
    assert_eq!(s.branch.oid.as_deref(), Some("abc"));
    assert_eq!(s.branch.upstream.as_deref(), Some("origin/feat/x"));
    assert_eq!((s.branch.ahead, s.branch.behind), (2, 3));
    assert_eq!(
        s.staged,
        vec![
            Change::from_to("old.rs", "new name.rs", FileStatus::Renamed),
            Change::new("gone.rs", FileStatus::Deleted),
        ]
    );
    assert_eq!(statuses(&s.unstaged), [("src/a.rs", FileStatus::Modified)]);
    assert_eq!(
        statuses(&s.untracked),
        [("new file.txt", FileStatus::Untracked)]
    );
}

#[test]
fn every_index_and_worktree_letter() {
    let out = "1 M. N... 100644 100644 100644 a b m.rs\0\
1 .M N... 100644 100644 100644 a b w.rs\0\
1 A. N... 000000 100644 000000 a b a.rs\0\
1 D. N... 100644 000000 000000 a b d.rs\0\
1 T. N... 100644 100755 100644 a b t.rs\0\
1 AM N... 000000 100644 000000 a b am.rs\0\
1 AD N... 000000 000000 000000 a b ad.rs\0\
1 MM N... 100644 100644 100644 a b mm.rs\0\
2 R. N... 100644 100644 100644 a b R96 r.rs\0old.rs\0\
2 .R N... 100644 100644 100644 a b R96 r2.rs\0old2.rs\0\
2 C. N... 100644 100644 100644 a b C75 c.rs\0src.rs\0\
2 .C N... 100644 100644 100644 a b C75 c2.rs\0src2.rs\0";
    let s = parse_status(out);
    let staged = statuses(&s.staged);
    assert_eq!(
        staged,
        vec![
            ("m.rs", FileStatus::Modified),
            ("a.rs", FileStatus::Added),
            ("d.rs", FileStatus::Deleted),
            ("t.rs", FileStatus::Modified),
            ("am.rs", FileStatus::Added),
            ("ad.rs", FileStatus::Added),
            ("mm.rs", FileStatus::Modified),
            ("r.rs", FileStatus::Renamed),
            ("c.rs", FileStatus::Copied),
        ]
    );
    let unstaged = statuses(&s.unstaged);
    assert_eq!(
        unstaged,
        vec![
            ("w.rs", FileStatus::Modified),
            ("am.rs", FileStatus::Modified),
            ("ad.rs", FileStatus::Deleted),
            ("mm.rs", FileStatus::Modified),
            ("r2.rs", FileStatus::Renamed),
            ("c2.rs", FileStatus::Copied),
        ]
    );
    assert_eq!(s.staged[7].from.as_deref(), Some("old.rs"));
    assert_eq!(s.staged[8].from.as_deref(), Some("src.rs"));
}

#[test]
fn rename_in_both_sides_is_staged_and_unstaged() {
    let s = parse_status("2 RM N... 100644 100644 100644 a b R90 new\0old\0");
    assert_eq!(
        s.staged,
        vec![Change::from_to("old", "new", FileStatus::Renamed)]
    );
    assert_eq!(s.unstaged, vec![Change::new("new", FileStatus::Modified)]);
}

#[test]
fn unmerged_and_ignored_records() {
    let out = "u UU N... 100644 100644 100644 100644 a b c both.rs\0\
u AA N... 100644 100644 100644 000000 a b 0 add.rs\0\
u DU N... 100644 000000 000000 100644 a 0 d del.rs\0\
! ignored.log\0\
? untracked\0";
    let s = parse_status(out);
    assert_eq!(
        statuses(&s.conflicted),
        vec![
            ("both.rs", FileStatus::Conflicted),
            ("add.rs", FileStatus::Conflicted),
            ("del.rs", FileStatus::Conflicted),
        ]
    );
    assert_eq!(
        statuses(&s.untracked),
        [("untracked", FileStatus::Untracked)]
    );
    assert!(s.staged.is_empty() && s.unstaged.is_empty());
}

#[test]
fn headers_detached_initial_no_upstream_stash() {
    let s = parse_status("# branch.oid (initial)\0# branch.head main\0");
    assert!(s.branch.oid.is_none());
    assert_eq!(s.branch.head.as_deref(), Some("main"));
    assert!(s.branch.upstream.is_none());
    let s = parse_status("# branch.oid abc\0# branch.head (detached)\0");
    assert!(s.branch.head.is_none());
    assert!(s.branch.upstream.is_none());
    let s = parse_status("# branch.oid abc\0# branch.head x\0# branch.ab +5 -7\0# stash 3\0");
    assert_eq!(
        (s.branch.ahead, s.branch.behind),
        (0, 0),
        "ab without upstream is ignored"
    );
    assert_eq!(s.branch.stash, 3);
    let s = parse_status(
        "# branch.oid abc\0# branch.head x\0# branch.upstream origin/x\0# branch.ab +5 -7\0",
    );
    assert_eq!((s.branch.ahead, s.branch.behind), (5, 7));
    assert_eq!(s.branch.upstream.as_deref(), Some("origin/x"));
}

#[test]
fn staged_deletion_back_as_untracked_is_both() {
    let s = parse_status("1 D. N... 100644 000000 000000 a 0 f.txt\0? f.txt\0");
    assert_eq!(statuses(&s.staged), [("f.txt", FileStatus::Deleted)]);
    assert_eq!(statuses(&s.untracked), [("f.txt", FileStatus::Untracked)]);
}

#[test]
fn comonad_status_relative_to_folder_becomes_repo_relative() {
    let out = "1 .M N... 100644 100644 100644 a b app/src/main.rs\0? app/new file.rs\0";
    let s = parse_status(out);
    assert_eq!(
        statuses(&s.unstaged),
        [("app/src/main.rs", FileStatus::Modified)]
    );
    assert_eq!(
        statuses(&s.untracked),
        [("app/new file.rs", FileStatus::Untracked)]
    );
}

#[test]
fn malformed_records_are_skipped_not_panics() {
    let out = "1 XY\0\
1 .M N... 100644 100644 100644 a b\0\
1\0\
u UU N... 100644 100644 100644 100644 a b\0\
?\0
1  N... 100644 100644 100644 a b empty-xy\0\
?\0
!x\0\
#\0\
# branch.ab x y\0\
2 .R N... 100644 100644 100644 a b R100\0";
    let s = parse_status(out);
    assert!(
        s.staged.is_empty(),
        "staged {:?} / untracked {:?}",
        s.staged,
        s.untracked
    );
    assert!(s.unstaged.is_empty(), "unstaged");
    assert!(s.conflicted.is_empty(), "conflicted");
    assert_eq!((s.branch.ahead, s.branch.behind), (0, 0));
}

#[test]
fn fields_helper() {
    assert_eq!(fields("1 .M N... a b p q", 5).unwrap()[5], "p q");
    assert_eq!(fields("a b", 1).unwrap(), vec!["a", "b"]);
    assert!(fields("a b", 2).is_none());
    assert!(fields(" b", 1).is_none(), "empty field");
    assert!(fields("a b", 5).is_none());
}

#[test]
fn name_status_with_scores_renames_copies() {
    let out = "R100\0old.rs\0new.rs\0C75\0src\0dst\0A\0added\0D\0gone\0M\0mod\0T\0type\0";
    let got = parse_name_status(out);
    assert_eq!(
        got[0],
        (
            Change::from_to("old.rs", "new.rs", FileStatus::Renamed),
            Some(100)
        )
    );
    assert_eq!(
        got[1],
        (Change::from_to("src", "dst", FileStatus::Copied), Some(75))
    );
    assert_eq!(got[2], (Change::new("added", FileStatus::Added), None));
    assert_eq!(got[3], (Change::new("gone", FileStatus::Deleted), None));
    assert_eq!(got[4], (Change::new("mod", FileStatus::Modified), None));
    assert_eq!(got[5], (Change::new("type", FileStatus::Modified), None));
}

#[test]
fn name_status_line_fed_output_and_hostile_tail() {
    let out = "M\tsrc/a b.ts\nA\tx\n";
    let got = parse_name_status(&out.replace(['\t', '\n'], "\0"));
    assert_eq!(
        statuses(&got.iter().map(|(c, _)| c.clone()).collect::<Vec<_>>()),
        vec![
            ("src/a b.ts", FileStatus::Modified),
            ("x", FileStatus::Added),
        ]
    );
    assert!(
        parse_name_status("R100\0only-old\0").is_empty(),
        "missing new path stops"
    );
    assert!(parse_name_status("R100\0").is_empty());
    assert_eq!(
        parse_name_status("X\0odd\0M\0ok\0").len(),
        1,
        "unknown letter skipped"
    );
    assert!(parse_name_status("").is_empty());
}

#[test]
fn numstat_renames_and_binaries() {
    let out = "3\t1\tapp/a.rs\0-\t-\tapp/p.png\x000\t0\t\0app/old.rs\0app/new.rs\0";
    let stats = parse_numstat(out);
    let seen: Vec<_> = stats
        .iter()
        .map(|s| (s.path.as_str(), s.added, s.removed))
        .collect();
    assert_eq!(
        seen,
        [
            ("app/a.rs", Some(3), Some(1)),
            ("app/p.png", None, None),
            ("app/new.rs", Some(0), Some(0)),
        ]
    );
}

#[test]
fn numstat_hostile() {
    assert!(parse_numstat("").is_empty());
    assert!(parse_numstat("no-tabs\0").is_empty());
    assert!(parse_numstat("a\tb\t\0").is_empty(), "rename without paths");
    let stats = parse_numstat("x\ty\tp\x0012\t3\tq\n\0");
    assert_eq!((stats[0].added, stats[0].removed), (None, None));
    assert_eq!(stats[1].path, "q");
    assert_eq!((stats[1].added, stats[1].removed), (Some(12), Some(3)));
}

#[test]
fn parses_a_large_numstat_in_time() {
    let mut out = String::with_capacity(4_000_000);
    for i in 0..100_000u32 {
        out.push_str(&format!("12\t3\tsrc/dir{}/file{i}.rs\0", i % 100));
    }
    let start = std::time::Instant::now();
    assert_eq!(parse_numstat(&out).len(), 100_000);
    let elapsed = start.elapsed();
    let budget = std::time::Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 100 });
    eprintln!("numstat of 100,000 files: {elapsed:?}");
    assert!(elapsed <= budget, "{elapsed:?} > {budget:?}");
}

#[test]
fn log_escapes_and_decorations() {
    let out = "a1\0p1 p2\0Ada\r\nL\0ada@example.org\x001700000000\0fix: %s %x00 \\ \"quote\" \\u{1f600}\0HEAD -> main, tag: v1, origin/main\0\
b2\0\0Bob\0b@x\0not-a-time\0\n\nsubject keeps newlines\0\0";
    let commits = parse_log(out);
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].parents, vec!["p1", "p2"]);
    assert_eq!(commits[0].time, 1_700_000_000);
    assert_eq!(commits[0].subject, "fix: %s %x00 \\ \"quote\" \\u{1f600}");
    assert_eq!(commits[0].refs, vec!["main", "tag: v1", "origin/main"]);
    assert_eq!(commits[1].parents, Vec::<String>::new());
    assert_eq!(commits[1].time, 0);
    assert_eq!(commits[1].subject, "\n\nsubject keeps newlines");
    assert!(commits[1].refs.is_empty());
}

#[test]
fn log_subject_and_refs_are_capped() {
    let subject = "é".repeat(2_000);
    let refs = (0..100)
        .map(|i| format!("tag: t{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let out = format!("a\0\0n\0e\0t\0{subject}\0{refs}\0");
    let commits = parse_log(&out);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject.len(), 1024, "cut on a char boundary");
    assert!(commits[0].subject_truncated);
    assert_eq!(commits[0].refs.len(), 64);
    let out = "a\0\0n\0e\0t\0short\0main\0";
    assert!(!parse_log(out)[0].subject_truncated);
    assert!(
        !serde_json::to_string(&parse_log(out)[0])
            .unwrap()
            .contains("subjectTruncated")
    );
}

#[test]
fn log_partial_and_empty() {
    assert!(parse_log("").is_empty());
    assert!(parse_log("a\0\0n\0e\0t\0").is_empty(), "6 fields: partial");
    assert_eq!(parse_log("a\0\0n\0e\0t\0s\0\0").len(), 1);
    assert_eq!(
        parse_log("a\0\0n\0e\0t\0s\0\0a\0\0n\0e\0t\0s\0r\0").len(),
        2
    );
}

#[test]
fn branches_for_each_ref() {
    let oid = "a".repeat(40);
    let out = format!(
        "main\0{oid}\0up\0*\0\0feat/x\0{oid}\0\0\0/home/r/.git/worktrees/x\0\0broken\0\0\0\0"
    );
    let branches = parse_branches(&out);
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0].name, "main");
    assert_eq!(branches[0].upstream.as_deref(), Some("up"));
    assert!(branches[0].is_head);
    assert_eq!(branches[1].name, "feat/x");
    assert!(!branches[1].is_head);
    assert_eq!(
        branches[1].worktree.as_deref(),
        Some("/home/r/.git/worktrees/x")
    );
    assert!(parse_branches("").is_empty());
}

#[test]
fn remotes_verbose() {
    let out = "origin\tgit@github.com:o/r.git (fetch)\norigin\tgit@github.com:o/r.git (push)\nup\thttps://x/y (fetch)\nup\thttps://push/y (push)\nweird\t\n";
    let remotes = parse_remotes(out);
    assert_eq!(remotes.len(), 2, "a remote without urls is not listed");
    assert_eq!(remotes[0].fetch.as_deref(), Some("git@github.com:o/r.git"));
    assert_eq!(remotes[0].push.as_deref(), Some("git@github.com:o/r.git"));
    assert_eq!(remotes[1].push.as_deref(), Some("https://push/y"));
    assert!(parse_remotes("").is_empty());
}

#[test]
fn version() {
    assert_eq!(
        parse_version("git version 2.47.3\n").as_deref(),
        Some("2.47.3")
    );
    assert_eq!(
        parse_version("git version 2.48.0 (Apple Git-123)").as_deref(),
        Some("2.48.0 (Apple Git-123)")
    );
    assert!(parse_version("").is_none());
    assert!(parse_version("git 2").is_none());
}

#[test]
fn random_bytes_never_panic() {
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }
    let alphabet: &[u8] = b"012u?!# \t\n.RMADTC-+abc/\\\0\x80\xff";
    let mut rng = Lcg(42);
    for round in 0..2000 {
        let len = (rng.next() % 400) as usize;
        let out: Vec<u8> = (0..len)
            .map(|i| {
                if rng.next().is_multiple_of(4) && i > 0 && i < len - 1 {
                    b'\0'
                } else {
                    alphabet[(rng.next() as usize) % alphabet.len()]
                }
            })
            .collect();
        let text = String::from_utf8_lossy(&out);
        let status = parse_status(&text);
        let _ = parse_name_status(&text);
        let _ = parse_numstat(&text);
        let _ = parse_log(&text);
        let _ = parse_branches(&text);
        let _ = parse_remotes(&text);
        let _ = parse_version(&text);
        assert!(
            status.staged.len()
                + status.unstaged.len()
                + status.untracked.len()
                + status.conflicted.len()
                <= len
        );
        if round == 1999 {
            eprintln!("fuzz rounds done");
        }
    }
}
