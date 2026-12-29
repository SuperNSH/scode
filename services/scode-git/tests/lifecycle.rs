//! Lifecycle of the real binary: memory slope over 20 open → status → log → close cycles,
//! zero CPU and zero wakeups while idle-open (3 threads: main, worker, notify backend; no
//! `git` child), exit 0 within 250 ms of socket EOF, and no `scode-git` / `git` process left
//! after close. The tests run one at a time: they count processes and threads.

mod common;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::*;
use scode_service::ipc::{Channel, Frame, Limits, Op, Reply, Request};
use scode_service::supervisor::Supervisor;

static SERIAL: Mutex<()> = Mutex::new(());

/// The service's command line is the scratch symlink `…/scode-git-<tag>-<random>/services/scode-git`.
/// `why:` the literal `pgrep -f scode-git` of the brief also matches the agent that runs these
/// tests (its prompt names the path), so the pattern is anchored on the scratch layout.
const SERVICE_PATTERN: &str = r"scode-git-[a-z0-9]+-[A-Za-z0-9]{6}/services/scode-git";
/// The `git` children of the service: the runner's fixed first arguments.
const GIT_PATTERN: &str = "git --no-optional-locks -C";

fn fixture() -> tempfile::TempDir {
    let dir = repo("lifecycle");
    let root = dir.path().join("repo");
    for i in 1..40 {
        std::fs::write(root.join("readme.md"), format!("# hi\n\ncommit {i}\n")).unwrap();
        commit_all(&root, &format!("commit {i}"));
    }
    std::fs::write(root.join("notes.txt"), "untracked\n").unwrap();
    dir
}

fn host_pss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/smaps_rollup")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// Least-squares slope of `values` against their index, in KiB per cycle.
fn slope(values: &[u64]) -> f64 {
    let n = values.len() as f64;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = values.iter().map(|v| *v as f64).sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for (x, y) in values.iter().enumerate() {
        let dx = x as f64 - mean_x;
        num += dx * (*y as f64 - mean_y);
        den += dx * dx;
    }
    num / den
}

#[test]
fn twenty_cycles_pss_slope_under_64_kib_per_cycle() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fixture();
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let mut service_pss = Vec::new();
    let mut host_pss = Vec::new();
    for cycle in 0..20 {
        let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
        let opened = open(&supervisor, &handle, &root);
        assert_eq!(opened["branch"], "main");
        let status = ok(&req(
            &supervisor,
            &handle,
            custom("status"),
            serde_json::json!({}),
        )
        .unwrap());
        assert_eq!(status["counts"]["untracked"], 1, "cycle {cycle}");
        let log = ok(&req(
            &supervisor,
            &handle,
            custom("log"),
            serde_json::json!({"limit": 50}),
        )
        .unwrap());
        assert_eq!(log["commits"].as_array().unwrap().len(), 40);
        let diff = ok(&req(&supervisor, &handle, custom("diff"), serde_json::json!({})).unwrap());
        assert_eq!(diff["total"], 0);
        service_pss.push(pss_kib(handle.pid()));
        supervisor.close(&handle).unwrap();
        assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
        assert!(!proc_exists(handle.pid()));
        host_pss.push(host_pss_kib());
    }
    eprintln!("service PSS (KiB) before close, per cycle: {service_pss:?}");
    eprintln!("host PSS (KiB) after reap, per cycle:     {host_pss:?}");
    let service_slope = slope(&service_pss);
    let host_slope = slope(&host_pss);
    eprintln!("slope: service {service_slope:.1} KiB/cycle, host {host_slope:.1} KiB/cycle");
    assert!(service_slope.abs() <= 64.0, "service slope {service_slope}");
    assert!(host_slope <= 64.0, "host slope {host_slope}");
    assert!(wait_until(Duration::from_secs(2), || supervisor
        .stats()
        .threads_alive
        == 0));
    assert_eq!(supervisor.stats().active, 0);
}

#[test]
fn idle_open_5s_burns_no_cpu_and_has_three_threads() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    idle_for(Duration::from_secs(5));
}

#[test]
#[ignore = "60 s variant of idle_open_5s_burns_no_cpu_and_has_three_threads"]
fn idle_open_60s_burns_no_cpu_and_has_three_threads() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    idle_for(Duration::from_secs(60));
}

fn idle_for(window: Duration) {
    let dir = fixture();
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    let _ = req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap();
    let _ = req(
        &supervisor,
        &handle,
        custom("log"),
        serde_json::json!({"limit": 20}),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let threads = threads_of(handle.pid());
    assert_eq!(threads, 3, "main + worker + notify backend");
    assert!(
        children_of(handle.pid()).is_empty(),
        "no git child while idle"
    );
    let before = cpu_ticks_and_voluntary(handle.pid());
    let before_threads = threads_of(handle.pid());
    std::thread::sleep(window);
    let after = cpu_ticks_and_voluntary(handle.pid());
    eprintln!(
        "idle {window:?}: ticks {} → {}, voluntary switches {} → {}, threads {} → {}",
        before.0,
        after.0,
        before.1,
        after.1,
        before_threads,
        threads_of(handle.pid())
    );
    assert_eq!(after.0, before.0, "cpu ticks");
    assert_eq!(after.1, before.1, "voluntary context switches");
    assert_eq!(threads_of(handle.pid()), 3);
    assert!(children_of(handle.pid()).is_empty());
    let still = ok(&req(
        &supervisor,
        &handle,
        custom("status"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(still["counts"]["untracked"], 1);
    supervisor.close(&handle).unwrap();
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
}

#[test]
fn eof_exits_0_within_250_ms() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fixture();
    let root = dir.path().join("repo");
    let (parent, child_end) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut child = std::process::Command::new(exe())
        .env_clear()
        .envs(git_env(&dir.path().join("home")))
        .stdin(std::process::Stdio::from(open_dir(&root)))
        .stdout(std::process::Stdio::from(std::os::fd::OwnedFd::from(
            child_end,
        )))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut host = Channel::new(parent, Limits::default());
    let request = Request::new(
        1,
        0,
        Op::Open,
        serde_json::json!({"root": root.to_string_lossy(), "trusted": true}),
    );
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
    let reply = host.recv_reply().unwrap().expect("reply");
    assert!(matches!(
        Reply::from_header(&reply.frame.header).unwrap(),
        Reply::Ok(_)
    ));
    let request = Request::new(2, 0, custom("status"), serde_json::json!({}));
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
    let reply = host.recv_reply().unwrap().expect("reply");
    assert!(matches!(
        Reply::from_header(&reply.frame.header).unwrap(),
        Reply::Ok(_)
    ));
    let started = Instant::now();
    host.shutdown_write().unwrap();
    let status = child.wait().unwrap();
    let elapsed = started.elapsed();
    eprintln!("eof → exit {:?} in {elapsed:?}", status.code());
    assert_eq!(status.code(), Some(0));
    assert!(
        elapsed < Duration::from_millis(250),
        "exit took {elapsed:?}"
    );
}

#[test]
fn after_close_no_scode_git_or_git_process_is_left() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fixture();
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let mut handles = Vec::new();
    for i in 0..3 {
        let root = if i == 0 {
            root.clone()
        } else {
            dir.path().join(format!("repo{i}"))
        };
        if i > 0 {
            std::fs::create_dir_all(&root).unwrap();
            init(&root, false);
            std::fs::write(root.join("a"), "a\n").unwrap();
            commit_all(&root, "a");
        }
        let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
        open(&supervisor, &handle, &root);
        let _ = req(
            &supervisor,
            &handle,
            custom("status"),
            serde_json::json!({}),
        )
        .unwrap();
        handles.push(handle);
    }
    assert_eq!(handles.len(), 3);
    assert!(!pgrep(SERVICE_PATTERN).is_empty(), "three services alive");
    for handle in &handles {
        supervisor.close(handle).unwrap();
        assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    }
    assert!(
        wait_until(Duration::from_secs(2), || pgrep(SERVICE_PATTERN).is_empty()),
        "{:?}",
        pgrep(SERVICE_PATTERN)
    );
    let left = pgrep(GIT_PATTERN);
    assert!(left.is_empty(), "git children left: {left:?}");
}

#[test]
fn sandbox_flag_is_rejected_with_exit_2() {
    let dir = repo("sandbox-flag");
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let launch = scode_service::supervisor::Launch::new(
        open_dir(&root),
        vec![std::ffi::OsString::from("--sandbox")],
    );
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || handle.reaped()),
        "still running"
    );
    assert!(
        matches!(
            handle.state(),
            scode_service::supervisor::ServiceState::Quarantined { .. }
        ),
        "{:?}",
        handle.state()
    );
    assert!(req(&supervisor, &handle, Op::Status, serde_json::json!({})).is_err());
    assert!(pgrep(GIT_PATTERN).is_empty());
}
