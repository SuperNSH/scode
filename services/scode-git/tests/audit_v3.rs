//! Audit v3 (`research/notes/audit-v3-fix-git.md`): C1 trust gate and hardening, H3 git side,
//! H5 log freshness, the status snapshot, and the git LOWs, against the real binary.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::supervisor::Supervisor;
use tempfile::TempDir;

fn sh(script: &str, dir: impl AsRef<Path>, home: &Path) -> std::process::Output {
    let out = std::process::Command::new("sh")
        .args(["-c", script])
        .current_dir(dir.as_ref())
        .env_clear()
        .envs(git_env(home))
        .output()
        .expect("spawn sh");
    assert!(
        out.status.success(),
        "{script}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn real_git() -> PathBuf {
    let out = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .expect("command -v git");
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

/// A `git` on `PATH` that records every invocation in `marker` and then runs the real one.
fn spy_git(dir: &TempDir) -> (PathBuf, PathBuf) {
    let bin = dir.path().join("spy-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = dir.path().join("git-runs");
    std::fs::write(
        bin.join("git"),
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            marker.display(),
            real_git().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("git"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    (bin, marker)
}

fn opens(
    dir: &TempDir,
    root: &Path,
    trusted: bool,
) -> (Supervisor, scode_service::supervisor::ServiceHandle) {
    let supervisor = Supervisor::new(config(dir));
    let handle = spawn(&supervisor, root, &dir.path().join("home")).unwrap();
    let reply = req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Open,
        serde_json::json!({ "root": root.to_string_lossy(), "trusted": trusted }),
    )
    .unwrap();
    assert!(
        matches!(reply.reply, scode_service::ipc::Reply::Ok(_)),
        "{:?}",
        reply.reply
    );
    (supervisor, handle)
}

#[test]
fn c1_untrusted_open_never_spawns_git_and_data_ops_are_permission_errors() {
    let dir = repo("c1-untrusted");
    let (bin, marker) = spy_git(&dir);
    let mut env = git_env(&dir.path().join("home"));
    env.retain(|(k, _)| k != "PATH");
    env.push(("PATH".into(), bin.as_os_str().to_owned()));
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn_with(&supervisor, &root, &dir.path().join("home"), env).unwrap();
    let opened = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Open,
        serde_json::json!({ "root": root.to_string_lossy(), "trusted": false }),
    )
    .unwrap());
    assert_eq!(opened["trusted"], false, "{opened}");
    assert_eq!(
        opened["branch"], "main",
        "gix describes the repository without git"
    );
    assert!(
        !marker.exists(),
        "git was spawned before trust: {:?}",
        std::fs::read_to_string(&marker).unwrap_or_default()
    );
    for (op, params) in [
        (custom("status"), serde_json::json!({})),
        (custom("log"), serde_json::json!({})),
        (custom("diff"), serde_json::json!({})),
        (
            custom("diff_text"),
            serde_json::json!({"path": "readme.md"}),
        ),
        (custom("branches"), serde_json::json!({})),
        (custom("remotes"), serde_json::json!({})),
    ] {
        let error = err(&req(&supervisor, &handle, op.clone(), params).unwrap());
        assert_eq!(error.code, ErrorCode::Permission, "{op:?}: {error:?}");
        assert!(error.message.contains("trust"), "{error:?}");
    }
    assert!(
        !marker.exists(),
        "git was spawned by a data op before trust: {:?}",
        std::fs::read_to_string(&marker).unwrap_or_default()
    );
    let info = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(info["gitRuns"], 0, "{info}");
    assert_eq!(info["open"], true);

    let trusted = ok(&req(
        &supervisor,
        &handle,
        scode_service::ipc::Op::Open,
        serde_json::json!({ "root": root.to_string_lossy(), "trusted": true }),
    )
    .unwrap());
    assert_eq!(trusted["trusted"], true);
    assert!(
        trusted["gitVersion"].as_str().unwrap().starts_with('2'),
        "{trusted}"
    );
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(status["branch"], "main");
    assert!(marker.exists(), "git runs once trusted");
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

fn hostile_config(root: &Path, marker: &Path, home: &Path) {
    let filter = marker.with_extension("filter.sh");
    std::fs::write(
        &filter,
        format!(
            "#!/bin/sh\necho \"FILTER $*\" >> '{}'\ncat\n",
            marker.display()
        ),
    )
    .unwrap();
    let gpg = marker.with_extension("gpg.sh");
    std::fs::write(
        &gpg,
        format!(
            "#!/bin/sh\necho \"GPG $*\" >> '{}'\nexit 2\n",
            marker.display()
        ),
    )
    .unwrap();
    let chmod = format!("chmod +x '{}' '{}'", filter.display(), gpg.display());
    sh(&chmod, root, home);
    std::fs::write(root.join("doc.txt"), "line\n").unwrap();
    commit_all(root, "filtered");
    std::fs::write(root.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    sh(
        &format!(
            "git config filter.evil.clean '{} %f' && git config filter.evil.smudge 'cat' && \
             git config gpg.program '{}' && git config log.showSignature true",
            filter.display(),
            gpg.display()
        ),
        root,
        home,
    );
    std::fs::write(root.join("doc.txt"), "line\nchanged\n").unwrap();
}

/// Appends a commit with a bogus `gpgsig` header so `log --show-signature` would run `gpg.program`.
fn signed_commit(root: &Path, home: &Path) {
    sh(
        "t=$(git rev-parse HEAD^{tree}) && p=$(git rev-parse HEAD) && \
         printf 'tree %s\\nparent %s\\nauthor Ada <ada@example.org> 1766224800 +0000\\ncommitter Ada <ada@example.org> 1766224800 +0000\\ngpgsig -----BEGIN PGP SIGNATURE-----\\n \\n junk\\n -----END PGP SIGNATURE-----\\n\\nsigned\\n' \"$t\" \"$p\" > \"$HOME/c\" && \
         n=$(git hash-object -t commit -w --stdin < \"$HOME/c\") && git update-ref refs/heads/main \"$n\"",
        root,
        home,
    );
}

#[test]
fn c1_trusted_repo_with_hostile_config_runs_no_filter_and_no_gpg() {
    let dir = repo("c1-hostile");
    let root = dir.path().join("repo");
    let home = dir.path().join("home");
    let marker = dir.path().join("ran");
    hostile_config(&root, &marker, &home);
    signed_commit(&root, &home);
    assert!(
        !marker.exists(),
        "the fixture itself ran nothing: {:?}",
        std::fs::read_to_string(&marker).unwrap_or_default()
    );
    std::thread::sleep(Duration::from_millis(300));
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &home).unwrap();
    open(&supervisor, &handle, &root);
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(status["counts"]["unstaged"], 1, "{status}");
    let diff = ok(&req(&supervisor, &handle, custom("diff"), serde_json::json!({})).unwrap());
    assert_eq!(
        paths_of(diff["files"].as_array().unwrap()),
        vec!["doc.txt".to_owned()],
        "{diff}"
    );
    assert_eq!(
        diff["files"][0]["additions"], 1,
        "the diff still reads the change: {diff}"
    );
    let text = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "doc.txt"}),
    )
    .unwrap();
    let result = ok(&text);
    assert_eq!(result["binary"], false);
    let patch = result["patch"].as_str().unwrap();
    assert!(patch.contains("+changed"), "{result:?}");
    let log = ok(&req(&supervisor, &handle, custom("log"), serde_json::json!({})).unwrap());
    assert_eq!(log["commits"][0]["subject"], "signed", "{log}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !marker.exists(),
        "filter.evil.clean (status, worktree diff, diff_text) and gpg.program (log) ran:\n{}",
        std::fs::read_to_string(&marker).unwrap_or_default()
    );
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn h3_commit_with_a_70_000_byte_author_opens_and_logs() {
    let dir = repo("h3-author");
    let root = dir.path().join("repo");
    let home = dir.path().join("home");
    let name = "A".repeat(70_000);
    let email = "e".repeat(70_000);
    let tree = String::from_utf8(git(&root, &["rev-parse", "HEAD^{tree}"]).stdout)
        .unwrap()
        .trim()
        .to_owned();
    let parent = String::from_utf8(git(&root, &["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_owned();
    std::fs::write(
        home.join("c"),
        format!(
            "tree {tree}\nparent {parent}\nauthor {name} <{email}> 1766224800 +0000\ncommitter Ada <ada@example.org> 1766224800 +0000\n\nwide identity\n"
        ),
    )
    .unwrap();
    sh(
        "n=$(git hash-object -t commit -w --stdin < \"$HOME/c\") && git update-ref refs/heads/main \"$n\"",
        &root,
        &home,
    );
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &home).unwrap();
    let started = Instant::now();
    let opened = open(&supervisor, &handle, &root);
    assert!(opened["head"]["oid"].as_str().unwrap().len() == 40);
    let log = ok(&req(&supervisor, &handle, custom("log"), serde_json::json!({})).unwrap());
    eprintln!("open + log of the wide commit in {:?}", started.elapsed());
    let commits = log["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 2, "{log}");
    assert_eq!(commits[0]["subject"], "wide identity");
    assert!(
        commits[0]["author"].as_str().unwrap().len() <= 512,
        "author kept: {} bytes",
        commits[0]["author"].as_str().unwrap().len()
    );
    assert!(
        commits[0]["email"].as_str().unwrap().len() <= 512,
        "email kept: {} bytes",
        commits[0]["email"].as_str().unwrap().len()
    );
    let cloned = dir.path().join("clone");
    let out = std::process::Command::new("git")
        .args([
            "clone",
            "-q",
            root.to_str().unwrap(),
            cloned.to_str().unwrap(),
        ])
        .env_clear()
        .envs(git_env(&home))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (supervisor, handle) = opens(&dir, &cloned, true);
    let log = ok(&req(&supervisor, &handle, custom("log"), serde_json::json!({})).unwrap());
    assert_eq!(
        log["commits"][0]["subject"], "wide identity",
        "survives a clone"
    );
    assert!(log["commits"][0]["author"].as_str().unwrap().len() <= 512);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn h3_500_branches_list() {
    let dir = repo("h3-branches");
    let root = dir.path().join("repo");
    let mut input = String::new();
    for i in 0..500 {
        input.push_str(&format!("create refs/heads/b{i:03} HEAD\n"));
    }
    std::fs::write(dir.path().join("refs"), &input).unwrap();
    let out = std::process::Command::new("git")
        .args(["update-ref", "--stdin"])
        .current_dir(&root)
        .env_clear()
        .envs(git_env(&dir.path().join("home")))
        .stdin(std::process::Stdio::from(
            std::fs::File::open(dir.path().join("refs")).unwrap(),
        ))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let started = Instant::now();
    let reply = req(
        &supervisor,
        &handle,
        custom("branches"),
        serde_json::json!({}),
    )
    .unwrap();
    eprintln!(
        "500 branches in {:?}, reply {:?} bytes",
        started.elapsed(),
        serde_json::to_string(&reply.reply).unwrap().len()
    );
    let branches = ok(&reply);
    let list = branches["branches"].as_array().unwrap();
    assert_eq!(list.len(), 501, "{} + main", list.len());
    assert_eq!(branches["total"], 501);
    assert!(
        list.iter()
            .any(|b| b["name"] == "b499" && b["isHead"] == false)
    );
    assert!(
        list.iter()
            .any(|b| b["name"] == "main" && b["isHead"] == true)
    );
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn h5_log_page_is_fresh_after_a_commit() {
    let dir = repo("h5-stale");
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let page = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 2}),
    )
    .unwrap());
    assert_eq!(page["commits"][0]["subject"], "first");
    commit_all(&root, "second");
    commit_all(&root, "third");
    let page = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 2}),
    )
    .unwrap());
    eprintln!("after two commits page 1: {page}");
    assert_eq!(
        page["commits"][0]["subject"], "third",
        "page 1 must be fresh"
    );
    assert_eq!(page["commits"][1]["subject"], "second");
    git(&root, &["checkout", "-q", "-b", "other", "HEAD~1"]);
    let page = ok(&req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 2}),
    )
    .unwrap());
    assert_eq!(page["commits"][0]["subject"], "second", "after a checkout");
    assert_eq!(page["commits"][0]["refs"], serde_json::json!(["other"]));
    supervisor.close(&handle).unwrap();
}

fn many_files(root: &Path, n: usize) {
    for i in 0..n {
        std::fs::write(root.join(format!("u{i:05}.txt")), "x\n").unwrap();
    }
}

fn git_runs(supervisor: &Supervisor, handle: &scode_service::supervisor::ServiceHandle) -> u64 {
    ok(&req(
        supervisor,
        handle,
        scode_service::ipc::Op::Status,
        serde_json::json!({}),
    )
    .unwrap())["gitRuns"]
        .as_u64()
        .unwrap()
}

#[test]
fn imp3_status_pages_share_one_snapshot() {
    let dir = repo("imp3-status");
    let root = dir.path().join("repo");
    many_files(&root, 3_000);
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let before = git_runs(&supervisor, &handle);
    let mut pages = 0;
    let all = {
        let mut out = Vec::new();
        let mut cursor = 0u64;
        loop {
            pages += 1;
            let page = ok(&req(
                &supervisor,
                &handle,
                custom("status"),
                serde_json::json!({"limit": 100, "cursor": cursor}),
            )
            .unwrap());
            out.extend(
                page["untracked"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c["path"].as_str().unwrap().to_owned()),
            );
            match page["next"].as_u64() {
                Some(next) => cursor = next,
                None => break out,
            }
        }
    };
    let after = git_runs(&supervisor, &handle);
    eprintln!("{pages} status pages: git runs {before} → {after}");
    assert_eq!(all.len(), 3_000);
    assert_eq!(
        after - before,
        1,
        "one git status per snapshot, not one per page"
    );
    std::fs::write(root.join("u00000.txt"), "y\n").unwrap();
    std::fs::write(root.join("new.txt"), "y\n").unwrap();
    let fresh = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(fresh["counts"]["untracked"], 3_001, "cursor 0 refreshes");
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_path_is_literal_not_a_pattern() {
    let dir = repo("low-literal");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("p")).unwrap();
    for name in ["p/[id].tsx", "p/i.tsx", "p/ix.tsx", "p/a*.txt", "p/abc.txt"] {
        std::fs::write(root.join(name), "one\n").unwrap();
    }
    commit_all(&root, "files");
    for name in ["p/[id].tsx", "p/i.tsx", "p/ix.tsx", "p/a*.txt", "p/abc.txt"] {
        std::fs::write(root.join(name), "two\n").unwrap();
    }
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    for path in ["p/[id].tsx", "p/a*.txt", "p/i.tsx"] {
        let diff = ok(&req(
            &supervisor,
            &handle,
            custom("diff"),
            serde_json::json!({"path": path}),
        )
        .unwrap());
        assert_eq!(
            paths_of(diff["files"].as_array().unwrap()),
            vec![path.to_owned()],
            "diff {path}"
        );
        let text = req(
            &supervisor,
            &handle,
            custom("diff_text"),
            serde_json::json!({"path": path}),
        )
        .unwrap();
        let patch = ok(&text)["patch"].as_str().unwrap().to_owned();
        assert_eq!(
            patch.matches("diff --git").count(),
            1,
            "diff_text {path}: {patch}"
        );
        assert!(
            patch.contains(&format!("b/{path}\n")),
            "diff_text {path}: {patch}"
        );
    }
    let staged = ok(&req(
        &supervisor,
        &handle,
        custom("diff"),
        serde_json::json!({"path": "p/[id].tsx", "staged": true}),
    )
    .unwrap());
    assert_eq!(staged["total"], 0);
    supervisor.close(&handle).unwrap();
}

fn paths_of(files: &[serde_json::Value]) -> Vec<String> {
    files
        .iter()
        .map(|f| f["path"].as_str().unwrap_or("").to_owned())
        .collect()
}

#[test]
fn low_staged_diff_text_uses_the_index_blob_size() {
    let dir = repo("low-staged-size");
    let root = dir.path().join("repo");
    let big: String = (0..1_700_000).map(|i| format!("line {i}\n")).collect();
    assert!(big.len() > 16 << 20);
    std::fs::write(root.join("big.txt"), &big).unwrap();
    git(&root, &["add", "big.txt"]);
    std::fs::write(root.join("big.txt"), "small\n").unwrap();
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let before = git_runs(&supervisor, &handle);
    let started = Instant::now();
    let reply = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "big.txt", "staged": true}),
    )
    .unwrap();
    let elapsed = started.elapsed();
    let result = ok(&reply);
    eprintln!("staged diff_text of a 20 MiB index blob: {result} in {elapsed:?}");
    assert_eq!(result["binary"], true, "the index blob is above BIG_FILE");
    assert_eq!(result["len"], 0);
    assert!(reply.pixels.is_empty());
    assert_eq!(result["sizeBytes"], big.len() as u64);
    assert_eq!(
        git_runs(&supervisor, &handle) - before,
        1,
        "one git cat-file, no diff"
    );
    let worktree = req(
        &supervisor,
        &handle,
        custom("diff_text"),
        serde_json::json!({"path": "big.txt"}),
    )
    .unwrap();
    let result = ok(&worktree);
    assert_eq!(
        result["binary"], false,
        "the worktree file is small: {result}"
    );
    assert_eq!(result["sizeBytes"], 6);
    assert!(
        result["patch"].as_str().unwrap().contains("-line 0\n"),
        "{result}"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_linked_worktree_sees_common_dir_ref_changes() {
    let dir = repo("low-worktree");
    let root = dir.path().join("repo");
    let home = dir.path().join("home");
    let linked = dir.path().join("linked");
    let out = std::process::Command::new("git")
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "topic",
            linked.to_str().unwrap(),
            "main",
        ])
        .current_dir(&root)
        .env_clear()
        .envs(git_env(&home))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &linked, &home).unwrap();
    let opened = open(&supervisor, &handle, &linked);
    assert_ne!(opened["gitDir"], opened["commonDir"], "{opened}");
    std::thread::sleep(Duration::from_millis(400));
    let cursor = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 0}),
    )
    .unwrap())["cursor"]
        .as_u64()
        .unwrap();
    git(&root, &["branch", "extra"]);
    git(&root, &["update-ref", "refs/remotes/origin/main", "main"]);
    let result = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 5_000, "cursor": cursor}),
    )
    .unwrap());
    eprintln!("linked worktree events after branches moved in the common dir: {result}");
    let kinds: Vec<&str> = result["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert!(
        kinds.contains(&"refs"),
        "refs under the common dir: {kinds:?}"
    );
    let status = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(status["branch"], "topic");
    supervisor.close(&handle).unwrap();
}

#[test]
fn h3_parse_log_cuts_author_email_and_parents() {
    use scode_git::parse::parse_log;
    let wide = "A".repeat(70_000);
    let parents: Vec<String> = (0..1_000).map(|i| format!("{i:040x}")).collect();
    let out = format!("a\0{}\0{wide}\0{wide}\0t\0subject\0\0", parents.join(" "));
    let commits = parse_log(&out);
    assert_eq!(commits.len(), 1);
    assert!(
        commits[0].author.len() <= 512,
        "author {} bytes",
        commits[0].author.len()
    );
    assert!(
        commits[0].email.len() <= 512,
        "email {} bytes",
        commits[0].email.len()
    );
    assert!(
        commits[0].parents.len() <= 128,
        "parents {}",
        commits[0].parents.len()
    );
    assert!(serde_json::to_string(&commits[0]).unwrap().len() < 8192);
    let normal = parse_log("a\0p1 p2\0Ada\0a@x\x00100\0first\0\0");
    assert_eq!(normal[0].author, "Ada");
    assert_eq!(normal[0].parents, vec!["p1", "p2"]);
}
