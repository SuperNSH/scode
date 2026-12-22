//! W41 replay driver (probe, not part of the fork patches): mounts the
//! public Editor headless, replays insert/backspace pairs and the brief's
//! special actions through the controller (sink typing + keys + ref),
//! and prints W41RESULT lines. Compiles against upstream d972f1e and the
//! patched branch unchanged (public API only).
//!
//! Run (release):
//!   W41_FIXTURES=$HOME/cache/w41-fixtures cargo test --release -p nsh-base --test base w41_replay -- --ignored --nocapture

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_base::editor::{EditorApi, EditorCommand, EditorPosition, EditorSelection, editor};
use nsh_core::{
    MountItem, PasteEvent, Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

static MODE: AtomicU32 = AtomicU32::new(2);
static CHANGES: AtomicU64 = AtomicU64::new(0);
static SEL_EVENTS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, PartialEq, Props)]
struct W41Props {
    text: String,
    mode: u32,
    n_lines: u32,
}

#[component]
fn W41Harness(props: W41Props) -> impl IntoElement {
    let mode = props.mode;
    MODE.store(mode, Ordering::Relaxed);
    let value = signal(props.text.clone());
    let ed = component_ref::<nsh_base::editor::Editor>();
    let n_lines = props.n_lines;
    let api = move |f: &dyn Fn(&EditorApi)| {
        if let Some(api) = ed.api::<EditorApi>() {
            f(&api);
        }
    };
    let goto = move |line: u32| {
        let api = api.clone();
        move || {
            let p = EditorPosition::new(line, 7);
            api(&move |a: &EditorApi| {
                a.set_selections(vec![EditorSelection::caret(p)]);
                a.reveal_position(p, false);
            });
        }
    };
    let mid = n_lines / 2;
    let last = n_lines.saturating_sub(1);
    let mut el = editor()
        .language(Some(SharedString::from("javascript")))
        .tab_size(4u32)
        .component_ref(&ed)
        .size_full();
    el = match mode {
        3 => el.value(move || SharedString::from(value.get())),
        _ => el.default_value(props.text.clone()),
    };
    if mode == 1 {
        el = el.on_selection_change(move |_: &Vec<EditorSelection>| {
            SEL_EVENTS.fetch_add(1, Ordering::Relaxed);
        });
    }
    if mode == 2 || mode == 3 {
        el = el.on_change(move |text: &SharedString| {
            CHANGES.fetch_add(1, Ordering::Relaxed);
            if mode == 3 {
                value.set(text.to_string());
            }
        });
    }
    let button = |id: &'static str, f: Box<dyn Fn()>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || f())
    };
    view()
        .child(view().test_id("editor").w(px(600.0)).h(px(400.0)).child(el))
        .child(button("goto-first", Box::new(goto(0))))
        .child(button("goto-mid", Box::new(goto(mid))))
        .child(button("goto-last", Box::new(goto(last))))
        .child(button(
            "select-mid",
            Box::new({
                let api = api.clone();
                move || {
                    let a = EditorPosition::new(mid, 7);
                    let b = EditorPosition::new(mid, 8);
                    api(&move |x: &EditorApi| {
                        x.set_selections(vec![EditorSelection::new(a, b)]);
                    });
                }
            }),
        ))
        .child(button(
            "cursors-1000",
            Box::new({
                let api = api.clone();
                move || {
                    let sels: Vec<EditorSelection> = (0..1000)
                        .map(|l| EditorSelection::caret(EditorPosition::new(l, 0)))
                        .collect();
                    api(&move |x: &EditorApi| x.set_selections(sels.clone()));
                }
            }),
        ))
        .child(button(
            "undo",
            Box::new({
                let api = api.clone();
                move || {
                    api(&move |x: &EditorApi| x.run(EditorCommand::Undo));
                }
            }),
        ))
}

fn start(props: W41Props) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<W41Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app
}

fn cpu_secs() -> f64 {
    // utime + stime (fields 14,15) of /proc/self/stat, ticks -> seconds.
    let ticks = std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(100.0);
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit(')').next().unwrap_or("");
    let f: Vec<&str> = after.split_whitespace().collect();
    // f[0] is field 3 (state); utime field14 -> f[11], stime field15 -> f[12].
    let get = |i: usize| f.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    (get(11) + get(12)) / ticks
}

fn rss_mb() -> f64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<usize>().ok())
        .map_or(0.0, |pages| pages as f64 * 4096.0 / 1e6)
}

fn pct(mut v: Vec<Duration>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort();
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i].as_secs_f64() * 1000.0
}

struct Observed {
    acc_bytes: u64,
    acc_items: u64,
    items: u64,
    batches: u64,
}

fn run_pairs(app: &mut Headless, pairs: usize) -> Vec<Duration> {
    let mut times = Vec::with_capacity(pairs * 2);
    for _ in 0..pairs {
        let t = Instant::now();
        app.type_text("id:editor", "x").unwrap();
        times.push(t.elapsed());
        let t = Instant::now();
        app.press_key("backspace").unwrap();
        times.push(t.elapsed());
    }
    times
}

fn scenario(
    label: &str,
    fixture: &str,
    mode: u32,
    pos: &str,
    pairs: usize,
    text: &str,
    n_lines: u32,
) {
    CHANGES.store(0, Ordering::Relaxed);
    SEL_EVENTS.store(0, Ordering::Relaxed);
    let observed = Arc::new(Mutex::new(Observed {
        acc_bytes: 0,
        acc_items: 0,
        items: 0,
        batches: 0,
    }));
    let obs = observed.clone();
    let mut app = start(W41Props {
        text: text.to_string(),
        mode,
        n_lines,
    });
    app.observe(move |_, batch| {
        let mut o = obs.lock().unwrap();
        o.batches += 1;
        o.items += batch.items.len() as u64;
        for item in &batch.items {
            if let MountItem::ViewProps { props, .. } = item {
                if let Some(v) = &props.accessibility.value {
                    if let Some(t) = &v.text {
                        o.acc_bytes += t.len() as u64;
                        o.acc_items += 1;
                    }
                }
            }
        }
    });
    app.first_render().unwrap();
    app.press(&format!("goto-{pos}")).unwrap();
    // Warm-up pair (not timed).
    let _ = run_pairs(&mut app, 2);
    {
        let mut o = observed.lock().unwrap();
        *o = Observed {
            acc_bytes: 0,
            acc_items: 0,
            items: 0,
            batches: 0,
        };
    }
    CHANGES.store(0, Ordering::Relaxed);
    let cpu0 = cpu_secs();
    let wall0 = Instant::now();
    let times = run_pairs(&mut app, pairs);
    let wall = wall0.elapsed().as_secs_f64();
    let cpu = cpu_secs() - cpu0;
    let edits = (pairs * 2) as f64;
    let o = observed.lock().unwrap();
    eprintln!(
        "W41RESULT fixture={fixture} mode={mode} pos={pos} pairs={pairs} edits={} cpu_per_1000_s={:.4} wall_per_1000_s={:.4} p50_ms={:.3} p95_ms={:.3} acc_bytes_per_edit={:.1} acc_items_per_edit={:.2} mount_items_per_edit={:.1} changes={} sel_events={} rss_mb={:.1} label={label} bytes={}",
        edits as usize,
        cpu * 1000.0 / edits,
        wall * 1000.0 / edits,
        pct(times.clone(), 0.50),
        pct(times, 0.95),
        o.acc_bytes as f64 / edits,
        o.acc_items as f64 / edits,
        o.items as f64 / edits,
        CHANGES.load(Ordering::Relaxed),
        SEL_EVENTS.load(Ordering::Relaxed),
        rss_mb(),
        text.len(),
    );
}

fn special(text: &str, n_lines: u32) {
    // 1 MiB paste, newline insertion, same-length replacement, 1000 cursors.
    let mut app = start(W41Props {
        text: text.to_string(),
        mode: 2,
        n_lines,
    });
    app.press("goto-mid").unwrap();
    let paste: String = "y".repeat(1024 * 1024);
    let t = Instant::now();
    app.paste("id:editor", &PasteEvent::new(paste)).unwrap();
    eprintln!(
        "W41SPECIAL paste_1mib_ms={:.3}",
        t.elapsed().as_secs_f64() * 1000.0
    );
    app.press("undo").unwrap();
    let t = Instant::now();
    app.type_text("id:editor", "\n").unwrap();
    eprintln!(
        "W41SPECIAL newline_ms={:.3}",
        t.elapsed().as_secs_f64() * 1000.0
    );
    app.press("undo").unwrap();
    app.press("select-mid").unwrap();
    let t = Instant::now();
    app.type_text("id:editor", "z").unwrap();
    eprintln!(
        "W41SPECIAL same_len_replace_ms={:.3}",
        t.elapsed().as_secs_f64() * 1000.0
    );
    app.press("undo").unwrap();
    app.press("cursors-1000").unwrap();
    let t = Instant::now();
    app.type_text("id:editor", "q").unwrap();
    app.press("undo").unwrap();
    eprintln!(
        "W41SPECIAL cursors1000_type_undo_ms={:.3}",
        t.elapsed().as_secs_f64() * 1000.0
    );
}

fn load(fixture: &str) -> (String, u32) {
    let dir = std::env::var("W41_FIXTURES").unwrap_or_else(|_| {
        format!(
            "{}/cache/w41-fixtures",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    let text = std::fs::read_to_string(format!("{dir}/{fixture}")).unwrap();
    let lines = text.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
    (text, lines)
}

#[test]
#[ignore]
fn w41_replay() {
    let quick = std::env::var_os("W41_QUICK").is_some();
    let part = std::env::var("W41_PART").unwrap_or_default();
    let pairs = if quick { 10 } else { 200 };
    eprintln!("load_avg_before={}", loadavg());
    // Headline: 10 MiB / 64 B, all listener modes, first/middle/last.
    let (text, lines) = load("edit-10485760-64.js");
    if quick {
        scenario(
            "headline",
            "edit-10485760-64.js",
            2,
            "mid",
            pairs,
            &text,
            lines,
        );
        scenario("none", "edit-10485760-64.js", 0, "mid", pairs, &text, lines);
    } else if part == "headline" || part == "modes" || part.is_empty() {
        let only_pos = std::env::var("W41_HEADLINE_POS").unwrap_or_default();
        for mode in [0u32, 1, 2, 3] {
            for pos in ["first", "mid", "last"] {
                if !only_pos.is_empty() && only_pos != pos {
                    continue;
                }
                scenario(
                    "headline",
                    "edit-10485760-64.js",
                    mode,
                    pos,
                    pairs,
                    &text,
                    lines,
                );
            }
        }
    }
    if !quick && (part == "special" || part == "headline" || part.is_empty()) {
        special(&text, lines);
    }
    drop(text);
    if !quick && (part == "sizes" || part.is_empty()) {
        for (fixture, poss) in [
            ("edit-131072-64.js", &["mid"][..]),
            ("edit-1048576-64.js", &["first", "mid", "last"][..]),
            ("edit-10485760-1024.js", &["first", "mid", "last"][..]),
            ("edit-10485760-10485760.js", &["mid"][..]),
        ] {
            let (text, lines) = load(fixture);
            for pos in poss {
                scenario("sizes", fixture, 2, pos, pairs, &text, lines);
            }
            if fixture.starts_with("edit-1048576-") {
                scenario("sizes-none", fixture, 0, "mid", pairs, &text, lines);
            }
        }
        if std::env::var_os("W41_TABS").is_some() {
            for n in 0..100 {
                let name = format!("tabs/tab-{n:03}.js");
                let (text, lines) = load(&name);
                scenario("tabs", &name, 2, "mid", 2, &text, lines);
            }
        }
    }
    eprintln!("load_avg_after={}", loadavg());
    let _ = Duration::from_millis(1);
}

fn loadavg() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .trim()
        .to_string()
}
