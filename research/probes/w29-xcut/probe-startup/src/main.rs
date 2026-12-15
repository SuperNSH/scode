//! Startup probe (W29 xcut, item 4): one JSON line per process with the
//! phases process-start -> main -> register_all -> App::new -> open_project
//! (100k files, fresh index storage = cold scan) -> IndexReady -> quick_open
//! first rows; then a second App on the same storage root (= warm index).
//!
//! Usage: probe-startup <fixture-root> <scratch-dir>
//! The scratch dir is removed on exit. Run it >= 30 times from the shell.

use scode_app::{App, AppConfig, AppEvent, DirtyPolicy, ProjectHandle, TrustDecision};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn ticks_per_sec() -> f64 {
    100.0
}

/// Seconds between process start (kernel `starttime`) and now.
fn since_process_start_s(tps: f64) -> f64 {
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(0.0);
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let starttime: f64 = stat
        .rsplit_once(')')
        .and_then(|x| x.1.split_whitespace().nth(19))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    uptime - starttime / tps
}

fn vmhwm_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|r| r.trim().split_whitespace().next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn dir_bytes(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            total += dir_bytes(&e.path());
        } else {
            total += md.len();
        }
    }
    total
}

fn wait_index_ready(app: &App, project: ProjectHandle) -> (Duration, usize, String) {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(120);
    loop {
        for ev in app.poll_events(Duration::from_millis(1)) {
            if let AppEvent::IndexReady { project: p, complete: true, files, engine, .. } = ev
                && p == project
            {
                return (start.elapsed(), files, format!("{engine:?}"));
            }
        }
        assert!(Instant::now() < deadline, "no complete IndexReady within 120 s");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: probe-startup <fixture-root> <scratch-dir>");
        std::process::exit(2);
    }
    let root = PathBuf::from(&args[1]);
    let scratch = PathBuf::from(&args[2]);
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch");
    let tps = ticks_per_sec();

    let pre_main_ms = since_process_start_s(tps) * 1000.0;

    // Phase A: register_all on a throwaway registry (what a UI-side pack
    // registration would cost on its own; App::new repeats it internally).
    let a = Instant::now();
    let mut registry = scode_syntax::Registry::new();
    scode_languages::register_all(&mut registry).expect("register_all");
    let register_all_ms = a.elapsed().as_secs_f64() * 1000.0;

    // Phase B: App::new (storage, trust store, register_all, tokio runtime).
    let b = Instant::now();
    let storage = scratch.join("storage");
    let app = App::new(AppConfig::with_storage_root(&storage)).expect("app");
    let app_new_ms = b.elapsed().as_secs_f64() * 1000.0;

    // Phase C: open_project sync part, fresh storage -> cold scan.
    let c = Instant::now();
    let project = app.open_project(&root, TrustDecision::Untrusted).expect("open_project");
    let open_project_ms = c.elapsed().as_secs_f64() * 1000.0;

    // Phase D: until the complete IndexReady event (cold).
    let (cold_ready, files, engine) = wait_index_ready(&app, project);
    let cold_ready_ms = cold_ready.as_secs_f64() * 1000.0;

    // First rows right after readiness.
    let q = Instant::now();
    let hits = app.quick_open(project, "main rs", 20).expect("quick_open").len();
    let quick_open_first_ms = q.elapsed().as_secs_f64() * 1000.0;

    let close = Instant::now();
    let _ = app.close_project(project, DirtyPolicy::Discard);
    let close_ms = close.elapsed().as_secs_f64() * 1000.0;
    drop(app);
    let index_bytes = dir_bytes(&storage.join("index"));

    // Phase E: warm start = a new App on the same storage root (persisted cache).
    let e = Instant::now();
    let app2 = App::new(AppConfig::with_storage_root(&storage)).expect("app2");
    let app_new2_ms = e.elapsed().as_secs_f64() * 1000.0;
    let f = Instant::now();
    let project2 = app2.open_project(&root, TrustDecision::Untrusted).expect("open_project 2");
    let open2_ms = f.elapsed().as_secs_f64() * 1000.0;
    let (warm_ready, files2, engine2) = wait_index_ready(&app2, project2);
    let warm_ready_ms = warm_ready.as_secs_f64() * 1000.0;
    let q2 = Instant::now();
    let hits2 = app2.quick_open(project2, "main rs", 20).expect("quick_open 2").len();
    let quick_open_first2_ms = q2.elapsed().as_secs_f64() * 1000.0;
    let _ = app2.close_project(project2, DirtyPolicy::Discard);
    drop(app2);

    println!(
        "{{\"pre_main_ms\":{pre_main_ms:.3},\"register_all_ms\":{register_all_ms:.3},\"app_new_ms\":{app_new_ms:.3},\"open_project_ms\":{open_project_ms:.3},\"cold_index_ready_ms\":{cold_ready_ms:.3},\"quick_open_first_ms\":{quick_open_first_ms:.3},\"hits\":{hits},\"files\":{files},\"engine\":\"{engine}\",\"close_ms\":{close_ms:.3},\"index_bytes\":{index_bytes},\"app_new2_ms\":{app_new2_ms:.3},\"open_project2_ms\":{open2_ms:.3},\"warm_index_ready_ms\":{warm_ready_ms:.3},\"quick_open_first2_ms\":{quick_open_first2_ms:.3},\"hits2\":{hits2},\"files2\":{files2},\"engine2\":\"{engine2}\",\"vmhwm_kb\":{}}}",
        vmhwm_kb()
    );
    let _ = std::fs::remove_dir_all(&scratch);
}
