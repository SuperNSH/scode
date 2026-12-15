mod alloc_tracker;

#[global_allocator]
static GLOBAL: alloc_tracker::CountingAllocator = alloc_tracker::CountingAllocator;

use std::hint::black_box;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use scode_app::{
    App, AppConfig, AppEvent, DocHandle, EditOrigin, FindCase, FindQuery,
    ProjectHandle, ReplaceScope, TrustDecision,
};
use scode_proto::{ByteRange, DocId, LineCol, TextEdit};

fn flush() {
    let _ = std::io::stdout().flush();
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn pct_us(mut v: Vec<Duration>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort();
    let idx = ((p * (v.len() - 1) as f64).round()) as usize;
    us(v[idx.min(v.len() - 1)])
}

fn bench<F: FnMut() -> u64>(name: &str, iters: usize, warmup: usize, mut f: F) {
    for _ in 0..warmup {
        black_box(f());
    }
    let snap = alloc_tracker::snapshot();
    let mut ts: Vec<Duration> = Vec::with_capacity(iters);
    let mut sink: u64 = 0;
    for _ in 0..iters {
        let t = Instant::now();
        sink = sink.wrapping_add(f());
        ts.push(t.elapsed());
    }
    let d = snap.elapsed_since();
    let n = iters as f64;
    println!(
        "BENCH {} n={} p50_us={:.1} p95_us={:.1} min_us={:.1} allocs_op={:.2} bytes_op={:.1} sink={}",
        name,
        iters,
        pct_us(ts.clone(), 0.50),
        pct_us(ts.clone(), 0.95),
        pct_us(ts, 0.0),
        d.alloc_count as f64 / n,
        d.bytes_allocated as f64 / n,
        sink
    );
    flush();
}

fn ctx_switches() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
            return rest.trim().parse().unwrap_or(0);
        }
    }
    0
}

fn io_write_bytes() -> u64 {
    let s = std::fs::read_to_string("/proc/self/io").unwrap_or_default();
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("write_bytes:") {
            return rest.trim().parse().unwrap_or(0);
        }
    }
    0
}

fn scratch() -> PathBuf {
    std::env::var_os("SCRATCH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap()).join("cache/w29-perf-app")
        })
}

fn text_10k() -> String {
    let mut s = String::with_capacity(520_000);
    for i in 0..10_000 {
        s.push_str(&format!(
            "fn function_{i}() -> i32 {{ let value = {i}; value }}\n"
        ));
    }
    s
}

fn text_10mb() -> String {
    let mut s = String::with_capacity((10 << 20) + 4096);
    let mut i = 0usize;
    while s.len() < (10 << 20) {
        if i % 100 == 0 {
            s.push_str("line with needle12345 here in this text\n");
        } else {
            s.push_str("filler line of ordinary text content here\n");
        }
        i += 1;
    }
    s
}

fn write_file(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn drain_until_empty(app: &App, deadline: Duration) {
    let end = Instant::now() + deadline;
    let mut empties = 0;
    while Instant::now() < end {
        let ev = app.poll_events(Duration::from_millis(5));
        if ev.is_empty() {
            empties += 1;
            if empties >= 3 {
                return;
            }
        } else {
            empties = 0;
        }
    }
}

fn wait_index_complete(app: &App, deadline: Duration) -> (bool, usize) {
    let end = Instant::now() + deadline;
    let mut files = 0usize;
    while Instant::now() < end {
        let ev = app.poll_events(Duration::from_millis(50));
        for e in &ev {
            if let AppEvent::IndexReady {
                complete, files: f, ..
            } = e
            {
                files = *f;
                if *complete {
                    return (true, files);
                }
            }
        }
    }
    (false, files)
}

type EditSet = Vec<TextEdit>;

fn v0(pre_text: &str, edits: &[TextEdit]) -> scode_proto::ScodeResult<Vec<scode_syntax::InputEdit>> {
    let mut evolving = pre_text.to_string();
    let mut shift_utf16: i64 = 0;
    let mut out: Vec<scode_syntax::InputEdit> = Vec::new();
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let start16 = i64::from(edit.start_utf16)
            .checked_add(shift_utf16)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit offset overflow",
                )
            })?;
        let end16 = i64::from(edit.end_utf16)
            .checked_add(shift_utf16)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit offset overflow",
                )
            })?;
        let start_byte = scode_doc::utf16_to_byte_in_str(&evolving, start16)?;
        let end_byte = scode_doc::utf16_to_byte_in_str(&evolving, end16)?;
        let range = ByteRange {
            start: u32::try_from(start_byte).map_err(|_| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit byte offset overflow",
                )
            })?,
            end: u32::try_from(end_byte).map_err(|_| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit byte offset overflow",
                )
            })?,
        };
        out.push(scode_syntax::input_edit(&evolving, range, &edit.new_text)?);
        evolving.replace_range(start_byte..end_byte, &edit.new_text);
        let new16 = i64::try_from(edit.new_text.encode_utf16().count()).unwrap_or(i64::MAX);
        let old16 = i64::from(edit.end_utf16) - i64::from(edit.start_utf16);
        shift_utf16 = shift_utf16.saturating_add(new16.saturating_sub(old16));
    }
    Ok(out)
}

fn v1(mut evolving: String, edits: &[TextEdit]) -> scode_proto::ScodeResult<Vec<scode_syntax::InputEdit>> {
    let mut shift_utf16: i64 = 0;
    let mut out: Vec<scode_syntax::InputEdit> = Vec::new();
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let start16 = i64::from(edit.start_utf16)
            .checked_add(shift_utf16)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit offset overflow",
                )
            })?;
        let end16 = i64::from(edit.end_utf16)
            .checked_add(shift_utf16)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit offset overflow",
                )
            })?;
        let start_byte = scode_doc::utf16_to_byte_in_str(&evolving, start16)?;
        let end_byte = scode_doc::utf16_to_byte_in_str(&evolving, end16)?;
        let range = ByteRange {
            start: u32::try_from(start_byte).map_err(|_| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit byte offset overflow",
                )
            })?,
            end: u32::try_from(end_byte).map_err(|_| {
                scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Parse,
                    "syntax edit byte offset overflow",
                )
            })?,
        };
        out.push(scode_syntax::input_edit(&evolving, range, &edit.new_text)?);
        evolving.replace_range(start_byte..end_byte, &edit.new_text);
        let new16 = i64::try_from(edit.new_text.encode_utf16().count()).unwrap_or(i64::MAX);
        let old16 = i64::from(edit.end_utf16) - i64::from(edit.start_utf16);
        shift_utf16 = shift_utf16.saturating_add(new16.saturating_sub(old16));
    }
    Ok(out)
}

fn count_nl(s: &str) -> usize {
    memchr::memchr_iter(b'\n', s.as_bytes()).count()
}

fn point_at(
    pre: &str,
    off: usize,
    seg_start: usize,
    byte_shift: i64,
    row_shift: i64,
    last_nl_before_seg: Option<i64>,
) -> tree_sitter::Point {
    let row = (count_nl(&pre[..off]) as i64 + row_shift).max(0) as usize;
    let column = match memchr::memrchr(b'\n', &pre[seg_start..off].as_bytes()) {
        Some(rel) => off - (seg_start + rel) - 1,
        None => {
            let ev = off as i64 + byte_shift;
            let from = last_nl_before_seg.map(|p| p + 1).unwrap_or(0);
            (ev - from).max(0) as usize
        }
    };
    tree_sitter::Point { row, column }
}

fn advance_point(start: tree_sitter::Point, inserted: &str) -> tree_sitter::Point {
    let mut point = start;
    for ch in inserted.chars() {
        if ch == '\n' {
            point.row += 1;
            point.column = 0;
        } else {
            point.column += ch.len_utf8();
        }
    }
    point
}

fn v3(pre: &str, edits: &[TextEdit]) -> scode_proto::ScodeResult<Vec<scode_syntax::InputEdit>> {
    let mut out: Vec<scode_syntax::InputEdit> = Vec::new();
    let mut byte_shift: i64 = 0;
    let mut row_shift: i64 = 0;
    let mut seg_start: usize = 0;
    let mut last_nl_before_seg: Option<i64> = None;
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let pre_start = scode_doc::utf16_to_byte_in_str(pre, edit.start_utf16 as usize)?;
        let pre_end = scode_doc::utf16_to_byte_in_str(pre, edit.end_utf16 as usize)?;
        let start_position = point_at(
            pre,
            pre_start,
            seg_start,
            byte_shift,
            row_shift,
            last_nl_before_seg,
        );
        let old_end_position = point_at(
            pre,
            pre_end,
            seg_start,
            byte_shift,
            row_shift,
            last_nl_before_seg,
        );
        let last_nl_before_start: Option<i64> =
            match memchr::memrchr(b'\n', &pre[seg_start..pre_start].as_bytes()) {
                Some(rel) => Some((seg_start + rel) as i64 + byte_shift),
                None => last_nl_before_seg,
            };
        let new_end_position = advance_point(start_position, &edit.new_text);
        let ev_start = (pre_start as i64 + byte_shift).max(0) as usize;
        let ev_end = (pre_end as i64 + byte_shift).max(0) as usize;
        out.push(scode_syntax::InputEdit {
            start_byte: ev_start,
            old_end_byte: ev_end,
            new_end_byte: ev_start + edit.new_text.len(),
            start_position,
            old_end_position,
            new_end_position,
        });
        let removed_nl = count_nl(&pre[pre_start..pre_end]);
        let inserted_nl = count_nl(&edit.new_text);
        row_shift += inserted_nl as i64 - removed_nl as i64;
        byte_shift += edit.new_text.len() as i64 - (pre_end - pre_start) as i64;
        last_nl_before_seg = match memchr::memrchr(b'\n', edit.new_text.as_bytes()) {
            Some(rel) => Some(ev_start as i64 + rel as i64),
            None => last_nl_before_start,
        };
        seg_start = pre_end;
    }
    Ok(out)
}

struct Utf16Cursor<'a> {
    iter: std::str::CharIndices<'a>,
    next: Option<(usize, char)>,
    utf16_pos: usize,
    pre_len: usize,
}

impl<'a> Utf16Cursor<'a> {
    fn new(text: &'a str) -> Self {
        let mut iter = text.char_indices();
        let next = iter.next();
        Self {
            iter,
            next,
            utf16_pos: 0,
            pre_len: text.len(),
        }
    }
    fn byte_at(&mut self, target: usize) -> scode_proto::ScodeResult<usize> {
        while self.utf16_pos < target {
            match self.next {
                Some((_, ch)) => {
                    self.utf16_pos += ch.len_utf16();
                    self.next = self.iter.next();
                }
                None => {
                    return Err(scode_proto::ScodeError::new(
                        scode_proto::ErrorCode::Parse,
                        "utf16 offset beyond text",
                    ));
                }
            }
        }
        if self.utf16_pos != target {
            return Err(scode_proto::ScodeError::new(
                scode_proto::ErrorCode::Parse,
                "utf16 offset splits surrogate",
            ));
        }
        Ok(match self.next {
            Some((b, _)) => b,
            None => self.pre_len,
        })
    }
}

fn v4(pre: &str, edits: &[TextEdit]) -> scode_proto::ScodeResult<Vec<scode_syntax::InputEdit>> {
    let mut out: Vec<scode_syntax::InputEdit> = Vec::new();
    let mut byte_shift: i64 = 0;
    let mut row_shift: i64 = 0;
    let mut seg_start: usize = 0;
    let mut last_nl_before_seg: Option<i64> = None;
    let mut cur = Utf16Cursor::new(pre);
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let pre_start = cur.byte_at(edit.start_utf16 as usize)?;
        let pre_end = cur.byte_at(edit.end_utf16 as usize)?;
        let start_position = point_at(
            pre,
            pre_start,
            seg_start,
            byte_shift,
            row_shift,
            last_nl_before_seg,
        );
        let old_end_position = point_at(
            pre,
            pre_end,
            seg_start,
            byte_shift,
            row_shift,
            last_nl_before_seg,
        );
        let last_nl_before_start: Option<i64> =
            match memchr::memrchr(b'\n', &pre[seg_start..pre_start].as_bytes()) {
                Some(rel) => Some((seg_start + rel) as i64 + byte_shift),
                None => last_nl_before_seg,
            };
        let new_end_position = advance_point(start_position, &edit.new_text);
        let ev_start = (pre_start as i64 + byte_shift).max(0) as usize;
        let ev_end = (pre_end as i64 + byte_shift).max(0) as usize;
        out.push(scode_syntax::InputEdit {
            start_byte: ev_start,
            old_end_byte: ev_end,
            new_end_byte: ev_start + edit.new_text.len(),
            start_position,
            old_end_position,
            new_end_position,
        });
        let removed_nl = count_nl(&pre[pre_start..pre_end]);
        let inserted_nl = count_nl(&edit.new_text);
        row_shift += inserted_nl as i64 - removed_nl as i64;
        byte_shift += edit.new_text.len() as i64 - (pre_end - pre_start) as i64;
        last_nl_before_seg = match memchr::memrchr(b'\n', edit.new_text.as_bytes()) {
            Some(rel) => Some(ev_start as i64 + rel as i64),
            None => last_nl_before_start,
        };
        seg_start = pre_end;
    }
    Ok(out)
}

fn u16len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

fn find_inc(text: &str, re: &regex::Regex) -> Vec<(u32, u32, u32, u32, u32, u32)> {
    let mut out = Vec::new();
    let mut cursor_byte = 0usize;
    let mut cursor16 = 0usize;
    let mut line: u32 = 0;
    let mut line_start16 = 0usize;
    for cap in re.captures_iter(text) {
        let m = match cap.get(0) {
            Some(m) => m,
            None => continue,
        };
        let s = m.start();
        let e = m.end();
        let seg = &text[cursor_byte..s];
        let nls = count_nl(seg);
        let s16 = cursor16 + u16len(seg);
        if nls > 0 {
            let rel = memchr::memrchr(b'\n', seg.as_bytes()).unwrap();
            line += nls as u32;
            line_start16 = cursor16 + u16len(&seg[..=rel]);
        }
        let scol16 = s16 - line_start16;
        let mt = m.as_str();
        let m16 = u16len(mt);
        let (eline, ecol16) = match memchr::memrchr(b'\n', mt.as_bytes()) {
            Some(rel) => (line + count_nl(mt) as u32, u16len(&mt[rel + 1..])),
            None => (line, scol16 + m16),
        };
        out.push((
            s16 as u32,
            (s16 + m16) as u32,
            line,
            scol16 as u32,
            eline,
            ecol16 as u32,
        ));
        let seg2 = &text[s..e];
        let nls2 = count_nl(seg2);
        if nls2 > 0 {
            let rel = memchr::memrchr(b'\n', seg2.as_bytes()).unwrap();
            line += nls2 as u32;
            line_start16 = s16 + u16len(&seg2[..=rel]);
        }
        cursor_byte = e;
        cursor16 = s16 + m16;
    }
    out
}
fn lcg(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state >> 33
}

fn diff_test() {
    let pieces = [
        "alpha ",
        "beta\n",
        "fn x() { return 1; }\n",
        "lambda ",
        "emoji \n",
        "value = 42;\n",
        "no_newline_tail",
        "tab\tcol\n",
        "greek\n",
    ];
    let new_pool = ["x", "\n", "x\ny\n", "", "zz", "  ", "line\nline\n", "end"];
    let mut st: u64 = 0x1234_5678_9abc_def;
    let mut pass = 0usize;
    let mut fail = 0usize;
    for case in 0..300usize {
        let mut text = String::new();
        let nlines = 1 + (lcg(&mut st) % 30) as usize;
        for _ in 0..nlines {
            text.push_str(pieces[(lcg(&mut st) as usize) % pieces.len()]);
        }
        let mut positions: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        positions.push(text.len());
        positions.sort_unstable();
        positions.dedup();
        let nedits = 1 + (lcg(&mut st) % 4) as usize;
        let mut chosen: Vec<usize> = Vec::new();
        for _ in 0..nedits * 2 {
            chosen.push(positions[(lcg(&mut st) as usize) % positions.len()]);
        }
        chosen.sort_unstable();
        chosen.dedup();
        if chosen.len() < 2 {
            chosen = vec![0, text.len()];
        }
        let utf16_of = |b: usize| text[..b].encode_utf16().count() as u32;
        let mut edits: EditSet = Vec::new();
        let mut i = 0usize;
        while i + 1 < chosen.len() {
            let nt = new_pool[(lcg(&mut st) as usize) % new_pool.len()];
            edits.push(TextEdit {
                start_utf16: utf16_of(chosen[i]),
                end_utf16: utf16_of(chosen[i + 1]),
                new_text: nt.into(),
            });
            i += 2;
        }
        if edits.is_empty() {
            let mid = positions[positions.len() / 2];
            edits.push(TextEdit {
                start_utf16: utf16_of(mid),
                end_utf16: utf16_of(mid),
                new_text: "ins\n".into(),
            });
        }
        let r0 = v0(&text, &edits);
        let r1 = v1(text.clone(), &edits);
        let r3 = v3(&text, &edits);
        let r4 = v4(&text, &edits);
        let s0 = format!("{:?}", r0);
        let s1 = format!("{:?}", r1);
        let s3 = format!("{:?}", r3);
        let s4 = format!("{:?}", r4);
        if s0 == s1 && s0 == s3 && s0 == s4 {
            pass += 1;
        } else {
            fail += 1;
            if fail <= 3 {
                println!("DIFFFAIL case={} text={:?} edits={:?}", case, text, edits);
                println!("  v0={}", s0);
                println!("  v3={}", s3);
            }
        }
    }
    println!("DIFFTEST pass={} fail={}", pass, fail);
    flush();
}

fn hash_bench() {
    let n: u64 = 10_000;
    let mut st: u64 = 0xdead_beef_cafe;
    let mut keys: Vec<u64> = (1..=n).collect();
    for i in (1..keys.len()).rev() {
        let j = (lcg(&mut st) as usize) % (i + 1);
        keys.swap(i, j);
    }
    let queries: Vec<u64> = (0..200_000)
        .map(|_| keys[(lcg(&mut st) as usize) % keys.len()])
        .collect();
    let mut sip: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
    for k in keys.iter().take(10_000) {
        sip.insert(*k, *k);
    }
    let mut fx: rustc_hash::FxHashMap<u64, u64> = rustc_hash::FxHashMap::default();
    for k in keys.iter().take(10_000) {
        fx.insert(*k, *k);
    }
    let mut ah: ahash::AHashMap<u64, u64> = ahash::AHashMap::default();
    for k in keys.iter().take(10_000) {
        ah.insert(*k, *k);
    }
    let run = |name: &str, get: &dyn Fn(u64) -> u64| {
        let mut s: u64 = 0;
        for q in &queries {
            s = s.wrapping_add(get(*q));
        }
        let t = Instant::now();
        let mut sum: u64 = 0;
        for q in &queries {
            sum = sum.wrapping_add(get(*q));
        }
        let dt = t.elapsed();
        println!(
            "HASH {} get_ns_op={:.2} sum={} sink_prep={}",
            name,
            dt.as_secs_f64() * 1e9 / queries.len() as f64,
            sum,
            s
        );
        flush();
    };
    run("siphash_std", &|q| sip.get(&q).copied().unwrap_or(0));
    run("fxhash_rustc", &|q| fx.get(&q).copied().unwrap_or(0));
    run("ahash", &|q| ah.get(&q).copied().unwrap_or(0));
}

fn sync_mode() {
    diff_test();
    hash_bench();
    let base = scratch();
    let proj = base.join("fix10k/proj");
    let text = text_10k();
    println!("FIXTURE text10k_bytes={} lines=10000", text.len());
    write_file(&proj.join("src/big.rs"), &text);
    let storage = base.join("fix10k/storage");
    std::fs::create_dir_all(&storage).unwrap();
    let app = App::new(AppConfig::with_storage_root(storage)).unwrap();
    let project: ProjectHandle = app
        .open_project(&proj, TrustDecision::Untrusted)
        .unwrap();
    let doc: DocHandle = app.open_document(project, &proj.join("src/big.rs")).unwrap();
    let edit_byte = text.find("value = 5000").unwrap() + 8;
    let mut other = text.clone();
    let orig_byte = other.as_bytes()[edit_byte];
    let repl = if orig_byte == b'a' { "b" } else { "a" };
    other.replace_range(edit_byte..edit_byte + 1, repl);
    let variants = [text.clone(), other];
    let brace_at = {
        let s = text.find("fn function_5000()").unwrap();
        s + text[s..].find('{').unwrap()
    };
    println!(
        "FIXTURE edit_byte={} brace_byte={} text_bytes={}",
        edit_byte,
        brace_at,
        text.len()
    );
    flush();

    let mut tog = false;
    bench("document_edited_10k", 50, 3, || {
        tog = !tog;
        let d = app
            .document_edited(doc, &variants[usize::from(tog)])
            .unwrap();
        u64::from(d.is_some())
    });

    let mut tog2 = false;
    bench("apply_edits_1char_10k", 50, 3, || {
        tog2 = !tog2;
        let nt: &str = if tog2 { &variants[1][edit_byte..edit_byte + 1] } else { &variants[0][edit_byte..edit_byte + 1] };
        let e = TextEdit {
            start_utf16: edit_byte as u32,
            end_utf16: edit_byte as u32 + 1,
            new_text: nt.into(),
        };
        let applied = app
            .apply_edits(doc, &[e], EditOrigin::Programmatic)
            .unwrap();
        applied.len() as u64
    });

    let mut tog3 = false;
    bench("edit_plus_highlight_10k", 50, 3, || {
        tog3 = !tog3;
        app.document_edited(doc, &variants[usize::from(tog3)]).unwrap();
        let b = app
            .highlight(
                doc,
                ByteRange {
                    start: (edit_byte.saturating_sub(500)) as u32,
                    end: edit_byte as u32 + 500,
                },
                Duration::from_millis(25),
            )
            .unwrap();
        b.tokens.len() as u64
    });

    bench("highlight_steady_10k", 50, 3, || {
        let b = app
            .highlight(
                doc,
                ByteRange {
                    start: (edit_byte.saturating_sub(500)) as u32,
                    end: edit_byte as u32 + 500,
                },
                Duration::from_millis(25),
            )
            .unwrap();
        b.tokens.len() as u64
    });

    let mut tog4 = false;
    bench("edit_plus_folds_10k", 30, 3, || {
        tog4 = !tog4;
        app.document_edited(doc, &variants[usize::from(tog4)]).unwrap();
        app.folds(doc).unwrap().len() as u64
    });

    let mut tog5 = false;
    bench("edit_plus_bracket_10k", 30, 3, || {
        tog5 = !tog5;
        app.document_edited(doc, &variants[usize::from(tog5)]).unwrap();
        u64::from(app.bracket_at(doc, brace_at as u32).unwrap().is_some())
    });

    bench("document_text_10k_clone", 50, 3, || {
        app.document_text(doc).unwrap().len() as u64
    });
    bench("memcpy_oracle_10k", 50, 3, || black_box(text.clone()).len() as u64);
    bench("document_info_10k", 50, 3, || {
        let i = app.document(doc).unwrap();
        i.len_bytes as u64
    });
    bench("undo_boundary_10k", 50, 3, || {
        app.undo_boundary(doc).unwrap();
        1
    });
    bench("poll_zero_10k", 50, 3, || app.poll_events(Duration::ZERO).len() as u64);

    let one_edit: EditSet = vec![TextEdit {
        start_utf16: edit_byte as u32,
        end_utf16: edit_byte as u32 + 1,
        new_text: "z".into(),
    }];
    bench("input_edits_v0_1edit_10k_realpath", 50, 3, || {
        let pre = text.clone();
        black_box(v0(&pre, &one_edit).unwrap().len() as u64)
    });
    bench("input_edits_v1_moved_1edit_10k", 50, 3, || {
        black_box(v1(text.clone(), &one_edit).unwrap().len() as u64)
    });
    bench("input_edits_v3_noclone_1edit_10k", 50, 3, || {
        black_box(v3(&text, &one_edit).unwrap().len() as u64)
    });
    bench("input_edits_v4_singlepass_1edit_10k", 50, 3, || {
        black_box(v4(&text, &one_edit).unwrap().len() as u64)
    });

    let mut batch: EditSet = Vec::new();
    {
        let mut off = 0usize;
        for (idx, line) in text.lines().enumerate() {
            if idx % 100 == 0 && idx > 0 {
                batch.push(TextEdit {
                    start_utf16: off as u32,
                    end_utf16: off as u32 + 1,
                    new_text: "F".into(),
                });
            }
            off += line.len() + 1;
        }
    }
    println!("FIXTURE batch_edits={}", batch.len());
    bench("input_edits_v0_batch99_10k_realpath", 30, 3, || {
        let pre = text.clone();
        black_box(v0(&pre, &batch).unwrap().len() as u64)
    });
    bench("input_edits_v1_moved_batch99_10k", 30, 3, || {
        black_box(v1(text.clone(), &batch).unwrap().len() as u64)
    });
    bench("input_edits_v3_noclone_batch99_10k", 30, 3, || {
        black_box(v3(&text, &batch).unwrap().len() as u64)
    });
    bench("input_edits_v4_singlepass_batch99_10k", 30, 3, || {
        black_box(v4(&text, &batch).unwrap().len() as u64)
    });

    let mut shadow = scode_doc::ShadowDoc::new(DocId::new(7), &text);
    bench("shadow_snapshot_10k", 50, 3, || {
        let s = shadow.snapshot();
        s.len_bytes as u64
    });
    let snap0 = shadow.snapshot();
    bench("docsnapshot_clone_10k", 50, 3, || {
        let s = snap0.clone();
        s.len_bytes as u64
    });
    bench("shadow_text_10k", 50, 3, || shadow.text().len() as u64);
    let sorted = shadow.snapshot();
    bench("docsnapshot_text_10k", 50, 3, || sorted.text().len() as u64);
    bench("shadow_coords_utf16_linecol_10k", 50, 3, || {
        let b = edit_byte as u32;
        let by = shadow.utf16_to_byte(b).unwrap();
        black_box(shadow.byte_to_line_col_byte(by).unwrap());
        black_box(shadow.byte_to_utf16(by).unwrap());
        1
    });
    let _ = &mut shadow;

    let (complete, files) = wait_index_complete(&app, Duration::from_secs(60));
    println!(
        "INDEX10K complete={} files={}",
        complete, files
    );
    flush();
    for rep in 0..3 {
        drain_until_empty(&app, Duration::from_secs(10));
        let snap = alloc_tracker::snapshot();
        let sw0 = ctx_switches();
        let t = Instant::now();
        let ev = app.poll_events(Duration::from_millis(500));
        let dt = t.elapsed();
        let d = snap.elapsed_since();
        println!(
            "POLL_IDLE500 rep={} elapsed_ms={:.1} events={} voluntary_delta={} allocs={} bytes_alloc={}",
            rep,
            dt.as_secs_f64() * 1e3,
            ev.len(),
            ctx_switches().saturating_sub(sw0),
            d.alloc_count,
            d.bytes_allocated
        );
        flush();
    }

    let _ = app.save_document(doc).unwrap();
    bench("save_clean_10k", 30, 3, || {
        app.save_document(doc).unwrap().bytes_written as u64
    });
    let io0 = io_write_bytes();
    let snap = alloc_tracker::snapshot();
    for _ in 0..10 {
        let _ = app.save_document(doc).unwrap();
    }
    let d = snap.elapsed_since();
    println!(
        "SAVE_CLEAN_IO x10 write_bytes_delta={} allocs={} bytes_alloc={}",
        io_write_bytes().saturating_sub(io0),
        d.alloc_count,
        d.bytes_allocated
    );
    let mut tog6 = false;
    bench("save_dirty_10k_edit_plus_save", 30, 3, || {
        tog6 = !tog6;
        app.document_edited(doc, &variants[usize::from(tog6)]).unwrap();
        app.save_document(doc).unwrap().bytes_written as u64
    });

    find_section();
    session_section();
    search_section();
    quick_section();

    println!("SYNC_DONE");
    flush();
}

fn find_section() {
    let base = scratch();
    let proj = base.join("fixfind/proj");
    let text = text_10mb();
    println!("FIXTURE text10mb_bytes={} lines~{}", text.len(), text.matches('\n').count());
    write_file(&proj.join("big.txt"), &text);
    let mut shadow10 = scode_doc::ShadowDoc::new(DocId::new(9), &text);
    let storage = base.join("fixfind/storage");
    std::fs::create_dir_all(&storage).unwrap();
    let app = App::new(AppConfig::with_storage_root(storage)).unwrap();
    let project = app.open_project(&proj, TrustDecision::Untrusted).unwrap();
    let doc = app.open_document(project, &proj.join("big.txt")).unwrap();

    let lit = FindQuery {
        pattern: "needle12345".to_string(),
        is_regex: false,
        case: FindCase::Sensitive,
        whole_word: false,
    };
    let rex = FindQuery {
        pattern: "needle\\d+".to_string(),
        is_regex: true,
        case: FindCase::Sensitive,
        whole_word: false,
    };
    let absent = FindQuery {
        pattern: "zzzqqq99".to_string(),
        is_regex: false,
        case: FindCase::Sensitive,
        whole_word: false,
    };
    bench("find_literal_10mb", 30, 3, || {
        app.find_in_document(doc, &lit).unwrap().len() as u64
    });
    bench("find_regex_10mb", 30, 3, || {
        app.find_in_document(doc, &rex).unwrap().len() as u64
    });
    bench("find_absent_literal_10mb", 30, 3, || {
        app.find_in_document(doc, &absent).unwrap().len() as u64
    });
    bench("memcpy_oracle_10mb", 30, 3, || black_box(text.clone()).len() as u64);
    bench("regex_build_only", 50, 3, || {
        let re = regex::RegexBuilder::new("needle\\d+")
            .case_insensitive(false)
            .build()
            .unwrap();
        re.as_str().len() as u64
    });
    let re = regex::RegexBuilder::new("needle\\d+")
        .case_insensitive(false)
        .build()
        .unwrap();
    bench("regex_scan_only_held_text_10mb", 30, 3, || {
        re.captures_iter(&text).count() as u64
    });
    bench("find_coords_only_10mb", 30, 3, || {
        let mut n: u64 = 0;
        for cap in re.captures_iter(&text) {
            let m = cap.get(0).unwrap();
            let s = m.start() as u32;
            let e = m.end() as u32;
            black_box(shadow10.byte_to_utf16(s).unwrap());
            black_box(shadow10.byte_to_utf16(e).unwrap());
            black_box(shadow10.byte_to_line_col(s).unwrap());
            black_box(shadow10.byte_to_line_col(e).unwrap());
            n += 1;
        }
        n
    });
    let app_find = app.find_in_document(doc, &rex).unwrap();
    let inc = find_inc(&text, &re);
    let eq = app_find.len() == inc.len()
        && app_find.iter().zip(inc.iter()).all(|(f, t)| {
            f.range.start == t.0
                && f.range.end == t.1
                && f.line_col.start.line == t.2
                && f.line_col.start.column_utf16 == t.3
                && f.line_col.end.line == t.4
                && f.line_col.end.column_utf16 == t.5
        });
    println!("FIND_INC_VERIFY equal={} n={}", eq, inc.len());
    flush();
    bench("find_incremental_coords_10mb", 30, 3, || {
        find_inc(&text, &re).len() as u64
    });
    let _ = &mut shadow10;

    let mut a_dir = false;
    bench("replace_all_10mb_toggle", 20, 2, || {
        a_dir = !a_dir;
        if a_dir {
            app.replace_in_document(
                doc,
                &lit,
                "needle12346",
                ReplaceScope::All,
            )
            .map(|v| v.len() as u64)
            .unwrap_or(0)
        } else {
            let q = FindQuery {
                pattern: "needle12346".to_string(),
                is_regex: false,
                case: FindCase::Sensitive,
                whole_word: false,
            };
            app.replace_in_document(doc, &q, "needle12345", ReplaceScope::All)
                .map(|v| v.len() as u64)
                .unwrap_or(0)
        }
    });
}

fn session_section() {
    let base = scratch();
    let proj = base.join("fixsess/proj");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    let mut paths: Vec<PathBuf> = Vec::new();
    for i in 0..120 {
        let p = proj.join(format!("src/f{i}.txt"));
        write_file(&p, &format!("hello {i}\n"));
        paths.push(p);
    }
    let storage = base.join("fixsess/storage");
    std::fs::create_dir_all(&storage).unwrap();
    let app = App::new(AppConfig::with_storage_root(storage.clone())).unwrap();
    let project = app.open_project(&proj, TrustDecision::Untrusted).unwrap();
    let snap = alloc_tracker::snapshot();
    let mut durs: Vec<Duration> = Vec::new();
    for p in &paths {
        let t = Instant::now();
        let _d = app.open_document(project, p).unwrap();
        durs.push(t.elapsed());
    }
    let d = snap.elapsed_since();
    let bucket = |lo: usize, hi: usize| -> f64 {
        let s: Duration = durs[lo..hi].iter().sum();
        s.as_secs_f64() * 1e6 / (hi - lo) as f64
    };
    let mut max_json: (PathBuf, u64) = (PathBuf::new(), 0);
    let mut stack = vec![storage.clone()];
    while let Some(dir) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().map(|x| x == "json").unwrap_or(false) {
                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                    if len > max_json.1 {
                        max_json = (p, len);
                    }
                }
            }
        }
    }
    println!(
        "SESSION_OPENS n=120 first_us={:.0} avg0_10_us={:.0} avg50_60_us={:.0} avg110_120_us={:.0} allocs_per_open={:.1} bytes_per_open={:.0} max_session_json={} bytes={}",
        us(durs[0]),
        bucket(0, 10),
        bucket(50, 60),
        bucket(110, 120),
        d.alloc_count as f64 / 120.0,
        d.bytes_allocated as f64 / 120.0,
        max_json.0.display(),
        max_json.1
    );
    flush();
}

fn search_section() {
    let base = scratch();
    let proj = base.join("fixsearch/proj");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    let mut paths: Vec<PathBuf> = Vec::new();
    for f in 0..200 {
        let mut content = String::new();
        for line in 0..50 {
            if line == 25 {
                content.push_str("this line has needle123 inside it\n");
            } else {
                content.push_str("ordinary filler line of text here\n");
            }
        }
        let p = proj.join(format!("src/file{f}.txt"));
        write_file(&p, &content);
        paths.push(p);
    }
    let storage = base.join("fixsearch/storage");
    std::fs::create_dir_all(&storage).unwrap();
    let app = App::new(AppConfig::with_storage_root(storage)).unwrap();
    let project = app.open_project(&proj, TrustDecision::Untrusted).unwrap();
    let mut q = scode_search::TextQuery::default();
    q.pattern = "needle123".to_string();
    q.case = scode_search::Case::Sensitive;
    q.is_regex = false;
    q.whole_word = false;
    q.max_results = 100_000;
    bench("search_workspace_200files", 20, 2, || {
        let out = app
            .search_workspace(project, &q, scode_search::CancelToken::new())
            .unwrap();
        out.matches.len() as u64
    });

    let mut many: Vec<PathBuf> = Vec::with_capacity(50_000);
    for i in 0..50_000 {
        many.push(paths[i % paths.len()].clone());
    }
    let dirty: Vec<PathBuf> = vec![paths[0].clone(), paths[1].clone()];
    bench("retain_contains_50k_dirty2", 30, 3, || {
        let mut v = many.clone();
        v.retain(|m| !dirty.contains(m));
        v.len() as u64
    });
    bench("retain_hashset_50k_dirty2", 30, 3, || {
        let set: std::collections::HashSet<&PathBuf> = dirty.iter().collect();
        let mut v = many.clone();
        v.retain(|m| !set.contains(m));
        v.len() as u64
    });
}

fn quick_section() {
    let base_home = std::env::var("HOME").unwrap();
    let root = PathBuf::from(&base_home).join("cache/w13-app-fixtures/bench-100k");
    if !root.join(".complete-100k").exists() {
        println!("QUICKOPEN skipped fixture_missing={}", root.display());
        flush();
        return;
    }
    let base = scratch();
    let storage = base.join("fixquick/storage");
    std::fs::create_dir_all(&storage).unwrap();
    let app = App::new(AppConfig::with_storage_root(storage)).unwrap();
    let project = app.open_project(&root, TrustDecision::Trusted).unwrap();
    let t0 = Instant::now();
    let (complete, files) = wait_index_complete(&app, Duration::from_secs(120));
    println!(
        "QUICKOPEN_WAIT complete={} files={} waited_ms={:.0}",
        complete,
        files,
        t0.elapsed().as_secs_f64() * 1e3
    );
    flush();
    bench("quick_open_100k_main_rs_20", 30, 3, || {
        app.quick_open(project, "main rs", 20).unwrap().len() as u64
    });
}

fn mock_recipes(record: &Path) -> scode_lsp::router::Recipes {
    let mut recipe = scode_lsp::router::Recipe::new(
        "mock",
        &scode_lsp::mock_server::mock_exe().to_string_lossy(),
        &["rust"],
    );
    recipe.args = scode_lsp::mock_server::mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "default".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = scode_lsp::router::Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

fn count_record(record: &Path, needle: &str) -> usize {
    let s = std::fs::read_to_string(record).unwrap_or_default();
    s.lines().filter(|l| l.contains(needle)).count()
}

fn mock_mode() {
    let base = scratch();
    let proj = base.join("fixmock/proj");
    let text = text_10k();
    write_file(&proj.join("src/big.rs"), &text);
    let storage = base.join("fixmock/storage");
    std::fs::create_dir_all(&storage).unwrap();
    let record = storage.join("mock-record.txt");
    let app = App::new(
        AppConfig::with_storage_root(storage).with_recipes(mock_recipes(&record)),
    )
    .unwrap();
    let project = app.open_project(&proj, TrustDecision::Trusted).unwrap();
    let doc = app.open_document(project, &proj.join("src/big.rs")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let _ = app.poll_events(Duration::from_millis(50));
        if !app.diagnostics(doc).is_empty() {
            break;
        }
    }
    println!("MOCK_SETUP diagnostics={}", app.diagnostics(doc).len());
    drain_until_empty(&app, Duration::from_secs(15));
    let (complete, files) = wait_index_complete(&app, Duration::from_secs(60));
    println!("MOCK_INDEX complete={} files={}", complete, files);
    drain_until_empty(&app, Duration::from_secs(15));
    flush();

    let edit_byte = text.find("value = 5000").unwrap() + 8;
    let mut other = text.clone();
    let b = other.as_bytes()[edit_byte];
    other.replace_range(edit_byte..edit_byte + 1, if b == b'a' { "b" } else { "a" });
    let variants = [text.clone(), other];
    let mut tog = false;
    bench("document_edited_lspmock_10k", 50, 3, || {
        tog = !tog;
        let d = app.document_edited(doc, &variants[usize::from(tog)]).unwrap();
        u64::from(d.is_some())
    });

    for burst_n in [20usize, 5usize] {
        drain_until_empty(&app, Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(200));
        let before = count_record(&record, "method=didChange");
        let t0 = Instant::now();
        let mut deltas = 0usize;
        for _ in 0..burst_n {
            tog = !tog;
            if app
                .document_edited(doc, &variants[usize::from(tog)])
                .unwrap()
                .is_some()
            {
                deltas += 1;
            }
        }
        let burst_ms = t0.elapsed().as_secs_f64() * 1e3;
        let mut diag_at_ms: Option<f64> = None;
        let mut seen_diag = false;
        let wait_end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < wait_end {
            let ev = app.poll_events(Duration::from_millis(10));
            for e in &ev {
                if matches!(e, AppEvent::DiagnosticsUpdated { .. }) {
                    seen_diag = true;
                }
            }
            if seen_diag && diag_at_ms.is_none() {
                diag_at_ms = Some(t0.elapsed().as_secs_f64() * 1e3);
            }
            let now_count = count_record(&record, "method=didChange");
            if seen_diag && now_count > before {
                break;
            }
        }
        let after = count_record(&record, "method=didChange");
        let all_record = std::fs::read_to_string(&record).unwrap_or_default();
        let last_change = all_record
            .lines()
            .rev()
            .find(|l| l.contains("method=didChange"))
            .unwrap_or("")
            .to_string();
        println!(
            "BURST n={} deltas={} burst_ms={:.2} didchange_notifs_delta={} diag_at_ms={:?} last={}",
            burst_n,
            deltas,
            burst_ms,
            after.saturating_sub(before),
            diag_at_ms.map(|v| format!("{:.1}", v)),
            last_change
        );
        flush();
    }

    drain_until_empty(&app, Duration::from_secs(10));
    let snap = alloc_tracker::snapshot();
    let sw0 = ctx_switches();
    let t = Instant::now();
    let ev = app.poll_events(Duration::from_millis(1000));
    let dt = t.elapsed();
    let d = snap.elapsed_since();
    println!(
        "POLL_IDLE1000_LSP elapsed_ms={:.1} events={} voluntary_delta={} allocs={} bytes_alloc={}",
        dt.as_secs_f64() * 1e3,
        ev.len(),
        ctx_switches().saturating_sub(sw0),
        d.alloc_count,
        d.bytes_allocated
    );
    flush();

    drain_until_empty(&app, Duration::from_secs(10));
    let mut pends = Vec::new();
    for _ in 0..1000 {
        pends.push(app.completion(doc, LineCol::new(0, 3)).unwrap());
    }
    let mut ok = 0usize;
    for p in &pends {
        if let Some(Ok(_)) = p.wait(Duration::from_secs(10)) {
            ok += 1;
        }
    }
    let snap = alloc_tracker::snapshot();
    let t = Instant::now();
    let ev = app.poll_events(Duration::ZERO);
    let dt = t.elapsed();
    let d = snap.elapsed_since();
    let n_completed = ev
        .iter()
        .filter(|e| matches!(e, AppEvent::Completed(_)))
        .count();
    let n_stale = ev
        .iter()
        .filter(|e| matches!(e, AppEvent::StaleDropped { .. }))
        .count();
    println!(
        "POLL_DRAIN1000 waited_ok={} events={} completed={} stale={} drain_us={:.1} allocs={} bytes_alloc={}",
        ok,
        ev.len(),
        n_completed,
        n_stale,
        us(dt),
        d.alloc_count,
        d.bytes_allocated
    );
    flush();
    drop(pends);
    println!("MOCK_DONE");
    flush();
}

fn main() {
    if std::env::var_os("SCODE_MOCK_LSP").is_some() {
        scode_lsp::mock_server::maybe_run_mock_server();
        return;
    }
    let mode = std::env::args().nth(1).unwrap_or_else(|| "sync".to_string());
    match mode.as_str() {
        "mock" => mock_mode(),
        _ => sync_mode(),
    }
    flush();
}