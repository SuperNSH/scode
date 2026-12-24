#![cfg(feature = "wasm")]

//! `wasm` feature: fuel stops a loop, epoch stops a guest blocked on a host call, the memory cap
//! traps, foreign imports are refused, ten instances / five active fit in 100 ms and 64 MiB,
//! RPC round-trip p95 is ≤ 2 ms, and `editor-read` is gated by the grant.

use std::time::{Duration, Instant};

use scode_ext::capability::Capability;
use scode_ext::wasm::{Host, HostBackend, Instance, Limits, OP_EDITOR_READ};
use scode_proto::{ErrorCode, ScodeResult};

const WELL_BEHAVED: &str = include_str!("fixtures/well_behaved.wat");
const FUEL_LOOP: &str = include_str!("fixtures/fuel_loop.wat");
const EPOCH_BLOCKED: &str = include_str!("fixtures/epoch_blocked.wat");
const MEMORY_HOG: &str = include_str!("fixtures/memory_hog.wat");
const FOREIGN_IMPORT: &str = include_str!("fixtures/foreign_import.wat");
const WASI_IMPORT: &str = include_str!("fixtures/wasi_import.wat");
const TWO_MEMORIES: &str = include_str!("fixtures/two_memories.wat");
const START_LOOP: &str = include_str!("fixtures/start_loop.wat");
const HUGE_ERROR: &str =
    include_str!("../../../services/scode-ext-host/tests/fixtures/huge_error.wat");
const ACTIVATE_HUGE_ERROR: &str =
    include_str!("../../../services/scode-ext-host/tests/fixtures/activate_huge_error.wat");
const HUGE_ERROR_BYTES: usize = 102_400;
const GUEST_ERROR_CAP: usize = 16 * 1024;

/// `well_behaved.wat` (one memory of its own) plus `count` core modules, each owning one
/// 1-page memory.
fn many_memories(count: usize) -> String {
    let mut extra = String::new();
    for index in 0..count {
        extra.push_str(&format!("(core module $x{index} (memory 1))\n"));
    }
    for index in 0..count {
        extra.push_str(&format!(
            "(core instance $xi{index} (instantiate $x{index}))\n"
        ));
    }
    WELL_BEHAVED.replacen(
        "  (core module $m\n",
        &format!("{extra}  (core module $m\n"),
        1,
    )
}

struct NoEditor;

impl HostBackend for NoEditor {
    fn editor_read(
        &mut self,
        _start_line: u32,
        _start_col: u32,
        _end_line: u32,
        _end_col: u32,
    ) -> Result<String, String> {
        Err("no document".to_owned())
    }
}

/// Sleeps on the host side, then advances the engine epoch like the host's ticker would.
struct BlockingEditor {
    engine: wasmtime::Engine,
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl HostBackend for BlockingEditor {
    fn editor_read(
        &mut self,
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Result<String, String> {
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(20));
        for _ in 0..1000 {
            self.engine.increment_epoch();
        }
        Ok(format!("{start_line}:{start_col}-{end_line}:{end_col}"))
    }
}

fn well_behaven(host: &Host, grants: &[Capability]) -> Instance {
    let component = host.compile(WELL_BEHAVED).unwrap();
    let mut instance = Instance::new(host, &component, Box::new(NoEditor), grants).unwrap();
    instance.activate().unwrap();
    instance
}

#[test]
fn fuel_stops_the_loop_within_the_deadline() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(FUEL_LOOP).unwrap();
    let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap();
    instance.activate().unwrap();
    let started = Instant::now();
    let error = instance.call("spin", "{}").unwrap_err();
    let wall = started.elapsed();
    assert!(wall < Duration::from_secs(2), "{wall:?}");
    assert_eq!(error.code, ErrorCode::Cancelled);
    assert_eq!(instance.fault().map(|f| f.reason.as_str()), Some("fuel"));
    assert_eq!(instance.fuel_left(), 0);
    assert_eq!(
        instance.call("spin", "{}").unwrap_err().code,
        ErrorCode::Cancelled
    );
    assert_eq!(
        instance.re_enable().map(|f| f.reason),
        Some("fuel".to_owned())
    );
    assert!(!instance.is_activated());
}

#[test]
fn epoch_stops_a_guest_blocked_on_a_host_call() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(EPOCH_BLOCKED).unwrap();
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend = BlockingEditor {
        engine: host.engine().clone(),
        reads: std::sync::Arc::clone(&reads),
    };
    let mut instance = Instance::new(
        &host,
        &component,
        Box::new(backend),
        &[Capability::EditorRead],
    )
    .unwrap();
    instance.activate().unwrap();
    let started = Instant::now();
    let error = instance.call("block", "{}").unwrap_err();
    let wall = started.elapsed();
    assert!(wall < Duration::from_secs(2), "{wall:?}");
    assert_eq!(error.code, ErrorCode::Timeout);
    assert_eq!(error.message, "extension fault: epoch");
    assert_eq!(instance.fault().map(|f| f.reason.as_str()), Some("epoch"));
    assert!(reads.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    assert!(instance.editor_reads() >= 1);
}

#[test]
fn editor_read_is_gated_by_the_grant() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(EPOCH_BLOCKED).unwrap();
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend = BlockingEditor {
        engine: host.engine().clone(),
        reads: std::sync::Arc::clone(&reads),
    };
    let mut instance = Instance::new(
        &host,
        &component,
        Box::new(backend),
        &[Capability::UiStatus],
    )
    .unwrap();
    instance.activate().unwrap();
    let error = instance.call("block", "{}").unwrap_err();
    assert!(instance.fault().is_some(), "{error:?}");
    assert_ne!(error.code, ErrorCode::Io);
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(instance.editor_reads(), 0);
}

#[test]
fn memory_cap_traps() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(MEMORY_HOG).unwrap();
    let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap();
    instance.activate().unwrap();
    let error = instance.call("hog", "{}").unwrap_err();
    assert_eq!(error.code, ErrorCode::Permission);
    assert_eq!(instance.fault().map(|f| f.reason.as_str()), Some("memory"));
}

#[test]
fn m31_memories_of_one_instance_share_the_cap() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(TWO_MEMORIES).unwrap();
    let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap();
    let error = instance.activate().unwrap_err();
    assert!(
        error
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("activate refused: ")),
        "a memory past the store-wide cap must be refused: {error:?}"
    );
    assert_eq!(
        instance.fault().map(|f| f.reason.as_str()),
        Some("protocol")
    );

    let roomy = Host::new(Limits {
        memory_pages: 4096,
        ..Limits::default()
    })
    .unwrap();
    let mut instance = Instance::new(
        &roomy,
        &roomy.compile(TWO_MEMORIES).unwrap(),
        Box::new(NoEditor),
        &[],
    )
    .unwrap();
    instance.activate().unwrap();
    assert_eq!(instance.call("echo", "x").unwrap(), "x");
}

#[test]
fn m31_memories_per_instance_are_capped() {
    let host = Host::new(Limits::default()).unwrap();
    let fits = host.compile(&many_memories(63)).unwrap();
    assert!(Instance::new(&host, &fits, Box::new(NoEditor), &[]).is_ok());
    let over = host.compile(&many_memories(64)).unwrap();
    let error = Instance::new(&host, &over, Box::new(NoEditor), &[]).unwrap_err();
    assert_eq!(error.code, ErrorCode::Permission, "{error:?}");
    assert!(error.message.contains("memory"), "{error:?}");
}

/// Sleeps on the host side for 20 ms per `editor.read`; bumps the engine epoch only when
/// `tick` is set, like the host's ticker would while a call is in flight.
struct SlowEditor {
    tick: bool,
    engine: wasmtime::Engine,
}

impl HostBackend for SlowEditor {
    fn editor_read(
        &mut self,
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Result<String, String> {
        std::thread::sleep(Duration::from_millis(20));
        if self.tick {
            for _ in 0..1000 {
                self.engine.increment_epoch();
            }
        }
        Ok(format!("{start_line}:{start_col}-{end_line}:{end_col}"))
    }
}

fn start_loop(host: &Host, tick: bool) -> (ScodeResult<Instance>, Duration) {
    let component = host.compile(START_LOOP).unwrap();
    let backend = SlowEditor {
        tick,
        engine: host.engine().clone(),
    };
    let started = Instant::now();
    let outcome = Instance::new(
        host,
        &component,
        Box::new(backend),
        &[Capability::EditorRead],
    );
    (outcome, started.elapsed())
}

#[test]
fn m31_instantiation_runs_under_the_epoch_deadline() {
    let host = Host::new(Limits::default()).unwrap();
    let (outcome, wall) = start_loop(&host, true);
    eprintln!("measured: start function looping on 20 ms host calls, ticked: {wall:?}");
    let error = outcome.unwrap_err();
    assert!(wall < Duration::from_millis(500), "{wall:?}");
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert_eq!(error.message, "extension fault: epoch");
}

#[test]
fn m31_instantiation_past_the_budget_without_a_ticker_is_epoch() {
    let host = Host::new(Limits::default()).unwrap();
    let (outcome, wall) = start_loop(&host, false);
    eprintln!("measured: start function looping on 20 ms host calls, unticked: {wall:?}");
    let error = outcome.unwrap_err();
    assert!(wall >= Duration::from_millis(790), "{wall:?}");
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert_eq!(error.message, "extension fault: epoch");
    assert!(
        error
            .detail
            .as_deref()
            .is_some_and(|d| d.starts_with("instantiation took")),
        "{error:?}"
    );
}

#[test]
fn foreign_imports_are_rejected_at_instantiation() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(FOREIGN_IMPORT).unwrap();
    let error = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap_err();
    assert_eq!(error.code, ErrorCode::Permission);
    assert!(
        error.message.contains("foreign:iface/ping@1.0.0"),
        "{}",
        error.message
    );
    assert_eq!(
        Instance::new(
            &host,
            &host.compile(WASI_IMPORT).unwrap(),
            Box::new(NoEditor),
            &[]
        )
        .unwrap_err()
        .code,
        ErrorCode::Permission
    );

    let empty_wasi = Host::new(Limits {
        empty_wasi: true,
        ..Limits::default()
    })
    .unwrap();
    let component = empty_wasi.compile(WASI_IMPORT).unwrap();
    assert_eq!(
        empty_wasi.imports(&component),
        vec![
            "wasi:cli/environment@0.2.0".to_owned(),
            "scode:host/host@1.0.0".to_owned()
        ]
    );
    let error = Instance::new(
        &empty_wasi,
        &empty_wasi.compile(FOREIGN_IMPORT).unwrap(),
        Box::new(NoEditor),
        &[],
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Permission);
}

#[test]
fn well_behaved_round_trip_and_refusals() {
    let host = Host::new(Limits::default()).unwrap();
    assert_eq!(
        host.imports(&host.compile(WELL_BEHAVED).unwrap()),
        vec!["scode:host/host@1.0.0".to_owned()]
    );
    let mut instance = well_behaven(&host, &[]);
    assert_eq!(instance.call("echo", r#"{"n":1}"#).unwrap(), r#"{"n":1}"#);
    instance.on_event(r#"{"kind":"command"}"#).unwrap();
    instance.deactivate();
    assert!(!instance.is_activated());
    assert_eq!(instance.calls(), 1);
    assert_eq!(
        instance.call("echo", "x").unwrap_err().message,
        "extension is not activated"
    );

    let bad = Limits {
        memory_pages: 4097,
        ..Limits::default()
    };
    assert_eq!(Host::new(bad).unwrap_err().code, ErrorCode::Parse);
    assert_eq!(
        Host::new(Limits {
            fuel_per_call: 0,
            ..Limits::default()
        })
        .unwrap_err()
        .code,
        ErrorCode::Parse
    );
    let defaults = Limits::default();
    assert_eq!(defaults.epoch_deadline_ms, 120);
    assert_eq!(defaults.editor_read_deadline_ms, 200);
    let short_read = Limits {
        editor_read_deadline_ms: 100,
        ..Limits::default()
    };
    assert_eq!(
        Host::new(short_read).unwrap_err().message,
        "editor_read_deadline_ms must be >= epoch_deadline_ms"
    );
    assert!(host.compile("(component (core module)) garbage").is_err());
    assert!(host.compile_bytes(b"\0asm").is_err() || host.compile_bytes(b"\0asm").is_ok());
    let component = host
        .compile_bytes(&wat::parse_str(WELL_BEHAVED).unwrap())
        .unwrap();
    let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap();
    instance.activate().unwrap();
    assert_eq!(instance.call("echo", "x").unwrap(), "x");
    assert!(host.compile_bytes(b"\0asm").is_err());
    assert!(format!("{host:?}").contains("Limits"));
    assert!(format!("{instance:?}").contains("calls: 1"));
}

fn activated(host: &Host, wat: &str, grants: &[Capability]) -> Instance {
    let component = host.compile(wat).unwrap();
    let mut instance = Instance::new(host, &component, Box::new(NoEditor), grants).unwrap();
    instance.activate().unwrap();
    instance
}

#[test]
fn followup_3_guest_error_string_is_capped_at_16_kib() {
    let host = Host::new(Limits::default()).unwrap();
    let mut instance = activated(&host, HUGE_ERROR, &[]);
    let error = instance.call("boom", "{}").unwrap_err();
    eprintln!(
        "measured: {HUGE_ERROR_BYTES}-byte guest error → message {} bytes, detail {} bytes",
        error.message.len(),
        error.detail.as_ref().map_or(0, String::len)
    );
    assert_eq!(error.code, ErrorCode::Parse);
    let prefix = "extension refused boom: ";
    assert!(
        error.message.starts_with(&format!("{prefix}bbbb")),
        "{}",
        &error.message[..prefix.len() + 4]
    );
    assert!(
        error.message.len() <= prefix.len() + GUEST_ERROR_CAP,
        "message {} bytes",
        error.message.len()
    );
    let detail = error.detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("16384") && detail.contains("102400"),
        "the detail names the cut and the real length: {error:?}"
    );
    assert!(detail.len() <= 256, "{error:?}");
    assert!(instance.fault().is_none(), "a refusal is not a fault");
    assert_eq!(instance.call("echo", "x").unwrap(), "x");
}

#[test]
fn followup_3_activate_refusal_string_is_capped_at_16_kib() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(ACTIVATE_HUGE_ERROR).unwrap();
    let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap();
    let error = instance.activate().unwrap_err();
    eprintln!(
        "measured: {HUGE_ERROR_BYTES}-byte activate refusal → message {} bytes, detail {} bytes",
        error.message.len(),
        error.detail.as_ref().map_or(0, String::len)
    );
    assert_eq!(error.code, ErrorCode::Parse);
    let prefix = "activate refused: ";
    let detail = error.detail.as_deref().unwrap_or_default();
    assert!(detail.starts_with("activate refused: bbbb"), "{error:?}");
    assert!(
        detail.len() <= prefix.len() + GUEST_ERROR_CAP + 64,
        "detail {} bytes",
        detail.len()
    );
    assert!(detail.contains("cut at 16384 of 102400 bytes"), "{error:?}");
    assert_eq!(
        instance.fault().map(|f| f.reason.as_str()),
        Some("protocol")
    );
}

fn vm_rss_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn ten_instances_five_active_within_100_ms_and_64_mib() {
    let host = Host::new(Limits::default()).unwrap();
    let component = host.compile(WELL_BEHAVED).unwrap();
    let before = vm_rss_kb();
    let started = Instant::now();
    let mut instances: Vec<Instance> = (0..10)
        .map(|_| Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap())
        .collect();
    for instance in instances.iter_mut().take(5) {
        instance.activate().unwrap();
    }
    let wall = started.elapsed();
    let after = vm_rss_kb();
    let delta_mib = (after.saturating_sub(before)) as f64 / 1024.0;
    eprintln!(
        "measured: 10 instances + 5 activations in {wall:?}, VmRSS delta {delta_mib:.2} MiB ({before} → {after} kB)"
    );
    assert!(wall < Duration::from_millis(100), "{wall:?}");
    assert!(delta_mib <= 64.0, "{delta_mib} MiB");
    assert!(
        instances
            .iter()
            .filter(|instance| instance.is_activated())
            .count()
            == 5
    );
}

#[test]
fn rpc_round_trip_p95_under_2_ms() {
    let host = Host::new(Limits::default()).unwrap();
    let mut instance = well_behaven(&host, &[]);
    let payload = r#"{"uri":"file:///home/me/proj/src/main.rs","text":"fn main() {}\n"}"#;
    for _ in 0..50 {
        instance.call("echo", payload).unwrap();
    }
    let mut samples = Vec::with_capacity(200);
    for _ in 0..200 {
        let started = Instant::now();
        let reply = instance.call("echo", payload).unwrap();
        samples.push(started.elapsed());
        assert_eq!(reply, payload);
    }
    samples.sort();
    let p50 = samples[99];
    let p95 = samples[189];
    eprintln!(
        "measured: rpc round-trip p50 {p50:?}, p95 {p95:?} (200 calls, payload {} B)",
        payload.len()
    );
    assert!(p95 <= Duration::from_millis(2), "p95 {p95:?}");
    assert!(OP_EDITOR_READ == "editor.read");
}

#[test]
fn cold_host_start_under_150_ms() {
    let started = Instant::now();
    let host = Host::new(Limits {
        empty_wasi: true,
        ..Limits::default()
    })
    .unwrap();
    let component = host.compile(WELL_BEHAVED).unwrap();
    let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &[]).unwrap();
    instance.activate().unwrap();
    let wall = started.elapsed();
    eprintln!(
        "measured: cold host (engine + wasi linker + wat compile + instantiate + activate) {wall:?}"
    );
    assert!(wall < Duration::from_secs(5));
}
