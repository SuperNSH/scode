//! `scode-ext` hot paths (divan). Run: `cargo bench -p scode-ext` and, for the wasm rows,
//! `cargo bench -p scode-ext --features wasm`. The wasm rows are checked against PRD 070 §8:
//! RPC ≤ 2 ms p95, cold host ≤ 150 ms, activation ≤ 500 ms.

use divan::{Bencher, black_box};
use scode_ext::capability::{Capability, Event, EventKind, authorize, redact_event};
use scode_ext::manifest::{parse_manifest, serialize_manifest};
use scode_ext::receipt::{ConsentReceipt, ReceiptLog, Source};

fn main() {
    divan::main();
}

const GRANTS: [Capability; 1] = [Capability::EditorRead];
const REQUEST: [Capability; 1] = [Capability::EditorRead];

#[divan::bench]
fn authorize_1_grant(bencher: Bencher) {
    bencher.bench(|| {
        authorize(black_box(&REQUEST), black_box(&GRANTS)).unwrap();
    });
}

fn manifest_8k() -> Vec<u8> {
    let mut commands = String::new();
    for index in 0..130 {
        commands.push_str(&format!(
            r#"{{"id":"cmd.{index}","title":"Command number {index} with a longer title"}},"#
        ));
    }
    commands.pop();
    format!(
        r#"{{"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":["editor.read","editor.decorations","ui.status"],"contributions":{{"commands":[{commands}],"decorations":[{{"token":"todo"}}],"status":[{{"id":"todo.count","text":"0"}}]}},"permissions":"none"}}"#
    )
    .into_bytes()
}

#[divan::bench]
fn manifest_parse_8k(bencher: Bencher) {
    let bytes = manifest_8k();
    assert!(bytes.len() > 7000 && bytes.len() < 9000, "{}", bytes.len());
    bencher.bench(|| {
        let manifest = parse_manifest(black_box(&bytes)).unwrap();
        serialize_manifest(&manifest).unwrap()
    });
}

#[divan::bench]
fn receipt_log_append(bencher: Bencher) {
    let mut log = ReceiptLog::new();
    let mut index = 0u64;
    bencher.bench_local(|| {
        index += 1;
        let receipt = ConsentReceipt {
            extension: format!("ext.acme.e{index}"),
            version: "1.0.0".into(),
            digest: "sha256:7d0f".into(),
            capability: Capability::EditorRead,
            scope: "workspace:/home/me/proj".into(),
            granted_at_ms: index,
            source: Source::User,
        };
        log.append(black_box(receipt)).unwrap();
        log.to_ndjson().unwrap().len()
    });
}

#[divan::bench]
fn redact_event_document(bencher: Bencher) {
    let event = Event::new(EventKind::DocumentChange)
        .with_field("uri", serde_json::json!("file:///home/me/proj/src/main.rs"))
        .with_field("language-id", serde_json::json!("rust"))
        .with_field("revision", serde_json::json!(42))
        .with_field("text", serde_json::json!("fn main() {}\n".repeat(200)));
    bencher.bench(|| {
        let mut copy = event.clone();
        redact_event(&mut copy, black_box(&GRANTS));
        copy
    });
}

#[cfg(feature = "wasm")]
mod wasm_bench {
    use super::*;
    use scode_ext::wasm::{Host, HostBackend, Instance, Limits};

    const WELL_BEHAVED: &str = include_str!("../tests/fixtures/well_behaved.wat");

    pub struct NoEditor;

    impl HostBackend for NoEditor {
        fn editor_read(
            &mut self,
            _start_line: u32,
            _start_col: u32,
            _end_line: u32,
            _end_col: u32,
        ) -> Result<String, String> {
            Ok(String::new())
        }
    }

    #[divan::bench]
    fn wasm_cold_instantiate(bencher: Bencher) {
        bencher.bench_local(|| {
            let host = Host::new(Limits::default()).unwrap();
            let component = host.compile(WELL_BEHAVED).unwrap();
            let instance = Instance::new(&host, &component, Box::new(NoEditor), &GRANTS).unwrap();
            black_box(instance);
        });
    }

    #[divan::bench]
    fn wasm_rpc_roundtrip(bencher: Bencher) {
        let host = Host::new(Limits::default()).unwrap();
        let component = host.compile(WELL_BEHAVED).unwrap();
        let mut instance = Instance::new(&host, &component, Box::new(NoEditor), &GRANTS).unwrap();
        instance.activate().unwrap();
        instance.call("echo", r#"{"n":1}"#).unwrap();
        bencher.bench_local(|| {
            instance
                .call(black_box("echo"), black_box(r#"{"n":42,"s":"hello"}"#))
                .unwrap()
        });
    }

    #[divan::bench]
    fn wasm_activate(bencher: Bencher) {
        let host = Host::new(Limits::default()).unwrap();
        let component = host.compile(WELL_BEHAVED).unwrap();
        bencher.bench_local(|| {
            let mut instance =
                Instance::new(&host, &component, Box::new(NoEditor), &GRANTS).unwrap();
            instance.activate().unwrap();
        });
    }
}
