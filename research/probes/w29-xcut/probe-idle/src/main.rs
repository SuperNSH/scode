//! Idle wake-up probe (W29 xcut, item 3): opens a project with the file
//! watcher and the (mock) LSP running, lets it settle, then counts voluntary
//! context switches and CPU time over an idle window under three poll regimes.
//!
//! Usage: probe-idle <setup> <regime> [seconds]
//!   setup  = bare | app | untrusted | trusted
//!   regime = sleep | poll0 | poll16
//! With SCODE_MOCK_LSP set the binary runs the scode-lsp mock server instead.

use scode_app::{App, AppConfig, AppEvent, DirtyPolicy, TrustDecision};
use scode_lsp::mock_server::{mock_args, mock_exe};
use scode_lsp::router::{Recipe, Recipes};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn ticks_per_sec() -> f64 {
    100.0
}

#[derive(Debug, Clone, Copy)]
struct ThreadSnap {
    tid: u64,
    voluntary: u64,
    nonvoluntary: u64,
    cpu_ticks: u64,
}

fn status_u64(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|rest| rest.trim().parse().ok())
        .unwrap_or(0)
}

fn snap_threads() -> Vec<ThreadSnap> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for entry in dir.flatten() {
        let tid: u64 = entry.file_name().to_string_lossy().parse().unwrap_or(0);
        let Ok(status) = std::fs::read_to_string(format!("/proc/self/task/{tid}/status")) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/self/task/{tid}/stat")) else {
            continue;
        };
        let after = stat.rsplit_once(')').map(|x| x.1).unwrap_or("");
        let f: Vec<&str> = after.split_whitespace().collect();
        let utime: u64 = f.get(11).and_then(|s| s.parse().ok()).unwrap_or(0);
        let stime: u64 = f.get(12).and_then(|s| s.parse().ok()).unwrap_or(0);
        out.push(ThreadSnap {
            tid,
            voluntary: status_u64(&status, "voluntary_ctxt_switches:"),
            nonvoluntary: status_u64(&status, "nonvoluntary_ctxt_switches:"),
            cpu_ticks: utime + stime,
        });
    }
    out.sort_by_key(|t| t.tid);
    out
}

struct Delta {
    main_voluntary: u64,
    main_nonvoluntary: u64,
    total_voluntary: u64,
    cpu_ms: f64,
    per_thread: Vec<(u64, u64, u64)>,
}

fn delta(before: &[ThreadSnap], after: &[ThreadSnap], main_tid: u64, tps: f64) -> Delta {
    let mut total_voluntary = 0u64;
    let mut cpu_ticks = 0u64;
    let mut main_voluntary = 0u64;
    let mut main_nonvoluntary = 0u64;
    let mut per_thread = Vec::new();
    for a in after {
        let b = before.iter().find(|b| b.tid == a.tid).copied();
        let bv = b.map(|b| b.voluntary).unwrap_or(0);
        let bn = b.map(|b| b.nonvoluntary).unwrap_or(0);
        let bc = b.map(|b| b.cpu_ticks).unwrap_or(0);
        let dv = a.voluntary.saturating_sub(bv);
        let dn = a.nonvoluntary.saturating_sub(bn);
        let dc = a.cpu_ticks.saturating_sub(bc);
        total_voluntary += dv;
        cpu_ticks += dc;
        if a.tid == main_tid {
            main_voluntary = dv;
            main_nonvoluntary = dn;
        }
        if dv > 0 || dc > 0 {
            per_thread.push((a.tid, dv, dc));
        }
    }
    per_thread.sort_by_key(|x| std::cmp::Reverse(x.1));
    Delta {
        main_voluntary,
        main_nonvoluntary,
        total_voluntary,
        cpu_ms: cpu_ticks as f64 * 1000.0 / tps,
        per_thread,
    }
}

fn mock_recipes(record: &Path) -> Recipes {
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "default".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

fn fixture_100k() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("cache/w6-bench-fixtures/index-100000-tree")
}

fn wait_ready(app: &App, doc: Option<scode_app::DocHandle>, need_diag: bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut index_complete = false;
    let mut got_diag = !need_diag;
    while !(index_complete && got_diag) && Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(20)) {
            match ev {
                AppEvent::IndexReady { complete: true, .. } => index_complete = true,
                AppEvent::DiagnosticsUpdated { .. } => got_diag = true,
                _ => {}
            }
        }
        if let Some(d) = doc
            && !app.diagnostics(d).is_empty()
        {
            got_diag = true;
        }
    }
    if !index_complete {
        eprintln!("probe-idle: index never became complete");
    }
    if !got_diag {
        eprintln!("probe-idle: no diagnostics from the mock server");
    }
}

fn seconds_from(args: &[String], idx: usize) -> u64 {
    args.get(idx).and_then(|s| s.parse().ok()).unwrap_or(10)
}

/// Scratch copy of the coalescer thread in crates/scode-index/src/lib.rs:262-273
/// (first loop only): `recv_timeout(10 ms)` + alive check versus a blocking
/// `recv()` woken by the handle's `Wake` on drop (lib.rs:243-253) or by
/// disconnect. Counts the worker thread's voluntary context switches over
/// `seconds` with no events.
fn coalescer_probe(variant: &str, seconds: u64, main_tid: &u64, tps: f64) {
    use std::sync::mpsc;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    enum Raw {
        Event(u32),
        Wake,
    }
    let (raw_tx, raw_rx) = mpsc::channel::<Raw>();
    let alive = Arc::new(AtomicBool::new(true));
    let worker_alive = Arc::clone(&alive);
    let _wake_tx = raw_tx.clone();
    let blocking = variant == "blocking";
    let worker = std::thread::spawn(move || loop {
        let first = loop {
            if !worker_alive.load(Ordering::Acquire) {
                return;
            }
            match blocking {
                true => match raw_rx.recv() {
                    Ok(ev) => break ev,
                    Err(_) => return,
                },
                _ => match raw_rx.recv_timeout(Duration::from_millis(10)) {
                    Ok(ev) => break ev,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
            }
        };
        let _ = std::hint::black_box(first);
    });
    std::thread::sleep(Duration::from_millis(200));
    let tid = worker.thread().id();
    let _ = tid;
    let before = snap_threads();
    std::thread::sleep(Duration::from_secs(seconds));
    let after = snap_threads();
    let d = delta(&before, &after, *main_tid, tps);
    println!(
        "RESULT setup=coalescer regime={variant} window_s={seconds} worker_voluntary={} wakeups_per_s={:.1} worker_cpu_ms={:.2}",
        d.total_voluntary,
        d.total_voluntary as f64 / seconds as f64,
        d.cpu_ms
    );
    alive.store(false, Ordering::Release);
    let _ = raw_tx.send(Raw::Wake);
    let _ = worker.join();
}

fn main() {
    if std::env::var_os("SCODE_MOCK_LSP").is_some() {
        scode_lsp::mock_server::maybe_run_mock_server();
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: probe-idle <bare|app|untrusted|trusted> <sleep|poll0|poll16> [seconds] [settle-seconds]");
        std::process::exit(2);
    }
    let setup = args[1].as_str();
    let regime = args[2].as_str();
    let tps = ticks_per_sec();
    let main_tid = std::process::id() as u64;
    if setup == "coalescer" {
        coalescer_probe(regime, seconds_from(&args, 3), &main_tid, tps);
        return;
    }
    let seconds = seconds_from(&args, 3);
    let settle_s: u64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(3);

    let scratch = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(format!("probe-idle-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&scratch).expect("scratch dir");

    let root = fixture_100k();
    let _keep_app: Option<App>;
    let mut project_handle: Option<scode_app::ProjectHandle> = None;
    let app: Option<&App> = match setup {
        "bare" => {
            _keep_app = None;
            None
        }
        "app" => {
            let a = App::new(AppConfig::with_storage_root(scratch.join("storage")))
                .expect("app");
            _keep_app = Some(a);
            _keep_app.as_ref()
        }
        "untrusted" | "trusted" => {
            let mut cfg = AppConfig::with_storage_root(scratch.join("storage"));
            if setup == "trusted" {
                cfg = cfg.with_recipes(mock_recipes(&scratch.join("mock-record.log")));
            }
            let a = App::new(cfg).expect("app");
            let trust = if setup == "trusted" {
                TrustDecision::Trusted
            } else {
                TrustDecision::Untrusted
            };
            let project = a.open_project(&root, trust).expect("open_project");
            let doc = if setup == "trusted" {
                let d = a
                    .open_document(project, &root.join("pkg0/mod0/main_module_0.rs"))
                    .expect("open_document");
                Some(d)
            } else {
                None
            };
            wait_ready(&a, doc, setup == "trusted");
            project_handle = Some(project);
            _keep_app = Some(a);
            _keep_app.as_ref()
        }
        other => {
            eprintln!("unknown setup {other:?}");
            std::process::exit(2);
        }
    };

    // Settle: quiet polling so debouncers, watchers and the LSP
    // initialize/flush timers all reach their idle state before counting.
    let settle = Instant::now();
    while settle.elapsed() < Duration::from_secs(settle_s) {
        if let Some(app) = app {
            let _ = app.poll_events(Duration::from_millis(20));
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let before = snap_threads();
    let start = Instant::now();
    let mut iterations = 0u64;
    let window = Duration::from_secs(seconds);
    match (regime, app) {
        ("sleep", _) => std::thread::sleep(window),
        ("poll0", Some(app)) => {
            let frame = Duration::from_millis(16);
            let mut next = Instant::now();
            while start.elapsed() < window {
                let _ = app.poll_events(Duration::ZERO);
                iterations += 1;
                next += frame;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
        }
        ("poll16", Some(app)) => {
            while start.elapsed() < window {
                let _ = app.poll_events(Duration::from_millis(16));
                iterations += 1;
            }
        }
        (r, None) => {
            eprintln!("regime {r:?} needs an App");
            std::process::exit(2);
        }
        (r, _) => {
            eprintln!("unknown regime {r:?}");
            std::process::exit(2);
        }
    }
    let elapsed_s = start.elapsed().as_secs_f64();
    let after = snap_threads();
    let d = delta(&before, &after, main_tid, tps);
    let threads_before = before.len();
    let threads_after = after.len();
    println!(
        "RESULT setup={setup} regime={regime} settle_s={settle_s} window_s={elapsed_s:.3} threads={threads_before}->{threads_after} iterations={iterations} main_voluntary={} main_nonvoluntary={} total_voluntary={} wakeups_per_s={:.1} cpu_ms={:.2} cpu_pct={:.3}",
        d.main_voluntary,
        d.main_nonvoluntary,
        d.total_voluntary,
        d.total_voluntary as f64 / elapsed_s,
        d.cpu_ms,
        d.cpu_ms / (elapsed_s * 10.0),
    );
    let top: Vec<String> = d
        .per_thread
        .iter()
        .take(8)
        .map(|(tid, v, c)| format!("tid={tid}:vol={v}:cpu_ticks={c}"))
        .collect();
    println!("THREADS main_tid={main_tid} {}", top.join(" "));

    if let (Some(app), Some(project)) = (app, project_handle) {
        let _ = app.close_project(project, DirtyPolicy::Discard);
    }
    let _ = std::fs::remove_dir_all(&scratch);
}
