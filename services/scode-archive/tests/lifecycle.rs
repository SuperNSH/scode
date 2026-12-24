//! Lifecycle of the real binary: memory slope over 20 open → list → read → close cycles,
//! zero CPU while idle-open, one thread, and exit 0 within 250 ms of socket EOF.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_service::ipc::{Channel, Frame, Limits, Op, Reply, Request};
use scode_service::supervisor::Supervisor;

fn fixture() -> Vec<u8> {
    let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let mut entries: Vec<RawEntry> = (0..2000)
        .map(|i| RawEntry::stored(&format!("src/m{}/file{i}.txt", i % 50), b"small"))
        .collect();
    entries.push(RawEntry::deflated("big.bin", &payload));
    build(&entries, b"lifecycle")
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
    let dir = scratch("cycles");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = fixture();
    let mut service_pss = Vec::new();
    let mut host_pss = Vec::new();
    for cycle in 0..20 {
        let handle = spawn(&supervisor, doc(&dir, &format!("c{cycle}.zip"), &bytes)).unwrap();
        let opened = req(&supervisor, &handle, Op::Open, serde_json::json!({})).unwrap();
        assert_eq!(ok(&opened)["entries"], 2001);
        let page = req(
            &supervisor,
            &handle,
            Op::List,
            serde_json::json!({"path": "/src/m0", "limit": 500}),
        )
        .unwrap();
        assert_eq!(ok(&page)["len"], 40);
        let read = req(
            &supervisor,
            &handle,
            read(),
            serde_json::json!({"path": "/big.bin", "len": 64 * 1024}),
        )
        .unwrap();
        assert_eq!(read.pixels.len(), 64 * 1024);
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
fn idle_open_5s_burns_no_cpu_and_has_one_thread() {
    idle_for(Duration::from_secs(5));
}

#[test]
#[ignore = "60 s variant of idle_open_5s_burns_no_cpu_and_has_one_thread"]
fn idle_open_60s_burns_no_cpu_and_has_one_thread() {
    idle_for(Duration::from_secs(60));
}

fn idle_for(window: Duration) {
    let dir = scratch("idle");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = fixture();
    let handle = spawn(&supervisor, doc(&dir, "idle.zip", &bytes)).unwrap();
    req(&supervisor, &handle, Op::Open, serde_json::json!({})).unwrap();
    req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/big.bin", "len": 4096}),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let threads = threads_of(handle.pid());
    assert_eq!(threads, 1, "service threads");
    let before = cpu_ticks_and_voluntary(handle.pid());
    std::thread::sleep(window);
    let after = cpu_ticks_and_voluntary(handle.pid());
    eprintln!(
        "idle {window:?}: ticks {} → {}, voluntary switches {} → {}",
        before.0, after.0, before.1, after.1
    );
    assert_eq!(after.0, before.0, "cpu ticks");
    assert_eq!(after.1, before.1, "voluntary context switches");
    assert_eq!(threads_of(handle.pid()), 1);
    let still = req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap();
    assert_eq!(ok(&still)["entries"], 2001);
    supervisor.close(&handle).unwrap();
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
}

#[test]
fn eof_exits_0_within_250_ms() {
    let dir = scratch("eof");
    let bytes = fixture();
    let path = dir.path().join("eof.zip");
    std::fs::write(&path, &bytes).unwrap();
    let doc = open_doc(&path);
    let (parent, child_end) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut child = std::process::Command::new(exe())
        .arg("--sandbox")
        .env_clear()
        .stdin(std::process::Stdio::from(doc))
        .stdout(std::process::Stdio::from(std::os::fd::OwnedFd::from(
            child_end,
        )))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut host = Channel::new(parent, Limits::default());
    let request = Request::new(1, 0, Op::Open, serde_json::json!({}));
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
    let received = host.recv_reply().unwrap().expect("reply");
    let reply = Reply::from_header(&received.frame.header).unwrap();
    assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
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
fn sandbox_is_effective_before_byte_zero() {
    let dir = scratch("sandbox");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, doc(&dir, "x.zip", &fixture())).unwrap();
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(
        status["threads"],
        serde_json::Value::Null,
        "/proc is unreadable under Landlock"
    );
    assert_eq!(status["entries"], 0, "nothing parsed before open");
    let environ =
        std::fs::read_to_string(format!("/proc/{}/environ", handle.pid())).unwrap_or_default();
    assert!(!environ.contains("PATH="), "environment is cleared");
    supervisor.close(&handle).unwrap();
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
}
