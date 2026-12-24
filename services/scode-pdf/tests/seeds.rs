//! All 14 darkline fuzz seeds through the real service (sandboxed): `open` and `render` page 1
//! at scale 1.0 must answer — ok or a structured `E_*` — never time out, crash or hang, and the
//! process must be gone afterwards.

mod common;

use std::time::Instant;

use common::*;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::ServiceState;

#[test]
fn seeds_open_and_render_or_fail_structured() {
    let scratch = Scratch::new("seeds");
    let supervisor = scratch.supervisor();
    let mut outcomes: Vec<(String, String, String, u128)> = Vec::new();
    for name in SEEDS {
        let seed = common::seed(name);
        let handle = spawn_file(&supervisor, &seed, true).expect("spawn");
        let started = Instant::now();
        let opened =
            request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open replies");
        let open_outcome = match &opened.reply {
            Reply::Ok(frame) => format!(
                "ok pages={} encrypted={}",
                frame.result["pageCount"], frame.result["encrypted"]
            ),
            Reply::Err(frame) => format!("{} {}", frame.error.code, frame.error.message),
        };
        let render_outcome = match &opened.reply {
            Reply::Ok(frame) if frame.result["encrypted"] != true => {
                let rendered = request(
                    &supervisor,
                    &handle,
                    Op::Render,
                    serde_json::json!({ "page": 0, "scale": 1.0 }),
                )
                .expect("render replies");
                match &rendered.reply {
                    Reply::Ok(frame) => format!(
                        "ok {}x{} inline={} truncated={}",
                        frame.result["w"],
                        frame.result["h"],
                        rendered.pixels.len(),
                        frame.result["truncated"]
                    ),
                    Reply::Err(frame) => format!("{} {}", frame.error.code, frame.error.message),
                }
            }
            _ => "skipped".to_owned(),
        };
        let ms = started.elapsed().as_millis();
        assert!(ms < 10_000, "{name}: took {ms} ms");
        assert!(
            matches!(handle.state(), ServiceState::Active),
            "{name}: service state {:?} (faulted)",
            handle.state()
        );
        let pid = handle.pid();
        supervisor.close(&handle).expect("close");
        assert!(!proc_exists(pid), "{name}: process still alive after close");
        outcomes.push((name.to_owned(), open_outcome, render_outcome, ms));
    }
    for (seed, open, render, ms) in &outcomes {
        eprintln!("SEED\t{seed}\t{open}\t{render}\t{ms} ms");
    }
    assert_eq!(outcomes.len(), 14);
    assert!(
        supervisor.quarantined().is_empty(),
        "no seed may fault the service"
    );
}
