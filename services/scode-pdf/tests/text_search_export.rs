//! Text geometry, selection, paged search and Markdown export on generated documents.

mod common;

use common::*;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::ServiceHandle;

const PARAGRAPHS: usize = 12;

fn open(
    scratch: &Scratch,
    supervisor: &scode_service::supervisor::Supervisor,
    pages: usize,
    paragraphs: usize,
) -> ServiceHandle {
    let path = scratch.write("doc.pdf", &make_pdf(pages, paragraphs));
    let handle = spawn_file(supervisor, &path, true).expect("spawn");
    let opened = request(supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    let result = ok(&opened);
    assert_eq!(result["pageCount"], pages as u64);
    assert_eq!(result["pages"].as_array().map(Vec::len), Some(pages));
    assert_eq!(result["pages"][0]["w"], 612.0);
    assert_eq!(result["pages"][0]["h"], 792.0);
    assert_eq!(result["encrypted"], false);
    assert!(result["info"]["pdfVersion"].is_string());
    handle
}

#[test]
fn text_geometry_quads_and_select_in_reading_order() {
    let scratch = Scratch::new("text-geom");
    let supervisor = scratch.supervisor();
    // why: CHARS_PER_REPLY is 2,000 and this document has about 900 characters with 12 paragraphs.
    let handle = open(&scratch, &supervisor, 2, 60);
    let text = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0 }),
    )
    .expect("text");
    let result = ok(&text);
    let chars = result["chars"].as_array().expect("chars");
    let joined: String = chars.iter().map(|c| c["c"].as_str().unwrap()).collect();
    assert!(joined.starts_with(&heading(0)), "{joined:?}");
    assert!(joined.contains("Page 1 paragraph 1"), "{joined:?}");
    let h = &chars[0];
    assert_eq!(h["c"], "1");
    assert_eq!(h["i"], 0);
    let quad: Vec<f64> = h["quad"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(quad.len(), 8);
    assert!(quad.iter().all(|v| v.is_finite()));
    assert!(
        (65.0..=80.0).contains(&quad[0]) && (80.0..=110.0).contains(&quad[1]),
        "the heading's first glyph at the left margin, a seventh down: {quad:?}"
    );
    assert!(
        quad[2] > quad[0] && (quad[5] - quad[1]).abs() < 30.0 && (quad[7] - quad[1]) < 30.0,
        "a glyph-sized box: {quad:?}"
    );
    let alpha = chars
        .iter()
        .find(|c| c["c"] == "A")
        .expect("the heading's first letter");
    let aq: Vec<f64> = alpha["quad"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert!(
        (85.0..=115.0).contains(&aq[0]) && (80.0..=110.0).contains(&aq[1]),
        "A after the number, a seventh of the way down: {aq:?}"
    );
    assert!(h["size"].as_f64().unwrap() > 15.0, "heading size");
    let body = chars.iter().find(|c| c["c"] == "P").expect("body text");
    let bq: Vec<f64> = body["quad"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert!(bq[1] > 115.0, "the body starts below the heading: {bq:?}");
    assert!(
        body["size"].as_f64().unwrap() < h["size"].as_f64().unwrap(),
        "body text is smaller than the heading"
    );
    assert!(result["next"].is_number(), "more characters follow");
    let rest = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0, "offset": result["next"] }),
    )
    .expect("text rest");
    let result2 = ok(&rest);
    assert_eq!(result2["offset"], result["next"]);
    assert_eq!(result2["total"], result["total"]);
    let layout = request(
        &supervisor,
        &handle,
        Op::Text,
        serde_json::json!({ "page": 0, "layout": true }),
    )
    .expect("layout");
    let layout = ok(&layout);
    assert!(
        layout["words"].as_array().unwrap().len() >= 20,
        "{}",
        layout["words"]
    );
    assert!(layout["lines"].as_array().unwrap().len() >= PARAGRAPHS);
    assert_eq!(layout["truncated"], false);

    let selected = request(
        &supervisor,
        &handle,
        Op::Custom("select".into()),
        serde_json::json!({ "page": 0, "rect": [50, 95, 600, 125] }),
    )
    .expect("select heading");
    let selected = ok(&selected);
    assert_eq!(selected["text"], heading(0), "{selected}");
    assert!(selected["chars"].as_u64().unwrap() >= 7);
    let body = request(
        &supervisor,
        &handle,
        Op::Custom("select".into()),
        serde_json::json!({ "page": 0, "rect": [50, 118, 600, 136] }),
    )
    .expect("select body");
    let body = ok(&body);
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .starts_with("Page 1 paragraph 1"),
        "{body}"
    );
    let nothing = request(
        &supervisor,
        &handle,
        Op::Custom("select".into()),
        serde_json::json!({ "page": 0, "rect": [0, 0, 40, 40] }),
    )
    .expect("select nothing");
    assert_eq!(ok(&nothing)["text"], "");
    assert_eq!(ok(&nothing)["range"], serde_json::Value::Null);
    supervisor.close(&handle).expect("close");
}

#[test]
fn find_pages_through_matches_with_cursors_and_respects_max() {
    let scratch = Scratch::new("text-find");
    let supervisor = scratch.supervisor();
    let handle = open(&scratch, &supervisor, 300, PARAGRAPHS);
    let first = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph 3" }),
    )
    .expect("find");
    let first = ok(&first).clone();
    assert_eq!(first["total"], 300);
    assert_eq!(first["truncated"], false);
    assert_eq!(first["matches"].as_array().unwrap().len(), 100);
    let m = &first["matches"][0];
    assert_eq!(m["page"], 0);
    let range = m["range"].as_array().unwrap();
    assert!(range[0].as_u64() < range[1].as_u64());
    assert!(
        m["preview"].as_str().unwrap().contains("paragraph 3"),
        "{m}"
    );
    let mut collected = 100;
    let mut cursor = first["next"].as_u64();
    let mut pages_of_matches = 1;
    while let Some(c) = cursor {
        let more = request(
            &supervisor,
            &handle,
            Op::Find,
            serde_json::json!({ "query": "paragraph 3", "cursor": c }),
        )
        .expect("find more");
        let more = ok(&more);
        assert_eq!(more["total"], 300);
        let n = more["matches"].as_array().unwrap().len();
        assert!(n > 0);
        assert_eq!(more["matches"][0]["page"], c, "matches come in page order");
        collected += n;
        pages_of_matches += 1;
        cursor = more["next"].as_u64();
    }
    assert_eq!(collected, 300);
    assert!(pages_of_matches >= 3, "{pages_of_matches} replies");

    let capped = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph 3", "max": 150 }),
    )
    .expect("find capped");
    let capped = ok(&capped);
    assert_eq!(capped["total"], 150, "total <= max");
    assert_eq!(capped["found"], 300);
    assert_eq!(capped["truncated"], true);
    assert_eq!(capped["matches"].as_array().unwrap().len(), 100);

    let case = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3", "case": true }),
    )
    .expect("find case");
    assert_eq!(
        ok(&case)["total"],
        0,
        "case-sensitive finds nothing in lower-case text"
    );
    let insensitive = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "PARAGRAPH 3" }),
    )
    .expect("find icase");
    assert_eq!(ok(&insensitive)["total"], 300);
    let regex = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "paragraph 1[0-2]", "regex": true }),
    )
    .expect("find regex");
    assert_eq!(ok(&regex)["total"], 900, "three paragraphs per page");
    let stale = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "query": "other", "cursor": 100 }),
    )
    .expect("find stale");
    assert!(matches!(stale.reply, Reply::Err(f) if f.error.code == scode_proto::ErrorCode::Parse));
    let status = request(&supervisor, &handle, Op::Status, serde_json::json!({})).expect("status");
    eprintln!("STATUS after 300-page search: {}", ok(&status)["memtag"]);
    supervisor.close(&handle).expect("close");
}

#[test]
fn export_yields_markdown_with_the_headings_in_pages() {
    let scratch = Scratch::new("text-export");
    let supervisor = scratch.supervisor();
    let handle = open(&scratch, &supervisor, 300, PARAGRAPHS);
    let started = std::time::Instant::now();
    let mut text = String::new();
    let mut cursor: Option<u64> = None;
    let mut replies = 0;
    let mut first: Option<serde_json::Value> = None;
    loop {
        let params = match cursor {
            Some(c) => serde_json::json!({ "cursor": c }),
            None => serde_json::json!({ "format": "markdown" }),
        };
        let exported = request(&supervisor, &handle, Op::Export, params).expect("export");
        let result = ok(&exported).clone();
        let chunk = result["text"].as_str().unwrap();
        assert!(chunk.len() <= 512 * 1024, "chunk over the budget");
        text.push_str(chunk);
        replies += 1;
        if first.is_none() {
            first = Some(result.clone());
        }
        cursor = result["next"].as_u64();
        if cursor.is_none() {
            break;
        }
    }
    assert!(
        replies >= 1,
        "{replies} replies for 300 pages: one 512 KiB chunk holds them all"
    );
    let first = first.unwrap();
    eprintln!("EXPORT head: {}", &text[..text.len().min(700)]);
    assert!(
        first["blocks"]["headings"].as_u64().unwrap() >= 300,
        "{}",
        first["blocks"]
    );
    eprintln!(
        "EXPORT 300 pages: {} bytes, {} replies, first reply ms {}",
        text.len(),
        replies,
        first["ms"]
    );
    assert_eq!(first["failedPages"], serde_json::json!([]));
    let headings = text.lines().filter(|l| l.starts_with("# ")).count();
    assert!(
        headings >= 300,
        "{headings} markdown headings in {replies} replies"
    );
    assert!(
        text.contains("Page 300 paragraph 12"),
        "the last page is there ({} ms)",
        started.elapsed().as_millis()
    );
    assert!(
        text.contains(&format!("# {}", heading(0))),
        "markdown heading line:\n{}",
        &text[..text.len().min(400)]
    );
    eprintln!(
        "EXPORT 40 pages: {} bytes in {replies} replies; head: {:?}",
        text.len(),
        &text[..text.len().min(300)]
    );
    let subset = request(
        &supervisor,
        &handle,
        Op::Export,
        serde_json::json!({ "pages": [1, 2], "format": "text" }),
    )
    .expect("export text");
    let subset = ok(&subset);
    let subset_text = subset["text"].as_str().unwrap();
    assert!(
        subset_text.contains(&heading(1)) && subset_text.contains(&heading(2)),
        "{subset_text}"
    );
    assert!(
        !subset_text.contains(&heading(0)) && !subset_text.contains(&heading(3)),
        "only the two pages asked for: {subset_text}"
    );
    let outline =
        request(&supervisor, &handle, Op::Outline, serde_json::json!({})).expect("outline");
    assert_eq!(
        ok(&outline)["items"],
        serde_json::json!([]),
        "an untagged generated PDF has no outline"
    );
    supervisor.close(&handle).expect("close");
}
