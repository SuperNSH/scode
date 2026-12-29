//! Lifecycle and footprint: 20 open → render → close cycles (PSS slope), an idle-open document
//! (0 CPU ticks, 0 context switches, 2 threads), EOF exit after `close`, cancel of a heavy
//! render, and a `-- --ignored` 60 s idle check.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{ServiceHandle, Supervisor};

const CYCLES: usize = 20;

/// The tests measure this process's PSS: one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    predicate()
}

fn host_pss_kib() -> u64 {
    pss_kib(std::process::id() as i32).unwrap_or(0)
}

/// Least-squares slope of `ys` against their index, per cycle.
fn slope(ys: &[u64]) -> f64 {
    let n = ys.len() as f64;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = ys.iter().map(|y| *y as f64).sum::<f64>() / n;
    let num: f64 = ys
        .iter()
        .enumerate()
        .map(|(i, y)| (i as f64 - mean_x) * (*y as f64 - mean_y))
        .sum();
    let den: f64 = (0..ys.len()).map(|i| (i as f64 - mean_x).powi(2)).sum();
    num / den
}

fn one_cycle(scratch: &Scratch, supervisor: &Supervisor, cycle: usize) -> (u64, u64) {
    let path = scratch.write("doc.pdf", &make_pdf(30, 40));
    let handle = spawn_file(supervisor, &path, true).expect("spawn");
    let opened = request(supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    assert_eq!(ok(&opened)["pageCount"], 30);
    let whole = request(
        supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 1.0 }),
    )
    .expect("render");
    assert_eq!(whole.pixel_header().map(|h| h.w), Some(612));
    let tile = request(supervisor, &handle, Op::Render, serde_json::json!({ "page": 1, "scale": 3.0, "tile": { "x": 100, "y": 100, "w": 512, "h": 512 } })).expect("tile");
    assert_eq!(tile.pixel_header().map(|h| (h.w, h.h)), Some((512, 512)));
    let _ = request(
        supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 2 }),
    )
    .expect("text");
    std::thread::sleep(Duration::from_millis(20));
    let service_pss = pss_kib(handle.pid()).unwrap_or(0);
    let closed = request(supervisor, &handle, Op::Close, serde_json::json!({})).expect("close op");
    assert_eq!(ok(&closed)["closed"], true);
    let status = request(supervisor, &handle, Op::Status, serde_json::json!({}))
        .expect("status after close");
    assert_eq!(ok(&status)["pageCount"], serde_json::Value::Null);
    let started = Instant::now();
    supervisor.close(&handle).expect("close socket");
    let exit_ms = started.elapsed().as_millis();
    assert!(exit_ms < 250, "cycle {cycle}: exit took {exit_ms} ms");
    assert!(!proc_exists(handle.pid()));
    (service_pss, host_pss_kib())
}

#[test]
fn twenty_open_render_close_cycles_have_no_pss_slope() {
    let _serial = serial();
    let scratch = Scratch::new("lifecycle-cycles");
    let supervisor = scratch.supervisor();
    let mut service = Vec::new();
    let mut host = Vec::new();
    let mut warm = None;
    for cycle in 0..CYCLES + 1 {
        let (s, h) = one_cycle(&scratch, &supervisor, cycle);
        if cycle == 0 {
            warm = Some((s, h));
            continue;
        }
        service.push(s);
        host.push(h);
    }
    eprintln!(
        "PSS cycle 0 (warm-up): service {} KiB, host {} KiB",
        warm.unwrap().0,
        warm.unwrap().1
    );
    for (i, (s, h)) in service.iter().zip(&host).enumerate() {
        eprintln!("PSS cycle {:2}: service {s} KiB, host {h} KiB", i + 1);
    }
    let service_slope = slope(&service);
    let host_slope = slope(&host);
    eprintln!("PSS slope: service {service_slope:.1} KiB/cycle, host {host_slope:.1} KiB/cycle");
    assert!(
        service_slope <= 64.0,
        "service PSS slope {service_slope:.1} KiB/cycle"
    );
    assert!(
        host_slope <= 64.0,
        "host PSS slope {host_slope:.1} KiB/cycle"
    );
    assert!(supervisor.quarantined().is_empty());
}

#[test]
fn an_idle_open_document_costs_nothing_and_has_two_threads() {
    let _serial = serial();
    let scratch = Scratch::new("lifecycle-idle");
    let supervisor = scratch.supervisor();
    let path = scratch.write("doc.pdf", &make_pdf(50, 30));
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    assert_eq!(ok(&opened)["pageCount"], 50);
    let _ = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 1.0 }),
    )
    .expect("render");
    let _ = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph 3", "max": 20 }),
    )
    .expect("find");
    let _ = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 1 }),
    )
    .expect("find");
    std::thread::sleep(Duration::from_millis(100));
    let pid = handle.pid();
    let status = request(&supervisor, &handle, Op::Status, serde_json::json!({})).expect("status");
    let result = ok(&status);
    eprintln!("IDLE status: {result}");
    assert_eq!(
        result["threads"],
        serde_json::Value::Null,
        "/proc is not readable under the sandbox: {result}"
    );
    assert_eq!(threads(pid), 2, "main + worker: {}", result["memtag"]);
    let ticks = cpu_ticks(pid).unwrap();
    let ctx = ctx_switches(pid).unwrap();
    let pss_before = pss_kib(pid).unwrap();
    std::thread::sleep(Duration::from_secs(5));
    let ticks_after = cpu_ticks(pid).unwrap();
    let ctx_after = ctx_switches(pid).unwrap();
    eprintln!(
        "IDLE 5 s: cpu ticks {ticks} -> {ticks_after}; voluntary ctx {} -> {}; nonvoluntary {} -> {}; pss {pss_before} -> {} KiB",
        ctx.0,
        ctx_after.0,
        ctx.1,
        ctx_after.1,
        pss_kib(pid).unwrap()
    );
    assert_eq!(ticks_after, ticks, "0 CPU ticks while idle-open");
    assert_eq!(
        ctx_after.0, ctx.0,
        "0 voluntary context switches while idle-open"
    );
    assert_eq!(
        ctx_after.1, ctx.1,
        "0 involuntary context switches while idle-open"
    );
    assert_eq!(threads(pid), 2, "still main + worker");
    let closed = request(&supervisor, &handle, Op::Close, serde_json::json!({})).expect("close op");
    assert_eq!(ok(&closed)["closed"], true);
    let started = Instant::now();
    supervisor.close(&handle).expect("close socket");
    let exit_ms = started.elapsed().as_millis();
    eprintln!("EOF exit after close(): {exit_ms} ms");
    assert!(exit_ms < 250, "exit took {exit_ms} ms");
    assert!(!proc_exists(pid));
}

#[test]
fn an_open_300_page_document_with_one_rendered_page_stays_small() {
    let _serial = serial();
    let scratch = Scratch::new("lifecycle-pss");
    let supervisor = scratch.supervisor();
    let path = scratch.write("doc.pdf", &make_pdf(300, 30));
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    let started = Instant::now();
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    let open_ms = started.elapsed().as_millis();
    assert_eq!(ok(&opened)["pageCount"], 300);
    let pid = handle.pid();
    let after_open = pss_kib(pid).unwrap();
    let _ = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 1.0 }),
    )
    .expect("render");
    let _ = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 1, "scale": 2.0 }),
    )
    .expect("render 2x");
    let _ = request(&supervisor, &handle, Op::Render, serde_json::json!({ "page": 1, "scale": 3.0, "tile": { "x": 0, "y": 0, "w": 512, "h": 512 } })).expect("tile");
    std::thread::sleep(Duration::from_millis(50));
    let after_render = pss_kib(pid).unwrap();
    let status = request(&supervisor, &handle, Op::Status, serde_json::json!({})).expect("status");
    eprintln!(
        "PSS 300 pages ({} KiB on disk): open {open_ms} ms; service Pss {after_open} KiB after open, {after_render} KiB after 3 renders; threads {}; {}",
        std::fs::metadata(&path).unwrap().len() >> 10,
        threads(pid),
        ok(&status)["memtag"]
    );
    assert!(after_render < 150 * 1024, "service Pss {after_render} KiB");
    assert_eq!(threads(pid), 2);
    supervisor.close(&handle).expect("close");
}

#[test]
#[ignore = "60 s idle-open wakeup check: run with -- --ignored"]
fn idle_open_for_60_seconds_has_zero_wakeups() {
    let _serial = serial();
    let scratch = Scratch::new("lifecycle-60s");
    let supervisor = scratch.supervisor();
    let path = scratch.write("doc.pdf", &make_pdf(300, 30));
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    assert_eq!(ok(&opened)["pageCount"], 300);
    let _ = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 1.0 }),
    )
    .expect("render");
    std::thread::sleep(Duration::from_millis(200));
    let pid = handle.pid();
    let ticks = cpu_ticks(pid).unwrap();
    let ctx = ctx_switches(pid).unwrap();
    std::thread::sleep(Duration::from_secs(60));
    let ticks_after = cpu_ticks(pid).unwrap();
    let ctx_after = ctx_switches(pid).unwrap();
    eprintln!(
        "IDLE 60 s: cpu ticks {ticks} -> {ticks_after}; voluntary ctx {} -> {}; nonvoluntary {} -> {}",
        ctx.0, ctx_after.0, ctx.1, ctx_after.1
    );
    assert_eq!(ticks_after, ticks);
    assert_eq!(ctx_after.0, ctx.0);
    assert_eq!(ctx_after.1, ctx.1);
    assert_eq!(threads(pid), 2);
    supervisor.close(&handle).expect("close");
}

#[test]
fn cancel_stops_a_heavy_render_within_300_ms() {
    let _serial = serial();
    let scratch = Scratch::new("lifecycle-cancel");
    let supervisor = scratch.supervisor();
    let path = scratch.write("dense.pdf", &make_dense_pdf(40_000));
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    assert_eq!(ok(&opened)["pageCount"], 1);
    let (render, render_elapsed) = std::thread::scope(|scope| {
        let started = Instant::now();
        let render = scope.spawn(|| {
            supervisor
                .request(
                    &handle,
                    Op::Render,
                    serde_json::json!({ "page": 0, "scale": 5.0 }),
                    Duration::from_secs(20),
                )
                .expect("render replies")
        });
        std::thread::sleep(Duration::from_millis(100));
        let cancel_at = Instant::now();
        let cancel = request(
            &supervisor,
            &handle,
            Op::Cancel,
            serde_json::json!({ "gen": 0 }),
        )
        .expect("cancel replies");
        let cancel_ms = cancel_at.elapsed().as_millis();
        assert!(matches!(cancel.reply, Reply::Ok(_)), "{:?}", cancel.reply);
        assert!(cancel_ms < 50, "cancel answered after {cancel_ms} ms");
        let render = render.join().expect("render thread");
        let after_cancel = cancel_at.elapsed();
        eprintln!(
            "CANCEL: cancel reply {cancel_ms} ms; render replied {} {} ms after cancel ({} ms in total)",
            match &render.reply {
                Reply::Err(f) => format!("{}", f.error.code),
                Reply::Ok(_) => "ok".to_owned(),
            },
            after_cancel.as_millis() - cancel_ms,
            started.elapsed().as_millis()
        );
        assert!(
            matches!(&render.reply, Reply::Err(f) if f.error.code == ErrorCode::Cancelled),
            "render reply: {:?} after {} ms (if it finished, the page is too light)",
            render.reply,
            started.elapsed().as_millis()
        );
        assert!(
            after_cancel < Duration::from_millis(300),
            "render reply {} ms after cancel",
            after_cancel.as_millis()
        );
        assert!(render.pixels.is_empty());
        (render, started.elapsed())
    });
    let _ = (render, render_elapsed);
    let stale = request(&supervisor, &handle, Op::Status, serde_json::json!({}))
        .expect("status at the cancelled generation");
    assert!(
        matches!(&stale.reply, Reply::Err(f) if f.error.code == ErrorCode::Cancelled),
        "requests of a cancelled generation do not start: {:?}",
        stale.reply
    );
    handle.bump_gen();
    let again = request(&supervisor, &handle, Op::Render, serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 0, "y": 0, "w": 64, "h": 64 } })).expect("render at the new generation");
    assert!(
        matches!(again.reply, Reply::Ok(_)),
        "the worker serves the new generation: {:?}",
        again.reply
    );
    supervisor.close(&handle).expect("close");
}

#[test]
fn close_then_eof_exits_zero_without_killpg() {
    let _serial = serial();
    let scratch = Scratch::new("lifecycle-eof");
    let supervisor = scratch.supervisor();
    let path = scratch.write("doc.pdf", &make_pdf(1, 3));
    let handle: ServiceHandle = spawn_file(&supervisor, &path, true).expect("spawn");
    request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    request(&supervisor, &handle, Op::Close, serde_json::json!({})).expect("close op");
    let started = Instant::now();
    supervisor.close(&handle).expect("close socket");
    assert!(started.elapsed() < Duration::from_millis(250));
    assert!(!proc_exists(handle.pid()));
    assert!(
        wait_until(Duration::from_secs(3), || {
            let stats = supervisor.stats();
            stats.threads_alive == 0 && !stats.reaper_alive && stats.active == 0
        }),
        "no host thread stays behind: {:?}",
        supervisor.stats()
    );
}
