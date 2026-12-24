//! The real binary through the real `Supervisor`: fixtures are temp repositories made with
//! the `git` CLI; every reply is checked against `git`'s own answer.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::{Delivered, Reply};
use scode_service::supervisor::Supervisor;
use serde_json::Value;
use std::path::Path;

fn head_oid(dir: impl AsRef<Path>) -> String {
    String::from_utf8(git(dir.as_ref(), &["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_owned()
}

fn paths(changes: &[Value]) -> Vec<String> {
    changes
        .iter()
        .map(|c| c["path"].as_str().unwrap_or("").to_owned())
        .collect()
}

fn all_pages(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: scode_service::ipc::Op,
    key: &str,
    mut params: serde_json::Value,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cursor = 0u64;
    loop {
        params["cursor"] = serde_json::json!(cursor);
        let page = ok(&req(supervisor, handle, op.clone(), params.clone()).unwrap());
        let items = page[key].as_array().cloned().unwrap_or_default();
        out.extend(items);
        match page["next"].as_u64() {
            Some(next) => {
                assert!(next > cursor, "cursor must advance");
                cursor = next;
            }
            None => return out,
        }
    }
}

#[test]
fn clean_repo_status() {
    let dir = repo("clean");
    let supervisor = Supervisor::new(config(&dir));
    let root = dir.path().join("repo");
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    let opened = open(&supervisor, &handle, &root);
    assert_eq!(opened["root"], root.to_string_lossy().as_ref());
    assert_eq!(opened["workdir"], opened["root"]);
    assert_eq!(opened["branch"], "main");
    assert_eq!(opened["detached"], false);
    assert_eq!(opened["bare"], false);
    assert_eq!(opened["shallow"], false);
    assert_eq!(opened["trusted"], true);
    assert_eq!(opened["head"]["oid"], head_oid(&root));
    assert_eq!(opened["head"]["symbolicRef"], "refs/heads/main");
    assert!(opened["upstream"].is_null());
    assert!(
        opened["gitVersion"].as_str().unwrap().starts_with('2'),
        "{opened}"
    );
    assert_eq!(
        opened["gitDir"],
        root.join(".git").to_string_lossy().as_ref()
    );

    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(status["branch"], "main");
    assert_eq!(status["oid"], head_oid(&root));
    assert_eq!(
        status["counts"],
        serde_json::json!({"staged": 0, "unstaged": 0, "untracked": 0, "conflicted": 0})
    );
    assert_eq!(status["staged"], serde_json::json!([]));
    assert_eq!(status["unstaged"], serde_json::json!([]));
    assert_eq!(status["untracked"], serde_json::json!([]));
    assert_eq!(status["conflicted"], serde_json::json!([]));
    assert_eq!(status["total"], 0);
    assert!(status["next"].is_null());

    let info = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(info["open"], true);
    assert_eq!(info["threads"], 3, "main + worker + notify backend");
    assert_eq!(
        info["gitRuns"], 3,
        "git --version and git config at open + git status"
    );
    assert_eq!(
        ok(&req(
            &supervisor,
            &handle,
            scode_service::ipc::Op::Close,
            serde_json::json!({})
        )
        .unwrap()),
        serde_json::json!({})
    );
    assert_eq!(
        ok(&req(
            &supervisor,
            &handle,
            scode_service::ipc::Op::Status,
            serde_json::json!({})
        )
        .unwrap())["open"],
        false
    );
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            custom("status"),
            serde_json::json!({})
        )),
        ErrorCode::Parse,
        "status after close"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn modified_staged_untracked_conflicted_tree() {
    let dir = repo("tree");
    let root = dir.path().join("repo");
    git(&root, &["checkout", "-q", "-b", "side"]);
    std::fs::write(root.join("conflict.txt"), "side\n").unwrap();
    commit_all(&root, "side");
    git(&root, &["checkout", "-q", "main"]);
    std::fs::write(root.join("conflict.txt"), "main\n").unwrap();
    commit_all(&root, "main");
    let merge = std::process::Command::new("git")
        .args(["merge", "side"])
        .current_dir(&root)
        .env_clear()
        .envs(git_env(&dir.path().join("home")))
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge conflicts");
    assert!(root.join(".git/MERGE_HEAD").exists());
    std::fs::write(root.join("readme.md"), "# hi\n\nmore\n").unwrap();
    std::fs::write(root.join("staged.txt"), "staged\n").unwrap();
    git(&root, &["add", "staged.txt"]);
    std::fs::write(root.join("untracked.txt"), "u\n").unwrap();

    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(
        paths(status["staged"].as_array().unwrap()),
        vec!["staged.txt"]
    );
    assert_eq!(status["staged"][0]["status"], "added");
    assert_eq!(
        paths(status["unstaged"].as_array().unwrap()),
        vec!["readme.md"]
    );
    assert_eq!(
        paths(status["untracked"].as_array().unwrap()),
        vec!["untracked.txt"]
    );
    assert_eq!(
        paths(status["conflicted"].as_array().unwrap()),
        vec!["conflict.txt"]
    );
    assert_eq!(status["conflicted"][0]["status"], "conflicted");
    assert_eq!(
        status["counts"],
        serde_json::json!({"staged": 1, "unstaged": 1, "untracked": 1, "conflicted": 1})
    );
    assert_eq!(status["total"], 4);
    assert_eq!(status["len"], 4);
    assert!(status["next"].is_null());

    let diff = ok(&req(&supervisor, &handle, custom("diff"), serde_json::json!({})).unwrap());
    let files = diff["files"].as_array().unwrap();
    let by_path = |p: &str| {
        files
            .iter()
            .find(|f| f["path"] == p)
            .unwrap_or_else(|| panic!("{p} in {files:?}"))
    };
    assert_eq!(by_path("readme.md")["status"], "modified");
    assert_eq!(by_path("readme.md")["additions"], 2);
    assert_eq!(by_path("readme.md")["deletions"], 0);
    assert_eq!(by_path("readme.md")["binary"], false);
    assert!(
        files.iter().all(|f| f["path"] != "untracked.txt"),
        "untracked files are not in a diff"
    );
    let staged = ok(&req(
        &supervisor,
        &handle,
        custom("diff"),
        serde_json::json!({"staged": true}),
    )
    .unwrap());
    assert!(
        paths(staged["files"].as_array().unwrap()).contains(&"staged.txt".to_owned()),
        "{staged}"
    );
    assert_eq!(
        staged["total"],
        staged["files"].as_array().unwrap().len() as u64
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn rename_detection() {
    let dir = repo("rename");
    let root = dir.path().join("repo");
    std::fs::write(
        root.join("a.txt"),
        "line one\nline two\nline three\nline four\n",
    )
    .unwrap();
    commit_all(&root, "a");
    git(&root, &["mv", "a.txt", "b.txt"]);
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    let staged = status["staged"].as_array().unwrap();
    assert_eq!(staged.len(), 1, "{status}");
    assert_eq!(staged[0]["path"], "b.txt");
    assert_eq!(staged[0]["status"], "renamed");
    assert_eq!(staged[0]["from"], "a.txt");
    let diff = ok(&req(
        &supervisor,
        &handle,
        custom("diff"),
        serde_json::json!({"staged": true}),
    )
    .unwrap());
    let files = diff["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{diff}");
    assert_eq!(files[0]["path"], "b.txt");
    assert_eq!(files[0]["from"], "a.txt");
    assert_eq!(files[0]["status"], "renamed");
    assert_eq!(files[0]["similarity"], 100);
    assert_eq!(files[0]["additions"], 0);
    assert_eq!(files[0]["deletions"], 0);
    assert_eq!(files[0]["binary"], false);
    let unstaged = ok(&req(&supervisor, &handle, custom("diff"), serde_json::json!({})).unwrap());
    assert_eq!(unstaged["total"], 0);
    supervisor.close(&handle).unwrap();
}

#[test]
fn log_paging_with_cursors_100_commits() {
    let dir = repo("log");
    let root = dir.path().join("repo");
    for i in 1..100 {
        std::fs::write(root.join("readme.md"), format!("# hi\n\ncommit {i}\n")).unwrap();
        commit_all(&root, &format!("commit {i:03}"));
    }
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let first = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 37}),
    )
    .unwrap());
    assert_eq!(first["commits"].as_array().unwrap().len(), 37);
    assert_eq!(first["next"], 37);
    let commits = all_pages(
        &supervisor,
        &handle,
        custom("log"),
        "commits",
        serde_json::json!({"limit": 37}),
    );
    assert_eq!(commits.len(), 100);
    assert_eq!(commits[0]["oid"], head_oid(&root));
    assert_eq!(commits[0]["subject"], "commit 099");
    assert_eq!(commits[0]["author"], "Ada");
    assert_eq!(commits[0]["email"], "ada@example.org");
    assert_eq!(commits[0]["time"], 1_797_760_800, "2026-12-20T10:00:00Z");
    assert_eq!(commits[0]["refs"], serde_json::json!(["main"]));
    assert_eq!(commits[0]["parents"].as_array().unwrap().len(), 1);
    assert_eq!(commits[99]["subject"], "first");
    assert!(
        commits[99]["parents"].as_array().unwrap().is_empty(),
        "root commit"
    );
    let mut oids: Vec<String> = commits
        .iter()
        .map(|c| c["oid"].as_str().unwrap().to_owned())
        .collect();
    oids.sort();
    oids.dedup();
    assert_eq!(oids.len(), 100);
    let info = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(
        info["memo"], 3,
        "three log pages memoized (HEAD, cursor, limit)"
    );
    let rest = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"cursor": 100}),
    )
    .unwrap());
    assert_eq!(rest["commits"], serde_json::json!([]));
    assert!(rest["next"].is_null());
    let clamped = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 1000}),
    )
    .unwrap());
    assert_eq!(clamped["commits"].as_array().unwrap().len(), 100);
    assert!(clamped["next"].is_null());
    supervisor.close(&handle).unwrap();
}

#[test]
fn diff_numstat_and_diff_text_of_a_20_mib_file_is_binary_without_a_read() {
    let dir = repo("bigfile");
    let root = dir.path().join("repo");
    std::fs::write(root.join("readme.md"), "# hi\n\nsecond\n").unwrap();
    let big: Vec<u8> = (0..20_u64 << 20)
        .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
        .collect();
    assert!(big.len() == 20 << 20);
    std::fs::write(root.join("big.bin"), &big).unwrap();
    git(&root, &["add", "big.bin"]);
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let diff = ok(&req(&supervisor, &handle, custom("diff"), serde_json::json!({})).unwrap());
    let files = diff["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{diff}");
    assert_eq!(files[0]["path"], "readme.md");
    assert_eq!(
        (
            files[0]["additions"].as_u64(),
            files[0]["deletions"].as_u64()
        ),
        (Some(2), Some(0))
    );
    let staged = ok(&req(
        &supervisor,
        &handle,
        custom("diff"),
        serde_json::json!({"staged": true, "path": "big.bin"}),
    )
    .unwrap());
    let files = staged["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["binary"], true);
    assert!(files[0]["additions"].is_null(), "binary has no counts");

    let info = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap());
    let runs_before = info["gitRuns"].as_u64().unwrap();
    let started = Instant::now();
    let text = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "big.bin", "staged": true}),
    )
    .unwrap();
    let elapsed = started.elapsed();
    let result = ok(&text);
    assert_eq!(result["binary"], true, "{result}");
    assert_eq!(result["len"], 0);
    assert_eq!(result["sizeBytes"], 20u64 << 20);
    assert!(text.pixels.is_empty());
    assert!(
        elapsed < Duration::from_secs(2),
        "no read, no git: {elapsed:?}"
    );
    let info = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(
        info["gitRuns"].as_u64().unwrap(),
        runs_before + 1,
        "one git cat-file -s for the index blob, no diff, for a refused file"
    );

    let text = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "readme.md"}),
    )
    .unwrap();
    let result = ok(&text);
    assert_eq!(result["binary"], false);
    assert_eq!(result["truncated"], false);
    let patch = result["patch"].as_str().unwrap().to_owned();
    assert_eq!(result["len"], patch.len() as u64);
    assert!(
        text.pixels.is_empty(),
        "no raw payload: the patch is result.patch"
    );
    assert!(
        patch.starts_with("diff --git a/readme.md b/readme.md\n"),
        "{patch}"
    );
    assert!(patch.contains("+second\n"));
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            custom("diff_text"),
            serde_json::json!({"path": "readme.md", "maxBytes": 2 << 20})
        )),
        ErrorCode::Parse
    );
    let cut = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "readme.md", "maxBytes": 60}),
    )
    .unwrap();
    let result = ok(&cut);
    assert_eq!(result["truncated"], true);
    assert!(cut.pixels.is_empty());
    assert!(result["patch"].as_str().unwrap().len() <= 60);
    assert!(
        result["patch"].as_str().unwrap().ends_with('\n'),
        "cut on a line boundary: {:?}",
        result["patch"]
    );
    assert!(result["patch"].as_str().unwrap().len() < patch.len());
    supervisor.close(&handle).unwrap();
}

#[test]
fn subdirectory_open_discovers_the_root() {
    let dir = repo("subdir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("src/deep")).unwrap();
    std::fs::write(root.join("src/deep/x.rs"), "fn main() {}\n").unwrap();
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, root.join("src/deep"), &dir.path().join("home")).unwrap();
    let opened = open(&supervisor, &handle, root.join("src/deep"));
    assert_eq!(opened["root"], root.to_string_lossy().as_ref());
    assert_eq!(opened["workdir"], opened["root"]);
    assert_eq!(
        opened["gitDir"],
        root.join(".git").to_string_lossy().as_ref()
    );
    assert_eq!(
        opened["commonDir"],
        root.join(".git").to_string_lossy().as_ref()
    );
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(
        paths(status["untracked"].as_array().unwrap()),
        vec!["src/deep/x.rs"]
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn detached_head_and_bare_repository() {
    let dir = repo("detached");
    let root = dir.path().join("repo");
    std::fs::write(root.join("second"), "x\n").unwrap();
    commit_all(&root, "second");
    let oid = head_oid(&root);
    git(&root, &["checkout", "-q", "--detach", "HEAD~1"]);
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    let opened = open(&supervisor, &handle, &root);
    assert_eq!(opened["detached"], true);
    assert!(opened["branch"].is_null());
    assert!(opened["head"]["symbolicRef"].is_null());
    assert_ne!(opened["head"]["oid"], oid);
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert!(status["branch"].is_null());
    let branches = ok(&req(
        &supervisor,
        &handle,
        custom("branches"),
        serde_json::json!({}),
    )
    .unwrap());
    let list = branches["branches"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "main");
    assert_eq!(list[0]["isHead"], false);
    assert_eq!(list[0]["oid"], oid);
    assert!(list[0]["upstream"].is_null());
    assert_eq!(
        ok(&req(
            &supervisor,
            &handle,
            custom("remotes"),
            serde_json::json!({})
        )
        .unwrap()),
        serde_json::json!({"remotes": [], "total": 0})
    );
    supervisor.close(&handle).unwrap();

    let bare = scratch("bare");
    init(bare.path(), true);
    git(bare.path(), &["config", "core.bare", "true"]);
    let supervisor = Supervisor::new(config(&bare));
    let handle = spawn(&supervisor, bare.path(), &bare.path().join("home")).unwrap();
    let opened = open(&supervisor, &handle, bare.path());
    assert_eq!(opened["bare"], true);
    assert!(opened["workdir"].is_null());
    assert_eq!(opened["head"]["symbolicRef"], "refs/heads/main");
    assert!(opened["head"]["oid"].is_null(), "no commit yet");
    let branches = ok(&req(
        &supervisor,
        &handle,
        custom("branches"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(branches["branches"], serde_json::json!([]));
    let status = req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap();
    let error = err(&status);
    assert_eq!(error.code, ErrorCode::Io);
    assert!(
        error
            .detail
            .clone()
            .unwrap_or_default()
            .contains("work tree"),
        "{error:?}"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn non_repo_is_parse_error() {
    let dir = scratch("nonrepo");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, dir.path(), &dir.path().join("home")).unwrap();
    let reply = req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Open,
        serde_json::json!({"root": dir.path().to_string_lossy()}),
    )
    .unwrap();
    let error = err(&reply);
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("not a git repository"), "{error:?}");
    let missing = req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Open,
        serde_json::json!({}),
    )
    .unwrap();
    assert_eq!(err(&missing).code, ErrorCode::Parse, "root missing");
    let info = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(info["open"], false);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn git_missing_from_path_is_io_error() {
    let dir = repo("nogit");
    let supervisor = Supervisor::new(config(&dir));
    let mut env = git_env(&dir.path().join("home"));
    env.retain(|(k, _)| k != "PATH");
    env.push(("PATH".into(), "/nonexistent/bin".into()));
    let root = dir.path().join("repo");
    let handle = spawn_with(&supervisor, &root, &dir.path().join("home"), env).unwrap();
    let reply = req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Open,
        serde_json::json!({"root": root.to_string_lossy(), "trusted": true}),
    )
    .unwrap();
    let error = err(&reply);
    assert_eq!(error.code, ErrorCode::Io);
    assert!(error.message.contains("git --version"), "{error:?}");
    assert!(
        error
            .detail
            .clone()
            .unwrap_or_default()
            .contains("No such file or directory"),
        "{error:?}"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn hostile_filenames_round_trip() {
    let dir = repo("hostile");
    let root = dir.path().join("repo");
    let names = [
        "new\nline.txt",
        "quote\"d.txt",
        "日本語 ファイル.txt",
        "tab\there.txt",
        "lead ing.txt",
        "back\\slash.txt",
        "emoji-🦀.txt",
    ];
    for name in names {
        std::fs::write(root.join(name), "x\n").unwrap();
    }
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    let mut got = paths(status["untracked"].as_array().unwrap());
    got.sort();
    let mut want: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
    assert_eq!(status["counts"]["untracked"], names.len());
    git(&root, &["add", "-A"]);
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(
        paths(status["staged"].as_array().unwrap()).len(),
        names.len()
    );
    let diff = ok(&req(
        &supervisor,
        &handle,
        custom("diff"),
        serde_json::json!({"staged": true}),
    )
    .unwrap());
    let mut got = paths(diff["files"].as_array().unwrap());
    got.sort();
    assert_eq!(got, want);
    let text = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "new\nline.txt", "staged": true}),
    )
    .unwrap();
    let patch = ok(&text)["patch"].as_str().unwrap().to_owned();
    assert!(patch.contains("+++ \"b/new\\nline.txt\""), "{patch:?}");
    supervisor.close(&handle).unwrap();
}

fn fast_import_1000_x_70kib(dir: impl AsRef<Path>) {
    let dir = dir.as_ref();
    let message = "x".repeat(70_000);
    let mut stream = String::with_capacity(72 << 20);
    stream.push_str("blob\nmark :100000\ndata 3\nhi\n");
    for i in 1..=1000u32 {
        let from = if i == 1 {
            String::new()
        } else {
            format!("from :{}\n", i - 1)
        };
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{i}\nauthor Ada <ada@example.org> 1766224800 +0000\ncommitter Ada <ada@example.org> 1766224800 +0000\ndata {}\n{message}\n{from}M 100644 :100000 file.txt\n",
            message.len()
        ));
    }
    stream.push_str("done\n");
    let stream_path =
        std::env::temp_dir().join(format!("scode-git-fi-{}.stream", std::process::id()));
    std::fs::write(&stream_path, &stream).unwrap();
    let out = std::process::Command::new("git")
        .args(["fast-import", "--quiet", "--force"])
        .current_dir(dir)
        .env_clear()
        .envs(git_env(&dir.join("home")))
        .stdin(std::process::Stdio::from(
            std::fs::File::open(&stream_path).unwrap(),
        ))
        .output()
        .unwrap();
    std::fs::remove_file(&stream_path).ok();
    assert!(
        out.status.success(),
        "{} (stream was {})",
        String::from_utf8_lossy(&out.stderr),
        stream_path.display()
    );
    git(dir, &["reset", "-q", "--hard"]);
}

#[test]
fn git_output_over_64_mib_is_killed_unsupported() {
    let dir = repo("oversized");
    let root = dir.path().join("repo");
    fast_import_1000_x_70kib(&root);
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    let opened = open(&supervisor, &handle, &root);
    assert!(opened["head"]["oid"].as_str().unwrap().len() == 40);
    let started = Instant::now();
    let reply = req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 1000}),
    );
    eprintln!(
        "log reply after {:?}: {:?}",
        started.elapsed(),
        reply.as_ref().map(|d| &d.reply)
    );
    let reply = reply.unwrap();
    let elapsed = started.elapsed();
    let error = err(&reply);
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert!(
        error
            .detail
            .clone()
            .unwrap_or_default()
            .contains("git killed"),
        "{error:?}"
    );
    eprintln!("oversized log answered in {elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(
        wait_until(Duration::from_secs(2), || children_of(handle.pid())
            .is_empty()),
        "git child reaped: {:?}",
        children_of(handle.pid())
    );
    let still = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 10}),
    )
    .unwrap());
    assert_eq!(
        still["commits"].as_array().unwrap().len(),
        10,
        "the service survives"
    );
    assert_eq!(
        still["commits"][0]["subjectTruncated"], true,
        "a 70 KiB subject is cut to fit a header"
    );
    assert!(serde_json::to_string(&still).unwrap().len() < 64 * 1024);
    assert!(supervisor.quarantined().is_empty());
    let page: Delivered = req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 10}),
    )
    .unwrap();
    assert!(matches!(page.reply, Reply::Ok(_)));
    assert!(page.elapsed < Duration::from_secs(5));
    supervisor.close(&handle).unwrap();
}

#[test]
fn header_budget_pages_a_3000_file_status() {
    let dir = repo("pages");
    let root = dir.path().join("repo");
    for i in 0..3_000 {
        std::fs::write(root.join(format!("u{i:05}.txt")), "x\n").unwrap();
    }
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let first = req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap();
    let header_len = serde_json::to_string(&first.reply).unwrap().len();
    assert!(header_len < 64 * 1024, "header {header_len}");
    let page = ok(&first);
    assert_eq!(page["counts"]["untracked"], 3_000);
    assert_eq!(page["total"], 3_000);
    assert_eq!(
        page["len"],
        page["staged"].as_array().unwrap().len() + page["untracked"].as_array().unwrap().len()
    );
    assert_eq!(page["next"], page["len"]);
    assert!(page["len"].as_u64().unwrap() < 3_000);
    let all = all_pages(
        &supervisor,
        &handle,
        custom("status"),
        "untracked",
        serde_json::json!({"limit": 400}),
    );
    assert_eq!(all.len(), 3_000, "every file reachable through the pages");
    let diff = req(&supervisor, &handle, custom("diff"), serde_json::json!({})).unwrap();
    assert!(serde_json::to_string(&diff.reply).unwrap().len() < 64 * 1024);
    supervisor.close(&handle).unwrap();
}

#[test]
fn unsupported_ops_and_bad_params_are_structured() {
    let dir = repo("ops");
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            scode_service::ipc::Op::Render,
            serde_json::json!({})
        )),
        ErrorCode::Unsupported
    );
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            custom("diff_text"),
            serde_json::json!({})
        )),
        ErrorCode::Parse
    );
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            custom("log"),
            serde_json::json!({"limit": -1})
        )),
        ErrorCode::Parse
    );
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            custom("log"),
            serde_json::json!({"limit": "x"})
        )),
        ErrorCode::Parse
    );
    assert_eq!(
        expect_code(req(
            &supervisor,
            &handle,
            custom("diff"),
            serde_json::json!({"staged": "yes"})
        )),
        ErrorCode::Parse
    );
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let started = Instant::now();
    let clamped = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 99999999}),
    )
    .unwrap());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "answered by the event, never 99999999 ms: {:?}",
        started.elapsed()
    );
    assert_eq!(clamped["events"][0]["kind"], "head");
    supervisor.close(&handle).unwrap();
}
