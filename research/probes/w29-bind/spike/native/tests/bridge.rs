
use std::sync::OnceLock;

use nsh_core::element::Registry;
use nsh_engine::{Bundle, EngineConfig};
use nsh_testing::Headless;

fn ui_sets() -> Vec<Registry> {
    vec![nsh_base::registry(), scode_native::registry()]
}

fn app_bundle() -> Bundle {
    static APP: OnceLock<Bundle> = OnceLock::new();
    APP.get_or_init(|| {
        let entry = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../App.tsx");
        nsh_testing::compile_tsx(entry, &ui_sets()).expect("App.tsx builds")
    })
    .clone()
}

#[test]
fn bridge_d1_headless() {
    let mut app = Headless::start(EngineConfig {
        ui_sets: ui_sets(),
        ..EngineConfig::new(app_bundle())
    })
    .expect("engine starts");
    app.wait_for("ping 42").expect("ping shows");
    app.press("RunD1").expect("press RunD1");
    app.wait_until("D1OK", std::time::Duration::from_secs(90), |s| s.texts().iter().any(|t| t.contains("D1OK"))).expect("D1 sequence completes");
    let texts = app.screen().texts();
    let joined = texts.join(" | ");
    println!("W29BRIDGE {}", joined);
    for needle in [
        "W29 pingSync",
        "W29 pingAsync",
        "W29 indexReady true",
        "W29 quickOpenHit true",
        "W29 findSmall",
        "W29 saveBytes",
        "W29 applyEditsBigEnd",
        "W29 highlightBig",
        "W29 findBig",
        "W29 closed true",
    ] {
        assert!(joined.contains(needle), "missing {needle} in {joined}");
    }
}
