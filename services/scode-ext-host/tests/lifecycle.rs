//! Lifecycle of the real binary: cold start, RPC p95 over the socket, zero CPU / zero
//! voluntary switches while idle, self-exit after the last deactivation, EOF exit, and the
//! host-side PSS slope over 20 spawn → install → activate → call → deactivate cycles.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_service::ipc::{Op, Reply, Request};
use scode_service::supervisor::{ServiceState, Supervisor};

fn host_pss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/smaps_rollup")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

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
fn cold_start_under_150_ms() {
    let dir = scratch("cold");
    let supervisor = Supervisor::new(config(&dir));
    let fd = packages_fd(&[scx(WELL_BEHAVED, &[])]);
    let started = Instant::now();
    let handle = spawn(&supervisor, fd, true).unwrap();
    let first = req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap();
    let cold = started.elapsed();
    assert!(matches!(first.reply, Reply::Ok(_)));
    eprintln!(
        "measured: cold start (spawn → first reply to status) {cold:?} ({})",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    let budget = if cfg!(debug_assertions) {
        Duration::from_secs(2)
    } else {
        Duration::from_millis(150)
    };
    assert!(cold < budget, "{cold:?}");
    let pss = pss_kib(handle.pid());
    eprintln!("measured: service PSS at first reply {pss} KiB");
    supervisor.close(&handle).unwrap();
}

#[test]
fn rpc_p95_under_2_ms_over_the_socket() {
    let dir = scratch("rpc");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), true).unwrap();
    ok(&install(&supervisor, &handle, "w").unwrap());
    ok(&activate(&supervisor, &handle, "w").unwrap());
    let payload = r#"{"uri":"file:///home/me/proj/src/main.rs","text":"fn main() {}\n"}"#;
    assert_eq!(payload.len(), 66);
    for _ in 0..50 {
        ok(&call(
            &supervisor,
            &handle,
            "w",
            "echo",
            serde_json::json!(payload),
        )
        .unwrap());
    }
    let mut samples = Vec::with_capacity(200);
    for _ in 0..200 {
        let started = Instant::now();
        let reply = ok(&call(
            &supervisor,
            &handle,
            "w",
            "echo",
            serde_json::json!(payload),
        )
        .unwrap());
        assert_eq!(reply["result"], payload);
        samples.push(started.elapsed());
    }
    samples.sort();
    let p50 = samples[99];
    let p95 = samples[189];
    eprintln!(
        "measured: RPC p50 {p50:?}, p95 {p95:?} (200 calls, 66 B payload, over the socket, {})",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    assert!(p95 <= Duration::from_millis(2), "p95 {p95:?}");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["calls"], 250);
    assert_eq!(
        status["epochTicks"], 0,
        "calls shorter than one ticker period never wake the ticker"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn idle_5s_with_one_inactive_extension_costs_nothing() {
    idle_for(Duration::from_secs(5));
}

#[test]
#[ignore = "60 s variant of idle_5s_with_one_inactive_extension_costs_nothing"]
fn idle_60s_with_one_inactive_extension_costs_nothing() {
    idle_for(Duration::from_secs(60));
}

fn idle_for(window: Duration) {
    let dir = scratch("idle");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), true).unwrap();
    ok(&install(&supervisor, &handle, "w").unwrap());
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["active"], 0);
    assert_eq!(status["idleExitArmed"], false);
    let ticks_before = status["epochTicks"].as_u64().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let threads = threads_of(handle.pid());
    assert_eq!(threads, 3, "main + worker + ticker");
    let before = cpu_ticks_and_voluntary(handle.pid());
    std::thread::sleep(window);
    let after = cpu_ticks_and_voluntary(handle.pid());
    eprintln!(
        "measured: idle {window:?}: cpu ticks {} → {}, voluntary switches {} → {}",
        before.0, after.0, before.1, after.1
    );
    assert_eq!(after.0, before.0, "cpu ticks");
    assert_eq!(after.1, before.1, "voluntary context switches");
    assert_eq!(threads_of(handle.pid()), 3);
    let still = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(
        still["epochTicks"].as_u64().unwrap(),
        ticks_before,
        "no epoch bump while idle"
    );
    assert_eq!(still["installed"], 1);
    supervisor.close(&handle).unwrap();
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
}

#[test]
fn exits_0_within_3s_after_the_last_deactivate_and_an_activate_cancels() {
    let dir = scratch("selfexit");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), true).unwrap();
    ok(&install(&supervisor, &handle, "w").unwrap());
    ok(&activate(&supervisor, &handle, "w").unwrap());
    ok(&deactivate(&supervisor, &handle, "w").unwrap());
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["idleExitArmed"], true);
    ok(&activate(&supervisor, &handle, "w").unwrap());
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(
        status["idleExitArmed"], false,
        "a new activate cancels the countdown"
    );
    assert!(!handle.reaped());
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        proc_exists(handle.pid()),
        "still alive after the cancelled countdown"
    );
    ok(&deactivate(&supervisor, &handle, "w").unwrap());
    let started = Instant::now();
    assert!(
        wait_until(Duration::from_secs(3), || handle.reaped()),
        "self-exit"
    );
    let elapsed = started.elapsed();
    eprintln!("measured: last deactivate → reaped in {elapsed:?}");
    assert!(!proc_exists(handle.pid()));
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );
    assert!(wait_until(Duration::from_secs(2), || supervisor
        .stats()
        .threads_alive
        == 0));
    assert_eq!(supervisor.stats().active, 0);
}

#[test]
fn close_of_the_last_active_extension_also_exits() {
    let dir = scratch("closeexit");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), true).unwrap();
    ok(&install(&supervisor, &handle, "w").unwrap());
    ok(&activate(&supervisor, &handle, "w").unwrap());
    ok(&req(
        &supervisor,
        &handle,
        custom("close"),
        serde_json::json!({"id": "w"}),
    )
    .unwrap());
    assert!(
        wait_until(Duration::from_secs(3), || handle.reaped()),
        "self-exit"
    );
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(supervisor.quarantined().is_empty());
}

#[test]
fn eof_exits_0_within_250_ms() {
    let mut raw = spawn_raw(
        &["--allow-unsigned", "--sandbox"],
        packages_fd(&[scx(WELL_BEHAVED, &[])]),
    );
    send(
        &raw.channel,
        &Request::new(1, 0, Op::Status, serde_json::json!({})),
    );
    assert!(matches!(recv(&mut raw.channel), Reply::Ok(_)));
    let started = Instant::now();
    raw.channel.shutdown_write().unwrap();
    let status = raw.child.wait().unwrap();
    let elapsed = started.elapsed();
    eprintln!("measured: eof → exit {:?} in {elapsed:?}", status.code());
    assert_eq!(status.code(), Some(0));
    assert!(
        elapsed < Duration::from_millis(250),
        "exit took {elapsed:?}"
    );
}

#[test]
fn twenty_cycles_host_pss_slope_under_64_kib_per_cycle() {
    let dir = scratch("cycles");
    let supervisor = Supervisor::new(config(&dir));
    let mut host_pss = Vec::new();
    let mut service_pss = Vec::new();
    for cycle in 0..20 {
        let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), true).unwrap();
        ok(&install(&supervisor, &handle, "w").unwrap());
        ok(&activate(&supervisor, &handle, "w").unwrap());
        ok(&call(&supervisor, &handle, "w", "echo", serde_json::json!("x")).unwrap());
        service_pss.push(pss_kib(handle.pid()));
        ok(&deactivate(&supervisor, &handle, "w").unwrap());
        assert!(
            wait_until(Duration::from_secs(3), || handle.reaped()),
            "cycle {cycle}"
        );
        assert!(!proc_exists(handle.pid()));
        host_pss.push(host_pss_kib());
    }
    eprintln!("service PSS (KiB) after install+activate+call, per cycle: {service_pss:?}");
    eprintln!("host PSS (KiB) after reap, per cycle:                 {host_pss:?}");
    let host_slope = slope(&host_pss);
    eprintln!("measured: host PSS slope {host_slope:.1} KiB/cycle");
    assert!(host_slope <= 64.0, "host slope {host_slope}");
    assert!(wait_until(Duration::from_secs(2), || supervisor
        .stats()
        .threads_alive
        == 0));
    assert_eq!(supervisor.stats().active, 0);
    assert!(supervisor.quarantined().is_empty());
}
