//! Audit v3 (`/home/thragg/cache/audit-opus.md`): the PDF service's hostile inputs and wrong
//! answers, each built as a real document and run through the real binary. H12 and H13 prove a
//! blow-up with the service's counting allocator (`status.peakBytes`) under a deadline, and
//! assert refusal within bounded memory — never exhaustion: this host has 11 GiB and no swap.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{ServiceHandle, ServiceState, Supervisor};

const MIB: i64 = 1 << 20;

/// The tests that make a service hold hundreds of megabytes: one at a time.
static HEAVY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn heavy() -> std::sync::MutexGuard<'static, ()> {
    HEAVY.lock().unwrap_or_else(|e| e.into_inner())
}

fn start(scratch: &Scratch, supervisor: &Supervisor, name: &str, bytes: &[u8]) -> ServiceHandle {
    let path = scratch.write(name, bytes);
    let handle = spawn_file(supervisor, &path, true).expect("spawn");
    let opened =
        request(supervisor, &handle, Op::Open, serde_json::json!({})).expect("open replies");
    assert!(
        matches!(opened.reply, Reply::Ok(_)),
        "open: {:?}",
        opened.reply
    );
    handle
}

fn describe(reply: &Reply) -> String {
    let text = match reply {
        Reply::Ok(f) => format!("ok {}", f.result),
        Reply::Err(f) => format!(
            "{} {} {}",
            f.error.code,
            f.error.message,
            f.error.detail.as_deref().unwrap_or("")
        ),
    };
    text.chars().take(300).collect()
}

fn active(supervisor: &Supervisor, handle: &ServiceHandle) {
    assert_eq!(handle.state(), ServiceState::Active, "{:?}", handle.state());
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );
}

fn live(supervisor: &Supervisor, handle: &ServiceHandle) -> i64 {
    let status = request(supervisor, handle, Op::Status, serde_json::json!({})).expect("status");
    eprintln!("STATUS {}", ok(&status)["memtag"].as_str().unwrap_or(""));
    ok(&status)["liveBytes"].as_i64().unwrap_or(0)
}

fn page_text(supervisor: &Supervisor, handle: &ServiceHandle, page: u64) -> String {
    let mut out = String::new();
    let mut offset: Option<u64> = None;
    loop {
        let params = match offset {
            Some(o) => serde_json::json!({ "page": page, "offset": o }),
            None => serde_json::json!({ "page": page }),
        };
        let text = request(supervisor, handle, Op::Text, params).expect("text");
        let result = ok(&text);
        for c in result["chars"].as_array().expect("chars") {
            out.push_str(c["c"].as_str().unwrap());
        }
        offset = result["next"].as_u64();
        if offset.is_none() {
            return out;
        }
    }
}

#[test]
fn h12_a_megabyte_text_string_is_cut_at_the_glyph_cap_within_bounded_memory() {
    let _heavy = heavy();
    let scratch = Scratch::new("h12-text");
    let supervisor = scratch.supervisor();
    const GLYPHS: usize = 2_000_000;
    let pdf = text_bomb(GLYPHS);
    assert!(pdf.len() < 32 * 1024, "{} bytes", pdf.len());
    let handle = start(&scratch, &supervisor, "bomb.pdf", &pdf);
    let before = peak_bytes(&supervisor, &handle);
    let started = Instant::now();
    let text = supervisor
        .request(
            &handle,
            Op::Text,
            serde_json::json!({ "page": 0 }),
            Duration::from_secs(30),
        )
        .expect("text replies");
    eprintln!(
        "H12 text {GLYPHS} glyphs ({} KiB on disk): {} in {} ms",
        pdf.len() >> 10,
        describe(&text.reply),
        started.elapsed().as_millis()
    );
    let after = peak_bytes(&supervisor, &handle);
    eprintln!(
        "H12 peak {before} -> {after} bytes (+{} MiB)",
        (after - before) >> 20
    );
    assert!(
        after - before < 320 * MIB,
        "{} glyphs of one Tj took {} MiB at the peak (before {before}, after {after})",
        GLYPHS,
        (after - before) >> 20
    );
    match &text.reply {
        Reply::Ok(frame) => {
            assert!(
                frame.result["total"].as_u64().unwrap() <= 200_000,
                "the glyph cap: {}",
                frame.result
            );
            assert_eq!(frame.result["truncated"], true, "{}", frame.result);
        }
        Reply::Err(frame) => assert!(
            matches!(
                frame.error.code,
                ErrorCode::Cancelled | ErrorCode::Parse | ErrorCode::Unsupported
            ),
            "{frame:?}"
        ),
    }
    let render = supervisor
        .request(
            &handle,
            Op::Render,
            serde_json::json!({ "page": 0, "scale": 1.0 }),
            Duration::from_secs(30),
        )
        .expect("render replies");
    eprintln!(
        "H12 render of the same page: {}",
        match &render.reply {
            Reply::Ok(f) => format!(
                "ok {}x{} truncated={}",
                f.result["w"], f.result["h"], f.result["truncated"]
            ),
            Reply::Err(f) => format!("{}", f.error.code),
        }
    );
    let after_render = peak_bytes(&supervisor, &handle);
    eprintln!(
        "H12 peak after render {after_render} bytes (+{} MiB)",
        (after_render - before) >> 20
    );
    assert!(
        after_render - before < 320 * MIB,
        "render peak {} MiB",
        (after_render - before) >> 20
    );
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

#[test]
fn h12_a_path_of_millions_of_segments_is_capped_before_any_device_call() {
    let _heavy = heavy();
    let scratch = Scratch::new("h12-path");
    let supervisor = scratch.supervisor();
    const OPS: usize = 8_000_000;
    let pdf = many_path_ops(OPS);
    let handle = start(&scratch, &supervisor, "path.pdf", &pdf);
    let before = peak_bytes(&supervisor, &handle);
    let text = supervisor
        .request(
            &handle,
            Op::Text,
            serde_json::json!({ "page": 0 }),
            Duration::from_secs(30),
        )
        .expect("text replies");
    let after = peak_bytes(&supervisor, &handle);
    eprintln!(
        "H12 path {OPS} segments ({} KiB on disk): {}; peak +{} MiB",
        pdf.len() >> 10,
        describe(&text.reply),
        (after - before) >> 20
    );
    assert!(matches!(text.reply, Reply::Ok(_)), "{:?}", text.reply);
    assert!(
        after - before < 160 * MIB,
        "a path of {OPS} segments took {} MiB",
        (after - before) >> 20
    );
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

#[test]
fn h13_pieces_all_at_one_place_are_joined_with_their_neighbours_only() {
    let _heavy = heavy();
    let scratch = Scratch::new("h13-pieces");
    let supervisor = scratch.supervisor();
    const PIECES: usize = 6_000;
    let pdf = pieces_bomb(PIECES);
    let handle = start(&scratch, &supervisor, "pieces.pdf", &pdf);
    let before = peak_bytes(&supervisor, &handle);
    let started = Instant::now();
    let text = supervisor
        .request(
            &handle,
            Op::Text,
            serde_json::json!({ "page": 0 }),
            Duration::from_secs(30),
        )
        .expect("text replies");
    let after = peak_bytes(&supervisor, &handle);
    eprintln!(
        "H13 {PIECES} pieces at one place ({} KiB on disk): {} in {} ms; peak +{} MiB",
        pdf.len() >> 10,
        describe(&text.reply),
        started.elapsed().as_millis(),
        (after - before) >> 20
    );
    assert!(matches!(text.reply, Reply::Ok(_)), "{:?}", text.reply);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{} ms",
        started.elapsed().as_millis()
    );
    assert!(
        after - before < 64 * MIB,
        "{PIECES} pieces at one place took {} MiB at the peak: every pair with every pair",
        (after - before) >> 20
    );
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

#[test]
fn h14_find_ranges_are_caret_positions_with_accents_far_down() {
    let scratch = Scratch::new("h14-find");
    let supervisor = scratch.supervisor();
    let handle = start(
        &scratch,
        &supervisor,
        "accents.pdf",
        &accented_lines(60, "target"),
    );
    let found = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "target" }),
    )
    .expect("find");
    let result = ok(&found);
    assert_eq!(result["total"], 2, "{result}");
    let text = page_text(&supervisor, &handle, 0);
    assert!(
        text.matches("target").count() == 2,
        "{} occurrences in the page's text",
        text.matches("target").count()
    );
    let chars: Vec<char> = text.chars().collect();
    for m in result["matches"].as_array().unwrap() {
        let range: Vec<usize> = m["range"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as usize)
            .collect();
        let got: String = chars[range[0]..range[1]].iter().collect();
        assert_eq!(
            got, "target",
            "range {range:?} names {got:?} on page 0: the match must be the exact characters ({m})"
        );
        assert!(
            m["preview"].as_str().unwrap().contains("target"),
            "{}",
            m["preview"]
        );
        let rects = m["rects"].as_array().unwrap();
        assert!(!rects.is_empty(), "{}", m["rects"]);
        for r in rects {
            assert_eq!(r.as_array().unwrap().len(), 4, "{r}");
        }
    }
    eprintln!("H14 matches: {}", result["matches"]);
    supervisor.close(&handle).expect("close");
}

#[test]
fn h3_large_replies_travel_in_the_payload() {
    let scratch = Scratch::new("h3-large");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "many.pdf", &make_pdf(3_000, 0));
    let reopened =
        request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open again");
    let pages = ok(&reopened)["pages"].as_array().unwrap();
    assert_eq!(
        pages.len(),
        3_000,
        "{} pages of sizes in one reply",
        pages.len()
    );
    assert_eq!(ok(&reopened)["exactSizes"], true);
    assert!(
        serde_json::to_vec(&ok(&reopened)["pages"]).unwrap().len() > 65_536,
        "over the old header cap"
    );
    supervisor.close(&handle).expect("close");

    let handle = start(&scratch, &supervisor, "dense.pdf", &make_pdf(1, 60));
    let first = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0 }),
    )
    .expect("text");
    let first = ok(&first);
    assert!(
        first["chars"].as_array().unwrap().len() >= 2_000,
        "{} characters in one reply",
        first["chars"].as_array().unwrap().len()
    );
    assert!(first["next"].is_number(), "{first}");
    let rest = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0, "offset": first["next"] }),
    )
    .expect("text rest");
    assert_eq!(ok(&rest)["offset"], first["next"]);
    assert_eq!(
        ok(&rest)["next"],
        serde_json::Value::Null,
        "{}",
        ok(&rest)["next"]
    );

    let handle = start(&scratch, &supervisor, "words.pdf", &make_pdf(1, 200));
    let layout = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0, "layout": true }),
    )
    .expect("layout");
    let layout = ok(&layout);
    assert!(
        layout["total"]["words"].as_u64().unwrap() > 1_200,
        "{}",
        layout["total"]
    );
    assert_eq!(layout["truncated"], false, "{}", layout["total"]);
    assert_eq!(
        layout["words"].as_array().unwrap().len() as u64,
        layout["total"]["words"].as_u64().unwrap()
    );

    let found = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": ".+", "regex": true }),
    )
    .expect("find regex");
    let found = ok(&found);
    let matches = found["matches"].as_array().unwrap();
    assert!(!matches.is_empty(), "{found}");
    for m in matches {
        let preview = m["preview"].as_str().unwrap();
        assert!(
            preview.chars().count() <= 200 + 2 * 24 + 2,
            "{} chars of preview",
            preview.chars().count()
        );
        assert_eq!(m["previewCut"], true, "a `.+` match is the whole page: {m}");
    }
    eprintln!(
        "H3 regex reply: {} bytes for {} matches",
        serde_json::to_string(found).unwrap().len(),
        matches.len()
    );
    supervisor.close(&handle).expect("close");
}

#[test]
fn m26_a_password_protected_document_reports_encrypted() {
    let scratch = Scratch::new("m26-encrypted");
    let supervisor = scratch.supervisor();
    let handle = spawn_file(&supervisor, &fixture("encrypted-user-pw.pdf"), true).expect("spawn");
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    let result = ok(&opened);
    assert_eq!(result["encrypted"], true, "no password: {result}");
    assert_eq!(result["passwordRejected"], false);
    assert_eq!(result["pageCount"], serde_json::Value::Null);
    let wrong = request(
        &supervisor,
        &handle,
        Op::Open,
        serde_json::json!({ "password": "nope" }),
    )
    .expect("open wrong");
    let wrong = ok(&wrong);
    assert_eq!(wrong["encrypted"], true, "{wrong}");
    assert_eq!(wrong["passwordRejected"], true, "{wrong}");
    let right = request(
        &supervisor,
        &handle,
        Op::Open,
        serde_json::json!({ "password": "pw" }),
    )
    .expect("open right");
    let right = ok(&right);
    assert_eq!(right["pageCount"], 1, "{right}");
    assert_eq!(right["encrypted"], false, "open with its password: {right}");
    assert_eq!(right["wasEncrypted"], true);
    let text = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0 }),
    )
    .expect("text");
    assert!(
        page_text_of(ok(&text)).contains("Secret report"),
        "{}",
        ok(&text)["chars"]
    );
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

fn page_text_of(result: &serde_json::Value) -> String {
    result["chars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["c"].as_str().unwrap())
        .collect()
}

#[test]
fn m27_page_sizes_after_page_500_are_the_pages_own() {
    let scratch = Scratch::new("m27-sizes");
    let supervisor = scratch.supervisor();
    let handle = spawn_file(
        &supervisor,
        &scratch.write("mixed.pdf", &mixed_sizes(500, 100)),
        true,
    )
    .expect("spawn");
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    let result = ok(&opened);
    let pages = result["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 600);
    assert_eq!(result["exactSizes"], true, "{result}");
    assert_eq!(
        (pages[0]["w"].as_f64(), pages[0]["h"].as_f64()),
        (Some(595.0), Some(842.0)),
        "{}",
        pages[0]
    );
    assert_eq!(
        (pages[499]["w"].as_f64(), pages[499]["h"].as_f64()),
        (Some(595.0), Some(842.0)),
        "{}",
        pages[499]
    );
    assert_eq!(
        (pages[500]["w"].as_f64(), pages[500]["h"].as_f64()),
        (Some(612.0), Some(792.0)),
        "page 500 is Letter: {}",
        pages[500]
    );
    assert_eq!(
        (pages[599]["w"].as_f64(), pages[599]["h"].as_f64()),
        (Some(612.0), Some(792.0)),
        "page 599 is Letter: {}",
        pages[599]
    );
    supervisor.close(&handle).expect("close");
}

fn mixed_sizes(pages: usize, letter: usize) -> Vec<u8> {
    let data = b"BT /F1 11 Tf 72 700 Td (a) Tj ET\n";
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut kids = Vec::new();
    for (media, n) in [("[0 0 595 842]", pages), ("[0 0 612 792]", letter)] {
        for _ in 0..n {
            let mut stream = format!("<< /Length {} >>\nstream\n", data.len()).into_bytes();
            stream.extend_from_slice(data);
            stream.extend_from_slice(b"\nendstream");
            objects.push(stream);
            let content_id = objects.len();
            objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox {media} /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>").into_bytes());
            kids.push(objects.len());
        }
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.iter()
            .map(|k| format!("{k} 0 R"))
            .collect::<Vec<_>>()
            .join(" "),
        kids.len()
    )
    .into_bytes();
    scode_pdf::pdfgen::assemble(&objects)
}

#[test]
fn m28_cancel_stops_a_text_extraction_at_once() {
    let scratch = Scratch::new("m28-cancel");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "tj.pdf", &many_tj(450_000));
    std::thread::scope(|scope| {
        let started = Instant::now();
        let text = scope.spawn(|| {
            supervisor
                .request(
                    &handle,
                    Op::Text,
                    serde_json::json!({ "page": 0 }),
                    Duration::from_secs(20),
                )
                .expect("text replies")
        });
        std::thread::sleep(Duration::from_millis(50));
        let cancel_at = Instant::now();
        let cancel = request(
            &supervisor,
            &handle,
            Op::Cancel,
            serde_json::json!({ "gen": 0 }),
        )
        .expect("cancel replies");
        assert!(matches!(cancel.reply, Reply::Ok(_)));
        let text = text.join().expect("text thread");
        let after = cancel_at.elapsed();
        eprintln!(
            "M28 text reply {} ms after cancel ({} ms in total): {}",
            after.as_millis(),
            started.elapsed().as_millis(),
            match &text.reply {
                Reply::Err(f) => format!("{}", f.error.code),
                Reply::Ok(f) => format!("ok {} chars", f.result["total"]),
            }
        );
        assert!(
            matches!(&text.reply, Reply::Err(f) if f.error.code == ErrorCode::Cancelled),
            "a cancelled extraction answers E_CANCELLED: {:?}",
            text.reply
        );
        assert!(
            after < Duration::from_millis(300),
            "{} ms after cancel",
            after.as_millis()
        );
    });
    handle.bump_gen();
    let again = request(&supervisor, &handle, Op::Status, serde_json::json!({})).expect("status");
    assert!(matches!(again.reply, Reply::Ok(_)), "{:?}", again.reply);
    supervisor.close(&handle).expect("close");
}

#[test]
fn m29_a_document_past_the_memory_cap_recovers_without_close() {
    let _heavy = heavy();
    let scratch = Scratch::new("m29-cap");
    let supervisor = scratch.supervisor();
    // why: reader-core keeps 48 pages of text, 11 MiB each at 200,000 glyphs, so 45 of them pass the 512 MiB cap.
    let pdf = dense_pages(60, 200_000);
    let handle = start(&scratch, &supervisor, "cap.pdf", &pdf);
    let mut refused = false;
    for page in 0..60u64 {
        let text = supervisor
            .request(
                &handle,
                Op::Text,
                serde_json::json!({ "page": page }),
                Duration::from_secs(30),
            )
            .expect("text replies");
        eprintln!(
            "M29 text page {page}: {} (live {} MiB)",
            match &text.reply {
                Reply::Ok(f) => format!("ok {} chars", f.result["total"]),
                Reply::Err(f) => format!("{} {}", f.error.code, f.error.message),
            },
            live(&supervisor, &handle) >> 20
        );
        if matches!(&text.reply, Reply::Err(f) if f.error.code == ErrorCode::Cancelled && f.error.message == "memory cap")
        {
            refused = true;
            break;
        }
        assert!(matches!(text.reply, Reply::Ok(_)), "{:?}", text.reply);
    }
    assert!(
        refused,
        "60 pages of 200,000 glyphs never reached the memory cap"
    );
    let mut recovered = false;
    for attempt in 0..5 {
        let text = request(
            &supervisor,
            &handle,
            Op::Text,
            serde_json::json!({ "page": 59 }),
        )
        .expect("text replies");
        eprintln!(
            "M29 after the cap, attempt {attempt}: {} (live {} MiB)",
            match &text.reply {
                Reply::Ok(f) => format!("ok {} chars", f.result["total"]),
                Reply::Err(f) => format!("{} {}", f.error.code, f.error.message),
            },
            live(&supervisor, &handle) >> 20
        );
        if matches!(text.reply, Reply::Ok(_)) {
            recovered = true;
            break;
        }
    }
    assert!(
        recovered,
        "the memory cap must free the caches, not lock the document until close"
    );
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

#[test]
fn m30_a_whole_page_render_over_the_payload_cap_is_refused_before_rendering() {
    let _heavy = heavy();
    let scratch = Scratch::new("m30-render");
    let supervisor = scratch.supervisor();
    let handle = start(
        &scratch,
        &supervisor,
        "big.pdf",
        &flate_page("[0 0 1200 1200]", b"0 0 1 1 rg 0 0 600 600 re f\n"),
    );
    let before = peak_bytes(&supervisor, &handle);
    let rendered = supervisor
        .request(
            &handle,
            Op::Render,
            serde_json::json!({ "page": 0, "scale": 7.0 }),
            Duration::from_secs(30),
        )
        .expect("render replies");
    eprintln!(
        "M30 8400x8400 render: {}; peak +{} MiB",
        describe(&rendered.reply),
        (peak_bytes(&supervisor, &handle) - before) >> 20
    );
    match &rendered.reply {
        Reply::Err(f) => assert_eq!(f.error.code, ErrorCode::Parse, "{f:?}"),
        Reply::Ok(_) => panic!("a 282 MB bitmap cannot travel in a reply"),
    }
    assert!(rendered.pixels.is_empty());
    let after = peak_bytes(&supervisor, &handle);
    assert!(
        after - before < 200 * MIB,
        "render peak {} MiB: refused before rendering",
        (after - before) >> 20
    );
    active(&supervisor, &handle);
    let tile = request(&supervisor, &handle, Op::Render, serde_json::json!({ "page": 0, "scale": 7.0, "tile": { "x": 0, "y": 0, "w": 512, "h": 512 } })).expect("tile");
    assert_eq!(tile.pixel_header().map(|h| (h.w, h.h)), Some((512, 512)));
    supervisor.close(&handle).expect("close");
}

#[test]
fn low_find_cursor_past_the_end_is_a_parse_error_not_a_panic() {
    let scratch = Scratch::new("low-cursor");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "doc.pdf", &make_pdf(2, 5));
    request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph" }),
    )
    .expect("find");
    let past = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph", "cursor": 10_000_000 }),
    )
    .expect("replies");
    assert_eq!(error(&past).code, ErrorCode::Parse, "{:?}", past.reply);
    let at_end = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph", "cursor": 10 }),
    )
    .expect("replies");
    match &at_end.reply {
        Reply::Ok(f) => assert_eq!(
            f.result["matches"].as_array().unwrap().len(),
            0,
            "{}",
            f.result
        ),
        Reply::Err(f) => assert_eq!(f.error.code, ErrorCode::Parse),
    }
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

#[test]
fn low_find_cursor_with_other_options_is_refused() {
    let scratch = Scratch::new("low-options");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "doc.pdf", &make_pdf(4, 5));
    let cased = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3", "case": true }),
    )
    .expect("find");
    assert_eq!(
        ok(&cased)["total"],
        0,
        "case-sensitive: nothing in lower-case text"
    );
    let mixed = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3", "cursor": 0 }),
    )
    .expect("cursor");
    assert!(
        matches!(&mixed.reply, Reply::Err(f) if f.error.code == ErrorCode::Parse),
        "a cursor with other options: {:?}",
        mixed.reply
    );
    let regex = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3", "case": true, "regex": true, "cursor": 0 }),
    )
    .expect("cursor");
    assert!(
        matches!(&regex.reply, Reply::Err(f) if f.error.code == ErrorCode::Parse),
        "{:?}",
        regex.reply
    );
    let same = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3", "case": true, "cursor": 0 }),
    )
    .expect("cursor");
    assert!(
        matches!(same.reply, Reply::Ok(_)),
        "the same options continue the session: {:?}",
        same.reply
    );
    let insensitive = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3" }),
    )
    .expect("find icase");
    assert_eq!(ok(&insensitive)["total"], 4);
    supervisor.close(&handle).expect("close");
}

#[test]
fn low_export_without_pages_over_max_pages_is_refused_at_once() {
    let scratch = Scratch::new("low-export");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "many.pdf", &make_pdf(20_001, 0));
    let started = Instant::now();
    let exported = supervisor
        .request(
            &handle,
            Op::Export,
            serde_json::json!({ "format": "text" }),
            Duration::from_secs(10),
        )
        .expect("export replies");
    assert_eq!(
        error(&exported).code,
        ErrorCode::Parse,
        "{:?}",
        exported.reply
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{} ms",
        started.elapsed().as_millis()
    );
    let named = request(
        &supervisor,
        &handle,
        Op::Export,
        serde_json::json!({ "pages": [0, 1, 20_000] }),
    )
    .expect("export named");
    let named = ok(&named);
    assert!(
        named["text"].as_str().unwrap().contains(&heading(20_000)),
        "{}",
        named["text"]
    );
    active(&supervisor, &handle);
    supervisor.close(&handle).expect("close");
}

#[test]
fn low_text_extraction_does_not_plan_ocr_for_a_page_of_images() {
    let scratch = Scratch::new("low-ocr");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "images.pdf", &many_images(50_000));
    let started = Instant::now();
    let text = supervisor
        .request(
            &handle,
            Op::Text,
            serde_json::json!({ "page": 0 }),
            Duration::from_secs(30),
        )
        .expect("text replies");
    let ms = started.elapsed().as_millis();
    eprintln!(
        "LOW OCR 50,000 images: text {ms} ms: {}",
        describe(&text.reply)
    );
    assert!(matches!(text.reply, Reply::Ok(_)), "{:?}", text.reply);
    assert!(
        ms < 1_000,
        "OCR planning walked every image against every image: {ms} ms"
    );
    supervisor.close(&handle).expect("close");
}

#[test]
fn the_text_layer_says_when_the_engine_cut_it() {
    let scratch = Scratch::new("truncated");
    let supervisor = scratch.supervisor();
    let handle = start(&scratch, &supervisor, "small.pdf", &make_pdf(1, 5));
    let text = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0 }),
    )
    .expect("text");
    assert_eq!(ok(&text)["truncated"], false);
    let selected = request(
        &supervisor,
        &handle,
        Op::Custom("select".into()),
        serde_json::json!({ "page": 0, "rect": [0, 0, 612, 792] }),
    )
    .expect("select");
    assert_eq!(ok(&selected)["textTruncated"], false);
    supervisor.close(&handle).expect("close");
}
