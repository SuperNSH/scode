//! `scode-git` hot paths (divan, release): the porcelain v2 parse of comonad's reference
//! workload (2 k changes + 100 k untracked paths; comonad quotes 34.8 ms for its numstat
//! budget test, see `research/notes/ext-survey/comonad.md`), a 1 k-commit log parse and one
//! end-to-end `git status` on a 10 k-file work tree. p50/p95 are divan's median / 95th
//! percentile.

use divan::Bencher;
use scode_git::git::Git;
use scode_git::parse::{parse_log, parse_status};
use scode_git::status::status;

fn main() {
    divan::main();
}

fn porcelain_2k_changes_100k_paths() -> String {
    let mut out = String::with_capacity(8 << 20);
    out.push_str(
        "# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +0 -0\0",
    );
    for i in 0..2_000 {
        out.push_str(&format!(
            "1 .M N... 100644 100644 100644 a b src/dir{}/file{i}.rs\0",
            i % 50
        ));
    }
    for i in 0..100_000 {
        out.push_str(&format!("? untracked/dir{}/path{i}.txt\0", i % 100));
    }
    out
}

fn log_1k() -> String {
    let mut out = String::with_capacity(400_000);
    for i in 0u64..1_000 {
        out.push_str(&format!(
            "{i:040x}\0{:040x}\0Author {i}\0a{i}@example.org\01700000000\0fix: change number {i} in the parser\0\0",
            i.saturating_sub(1)
        ));
    }
    out
}

#[divan::bench]
fn parse_status_2k_changes_100k_paths(bencher: Bencher) {
    let out = porcelain_2k_changes_100k_paths();
    bencher.bench(|| {
        let status = parse_status(&out);
        assert_eq!(status.staged.len(), 0);
        assert_eq!(status.unstaged.len(), 2_000);
        assert_eq!(status.untracked.len(), 100_000);
    });
}

#[divan::bench]
fn parse_log_1k(bencher: Bencher) {
    let out = log_1k();
    bencher.bench(|| {
        assert_eq!(parse_log(&out).len(), 1_000);
    });
}

#[divan::bench]
fn status_end_to_end_10k_files(bencher: Bencher) {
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
    for d in 0..100 {
        std::fs::create_dir_all(root.join(format!("src/d{d}"))).unwrap();
        for f in 0..100 {
            std::fs::write(root.join(format!("src/d{d}/f{f}.txt")), "line\n").unwrap();
        }
    }
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "c"]);
    std::fs::write(root.join("src/d0/f0.txt"), "changed\n").unwrap();
    let git = Git::new(root);
    bencher.counter(10_000_u64).bench(|| {
        let parsed = status(&git).unwrap();
        assert_eq!(parsed.unstaged.len(), 1);
    });
}
