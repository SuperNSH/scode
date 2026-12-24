//! Lifecycle of the real binary: zero CPU / zero voluntary context switches while a panel is
//! open with no turn, zero agent processes at idle, PSS slope over 20 open → prompt → close
//! cycles, and exit 0 within 250 ms of socket EOF (after killing the agent). A panel open
//! with no turn has three threads: the service loop, the loop's worker (blocked on its
//! channel) and the parked turn worker.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ScodeResult;
use scode_service::supervisor::{ServiceState, Supervisor};
use serde_json::json;

struct Agents {
    tag: Tag,
    name: &'static str,
}

impl Drop for Agents {
    fn drop(&mut self) {
        let survived = wait_until(Duration::from_secs(3), || self.tag.alive().is_empty());
        let left = kill_survivors(&self.tag);
        if std::thread::panicking() || survived {
            return;
        }
        panic!("{}: mock agents were still alive: {:?}", self.name, left);
    }
}

fn agents(dir: &tempfile::TempDir, name: &'static str) -> Agents {
    Agents {
        tag: tag(dir),
        name,
    }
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

fn idle_for(idle: Duration) {
    let dir = scratch("idle");
    let _guard = agents(&dir, "idle");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &[]);
    std::thread::sleep(Duration::from_millis(300));
    let (ticks0, voluntary0) = cpu_ticks_and_voluntary(handle.pid());
    let threads = threads_of(handle.pid());
    assert!(mock_agents_alive(&dir).is_empty(), "0 agents while idle");
    std::thread::sleep(idle);
    let (ticks1, voluntary1) = cpu_ticks_and_voluntary(handle.pid());
    assert_eq!(ticks1 - ticks0, 0, "CPU ticks while idle-open");
    assert_eq!(
        voluntary1 - voluntary0,
        0,
        "voluntary context switches while idle-open"
    );
    assert_eq!(
        threads_of(handle.pid()),
        threads,
        "no thread churn while idle"
    );
    assert_eq!(
        threads, 3,
        "main loop + the loop's worker + one parked turn worker"
    );
    assert!(mock_agents_alive(&dir).is_empty());
    assert_eq!(status(&supervisor, &handle)["agentsAlive"], json!(0));
    let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &[], "still alive");
    assert_eq!(
        reply["status"], "done",
        "the panel still works after idling"
    );
}

#[test]
fn idle_open_5_s_has_zero_cpu_zero_voluntary_switches_and_zero_agents() {
    idle_for(Duration::from_secs(5));
}

#[test]
#[ignore = "60 s variant of idle_open_5_s_has_zero_cpu_zero_voluntary_switches_and_zero_agents"]
fn idle_open_60_s_has_zero_cpu_zero_voluntary_switches_and_zero_agents() {
    idle_for(Duration::from_secs(60));
}

#[test]
fn twenty_open_prompt_close_cycles_have_pss_slope_under_64_kib() {
    let dir = scratch("cycles");
    let _guard = agents(&dir, "cycles");
    let supervisor = Supervisor::new(config(&dir));
    let mut service_pss = Vec::new();
    let mut host_pss = Vec::new();
    let mut threads = Vec::new();
    for cycle in 0..20 {
        let handle = spawn(&supervisor).unwrap();
        let (reply, _) = prompt_settled(&supervisor, &handle, &dir, &[], &format!("cycle {cycle}"));
        assert_eq!(reply["status"], "done");
        assert_no_agents(&dir, "cycle");
        service_pss.push(pss_kib(handle.pid()));
        threads.push(threads_of(handle.pid()));
        close(&supervisor, &handle);
        assert!(mock_agents_alive(&dir).is_empty());
        supervisor.close(&handle).unwrap();
        assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
        assert!(!proc_exists(handle.pid()));
        host_pss.push(host_pss_kib());
    }
    eprintln!("service PSS (KiB) before close, per cycle: {service_pss:?}");
    eprintln!("host PSS (KiB) after reap, per cycle:     {host_pss:?}");
    eprintln!("service threads per cycle:                {threads:?}");
    let service_slope = slope(&service_pss);
    let host_slope = slope(&host_pss);
    eprintln!("service slope {service_slope:.1} KiB/cycle, host slope {host_slope:.1} KiB/cycle");
    assert!(
        service_slope <= 64.0,
        "service PSS slope {service_slope:.1} KiB/cycle"
    );
    assert!(
        host_slope <= 64.0,
        "host PSS slope {host_slope:.1} KiB/cycle"
    );
    assert!(
        threads.iter().all(|t| *t == 3),
        "3 threads after every turn (stderr drainer exited): {threads:?}"
    );
}

#[test]
fn eof_exits_0_within_250_ms_with_a_parked_panel() {
    let dir = scratch("eof");
    let _guard = agents(&dir, "eof");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &[]);
    std::thread::sleep(Duration::from_millis(200));
    let started = Instant::now();
    supervisor.close(&handle).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(250),
        "EOF → exit took {elapsed:?}"
    );
    assert!(
        matches!(handle.state(), ServiceState::Closed),
        "{:?}",
        handle.state()
    );
    assert!(!proc_exists(handle.pid()));
    assert!(mock_agents_alive(&dir).is_empty());
}

#[test]
fn eof_during_a_turn_exits_0_and_kills_the_agent() {
    let dir = scratch("eof-turn");
    let _guard = agents(&dir, "eof-turn");
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let handle = spawn(&supervisor).unwrap();
    open(&supervisor, &handle, &dir, &["--slow", "8000"]);
    let started = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "slow" }),
    )
    .unwrap());
    assert_eq!(started["status"], "running", "{started}");
    let waiter = {
        let supervisor = std::sync::Arc::clone(&supervisor);
        let handle = handle.clone();
        std::thread::spawn(move || -> ScodeResult<scode_service::ipc::Delivered> {
            loop {
                match req(
                    &supervisor,
                    &handle,
                    custom("events"),
                    json!({ "cursor": 0 }),
                ) {
                    Ok(_) => std::thread::sleep(Duration::from_millis(20)),
                    Err(error) => return Err(error),
                }
            }
        })
    };
    assert!(
        wait_until(Duration::from_secs(2), || mock_pid(&dir)
            .is_some_and(proc_exists)),
        "the slow agent is running"
    );
    let started = Instant::now();
    supervisor.close(&handle).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "close with a live agent took {elapsed:?}"
    );
    assert!(
        matches!(handle.state(), ServiceState::Closed),
        "exit 0, not quarantined: {:?}",
        handle.state()
    );
    assert!(
        waiter.join().unwrap().is_err(),
        "the streaming host got an error, not a reply"
    );
    assert!(
        mock_agents_alive(&dir).is_empty(),
        "EOF killed the agent: {:?}",
        mock_agents_alive(&dir)
    );
}

#[test]
fn sandbox_flag_is_rejected_with_exit_2() {
    let dir = scratch("sandbox-flag");
    let supervisor = Supervisor::new(config(&dir));
    let launch = scode_service::supervisor::Launch::new(
        doc_fd(),
        vec![std::ffi::OsString::from("--sandbox")],
    );
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || handle.reaped()),
        "still running: {:?}",
        handle.state()
    );
    assert!(
        matches!(handle.state(), ServiceState::Quarantined { .. }),
        "{:?}",
        handle.state()
    );
    assert!(
        req(
            &supervisor,
            &handle,
            scode_service::ipc::Op::Status,
            json!({})
        )
        .is_err()
    );
    assert_no_agents(&dir, "no agent was ever spawned");
}
