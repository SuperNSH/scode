//! In-process benches of the host service (divan, release): install (compile), activate,
//! RPC echo and event redaction.

use divan::{Bencher, black_box};
use scode_ext::capability::{Capability, Event, EventKind};
use scode_ext_host::service::{HostService, Options, PackageVerifier};
use scode_service::child::Dispatch;
use scode_service::ipc::{Op, Request};
use serde_json::json;

fn main() {
    divan::main();
}

const WELL_BEHAVED: &str =
    include_str!("../../../crates/scode-ext/tests/fixtures/well_behaved.wat");

fn manifest(capabilities: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "name": "ext.bench.well",
        "version": "1.0.0",
        "api": "^1",
        "capabilities": capabilities,
        "permissions": "none",
    }))
    .unwrap()
}

fn scx() -> Vec<u8> {
    let component = wat::parse_str(WELL_BEHAVED).unwrap();
    scode_ext::receipt::Package::new(manifest(&[]), component, None)
        .unwrap()
        .to_scx()
        .unwrap()
}

fn options() -> Options {
    Options {
        verifier: PackageVerifier::AllowUnsigned,
        ..Options::default()
    }
}

fn call(
    service: &mut HostService,
    id: u64,
    op: Op,
    params: serde_json::Value,
) -> serde_json::Value {
    service
        .call(&Request::new(id, 0, op, params))
        .unwrap()
        .result
}

fn custom(name: &str) -> Op {
    Op::Custom(name.into())
}

fn bench_install_compile(bencher: Bencher) {
    bencher.bench(|| {
        let mut service =
            HostService::with_options(std::io::Cursor::new(scx()), options()).unwrap();
        call(&mut service, 1, custom("install"), json!({"id": "w"}))
    });
}

fn bench_activate(bencher: Bencher) {
    let mut service = HostService::with_options(std::io::Cursor::new(scx()), options()).unwrap();
    call(&mut service, 1, custom("install"), json!({"id": "w"}));
    let service = std::sync::Mutex::new(service);
    bencher.bench(|| {
        let mut service = service.lock().unwrap();
        call(&mut service, 2, custom("activate"), json!({"id": "w"}));
        call(&mut service, 3, custom("deactivate"), json!({"id": "w"}));
    });
}

const PAYLOAD: &str = r#"{"uri":"file:///home/me/proj/src/main.rs","text":"fn main() {}\n"}"#;

fn bench_rpc_echo(bencher: Bencher) {
    let mut service = HostService::with_options(std::io::Cursor::new(scx()), options()).unwrap();
    call(&mut service, 1, custom("install"), json!({"id": "w"}));
    call(&mut service, 2, custom("activate"), json!({"id": "w"}));
    let service = std::sync::Mutex::new(service);
    bencher.bench(|| {
        let mut service = service.lock().unwrap();
        let reply = call(
            &mut service,
            black_box(3),
            custom("call"),
            json!({"id": "w", "op": "echo", "params": PAYLOAD}),
        );
        assert_eq!(reply["result"], PAYLOAD);
    });
}

fn bench_redact_event(bencher: Bencher) {
    let mut event = Event::new(EventKind::DocumentChange);
    for index in 0..32 {
        event = event.with_field(&format!("f{index}"), json!("x".repeat(28)));
    }
    event = event
        .with_field("uri", json!("file:///a"))
        .with_field("text", json!("t"));
    let grants = vec![Capability::EditorRead];
    bencher.bench(|| {
        let mut copy = black_box(&event).clone();
        let removed = scode_ext::redact_event(&mut copy, black_box(&grants));
        assert_eq!(removed.len(), 32);
    });
}

#[divan::bench(name = "install_compile_2ms_component")]
fn install_compile_2ms_component(bencher: Bencher) {
    bench_install_compile(bencher);
}

#[divan::bench(name = "activate")]
fn activate(bencher: Bencher) {
    bench_activate(bencher);
}

#[divan::bench(name = "rpc_echo_66b")]
fn rpc_echo_66b(bencher: Bencher) {
    bench_rpc_echo(bencher);
}

#[divan::bench(name = "redact_event_1k")]
fn redact_event_1k(bencher: Bencher) {
    bench_redact_event(bencher);
}
