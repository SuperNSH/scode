mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use scode_service::supervisor::Supervisor;
use serde_json::json;

fn slope_kib_per_cycle(samples: &[u64]) -> f64 {
    let n = samples.len() as f64;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = samples.iter().map(|s| *s as f64).sum::<f64>() / n;
    samples
        .iter()
        .enumerate()
        .map(|(i, s)| (i as f64 - mean_x) * (*s as f64 - mean_y))
        .sum::<f64>()
        / (0..samples.len())
            .map(|i| (i as f64 - mean_x).powi(2))
            .sum::<f64>()
}

fn cycle(supervisor: &Supervisor, path: &std::path::Path) -> u64 {
    let handle = spawn(supervisor, open_doc(path)).expect("spawn");
    let opened = request(supervisor, &handle, "open", json!({}));
    assert_eq!(ok(&opened).result["width"], 6000);
    let decoded = request(supervisor, &handle, "decode", json!({"maxEdge": 512}));
    assert_eq!(check_pixel_contract(&decoded), (512, 341));
    let tile = request(supervisor, &handle, "tile", json!({"x": 2744, "y": 1744}));
    assert_eq!(check_pixel_contract(&tile), (512, 512));
    assert!(near(pixel(&tile, 256, 256, 512), [245, 245, 245, 255], 25));
    let pss = pss_kib(handle.pid());
    assert_eq!(threads_of(handle.pid()), 1);
    supervisor.close(&handle).unwrap();
    assert!(handle.reaped());
    pss
}

#[test]
fn twenty_cycles_have_no_pss_slope() {
    let dir = scratch("cycles");
    let supervisor = Supervisor::new(config(&dir));
    let (path, _doc) = fixture(&dir, "24mp.jpg", &jpeg_24mp());
    let warm = cycle(&supervisor, &path);
    let warm_pss = host_pss_kib();
    for _ in 0..3 {
        cycle(&supervisor, &path);
    }
    let mut service = Vec::new();
    let mut host = Vec::new();
    for _ in 0..20 {
        service.push(cycle(&supervisor, &path));
        host.push(host_pss_kib());
    }
    eprintln!(
        "service PSS KiB (24 MP open, before close): first {warm}, min {}, max {}",
        service.iter().min().unwrap(),
        service.iter().max().unwrap()
    );
    eprintln!(
        "host PSS KiB after reap: after the first cycle {warm_pss}, after 4 more {}, last {}",
        host[0], host[19]
    );
    eprintln!(
        "slopes KiB/cycle: service {:.1}, host {:.1}",
        slope_kib_per_cycle(&service),
        slope_kib_per_cycle(&host)
    );
    assert!(slope_kib_per_cycle(&service).abs() <= 64.0);
    if std::env::var_os("MALLOC_ARENA_MAX").is_some() {
        assert!(slope_kib_per_cycle(&host).abs() <= 64.0);
    } else {
        eprintln!(
            "host slope not asserted: glibc gives every supervisor reader thread its own arena, so host PSS grows with arenas touched, not with live bytes (run with MALLOC_ARENA_MAX=1 to assert)"
        );
    }
    let worst = service.iter().copied().max().unwrap();
    assert!(
        worst <= 100 * 1024,
        "service PSS {worst} KiB against the 100 MiB budget"
    );
}

fn idle_window(window: Duration) {
    let dir = scratch("idle");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(&supervisor, &dir, "24mp.jpg", &jpeg_24mp());
    request(&supervisor, &handle, "open", json!({}));
    request(&supervisor, &handle, "decode", json!({"maxEdge": 512}));
    request(&supervisor, &handle, "tile", json!({"x": 0, "y": 0}));
    assert_eq!(threads_of(handle.pid()), 1);
    let before = counters(handle.pid());
    std::thread::sleep(window);
    let after = counters(handle.pid());
    eprintln!(
        "idle {:?}: ticks {} -> {}, voluntary switches {} -> {}",
        window,
        before.utime + before.stime,
        after.utime + after.stime,
        before.voluntary,
        after.voluntary
    );
    assert_eq!(after.utime, before.utime);
    assert_eq!(after.stime, before.stime);
    assert_eq!(after.voluntary, before.voluntary);
    supervisor.close(&handle).unwrap();
}

/// A complete policy: an empty JSON object is malformed (every field is required) and exits 2.
const EMPTY_POLICY: &str =
    r#"{"font_dirs":[],"allow_memfd":true,"deny_network":true,"deny_exec":true,"deny_fork":true}"#;

#[test]
fn idle_open_burns_no_cpu_and_makes_no_voluntary_switches() {
    idle_window(Duration::from_secs(5));
}

#[test]
#[ignore = "60 s idle window; run with -- --ignored"]
fn idle_open_60s_burns_no_cpu_and_makes_no_voluntary_switches() {
    idle_window(Duration::from_secs(60));
}

fn eof_exit(sandboxed: bool) -> Duration {
    let dir = scratch("eof");
    let (_path, doc) = fixture(&dir, "small.png", &png_rgba(8, 8, [1, 2, 3, 255]));
    let (parent, child_end) = UnixStream::pair().unwrap();
    let mut command = Command::new(exe());
    if sandboxed {
        command.arg("--sandbox").arg(EMPTY_POLICY);
    } else {
        command.arg("--no-sandbox");
    }
    let mut child = command
        .stdin(Stdio::from(doc))
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(child_end)))
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    parent.shutdown(std::net::Shutdown::Write).unwrap();
    let started = Instant::now();
    let status = child.wait().unwrap();
    let elapsed = started.elapsed();
    assert!(status.success(), "exit {status:?} sandboxed={sandboxed}");
    elapsed
}

#[test]
fn eof_exits_zero_within_250ms() {
    let plain = eof_exit(false);
    let sandboxed = eof_exit(true);
    eprintln!("eof → exit: plain {plain:?}, sandboxed {sandboxed:?}");
    assert!(plain < Duration::from_millis(250), "{plain:?}");
    assert!(sandboxed < Duration::from_millis(250), "{sandboxed:?}");
}

#[test]
fn sandbox_flag_applies_the_default_policy_and_a_non_socket_stdout_exits_before_fd0() {
    let _dir = scratch("closed");
    let mut child = Command::new(exe())
        .arg("--sandbox")
        .arg("not-a-json-policy")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child.stderr.unwrap().read_to_string(&mut stderr).unwrap();
    assert_eq!(status.code(), Some(1), "{status:?} {stderr}");
    assert!(
        stderr.contains("Socket operation on non-socket"),
        "{stderr}"
    );
}

#[test]
fn without_a_sandbox_flag_or_with_a_malformed_policy_the_binary_exits_2() {
    let _dir = scratch("closed-gate");
    for argv in [vec![], vec!["--sandbox".to_owned(), "{not json".to_owned()]] {
        let mut child = Command::new(exe())
            .args(&argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child.stderr.unwrap().read_to_string(&mut stderr).unwrap();
        assert_eq!(status.code(), Some(2), "{argv:?} {status:?} {stderr}");
        assert!(
            stderr.contains("refusing to run unsandboxed") || stderr.contains("policy json"),
            "{argv:?} {stderr}"
        );
    }
}

#[test]
fn unsandboxed_status_reports_a_measured_thread_count() {
    let dir = scratch("threads");
    let (_path, doc) = fixture(&dir, "small.png", &png_rgba(8, 8, [1, 2, 3, 255]));
    let (mut parent, child_end) = UnixStream::pair().unwrap();
    let mut child = Command::new(exe())
        .arg("--no-sandbox")
        .stdin(Stdio::from(doc))
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(child_end)))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let request = br#"{"id":1,"gen":0,"op":"status","params":{}}"#;
    let mut frame = Vec::new();
    frame.extend_from_slice(&(request.len() as u32).to_le_bytes());
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame.extend_from_slice(request);
    parent.write_all(&frame).unwrap();
    // why: the service announces `started` before every reply; the status reply follows it.
    let status = loop {
        let mut prefix = [0u8; 8];
        parent.read_exact(&mut prefix).unwrap();
        let header_len = u32::from_le_bytes(prefix[..4].try_into().unwrap()) as usize;
        let payload_len = u32::from_le_bytes(prefix[4..].try_into().unwrap()) as usize;
        let mut header = vec![0u8; header_len];
        parent.read_exact(&mut header).unwrap();
        let mut payload = vec![0u8; payload_len];
        parent.read_exact(&mut payload).unwrap();
        let text = String::from_utf8(header).unwrap();
        if !text.contains("\"started\":true") {
            break text;
        }
    };
    assert!(status.contains("\"threads\":1"), "{status}");
    assert!(status.contains("\"threadsMeasured\":true"), "{status}");
    drop(parent);
    assert!(child.wait().unwrap().success());
}
