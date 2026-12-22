mod oracle;

use oracle::{Oracle, boundaries, compare_all, print_examples};
use scode_doc::{DocCoords, apply_edits_to_rope, apply_edits_to_string};
use scode_lsp::sync::{DocumentSync, SyncConfig};
use scode_proto::{
    ChangeOrigin, DocDelta, DocId, EditList, LineCol, LineColByte, Revision, ScodeResult, TextEdit,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex, RwLock};
use std::time::{Duration, Instant};

static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static MEASURING: AtomicBool = AtomicBool::new(false);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size() as i64, Ordering::Relaxed);
            if MEASURING.load(Ordering::Relaxed) {
                ALLOCS.fetch_add(1, Ordering::Relaxed);
                ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            }
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            LIVE_BYTES.fetch_add(new_size as i64 - layout.size() as i64, Ordering::Relaxed);
            if MEASURING.load(Ordering::Relaxed) {
                ALLOCS.fetch_add(1, Ordering::Relaxed);
                ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn live_bytes() -> i64 {
    LIVE_BYTES.load(Ordering::Relaxed)
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

fn byte_to_u16(text: &str, byte: usize) -> u32 {
    utf16_len(&text[..byte])
}

fn u16_to_byte(text: &str, unit: u32) -> usize {
    let mut acc = 0u32;
    for (idx, ch) in text.char_indices() {
        if acc >= unit {
            return idx;
        }
        acc += ch.len_utf16() as u32;
    }
    text.len()
}

fn utf16_slice(text: &str, lo: u32, hi: u32) -> String {
    let a = u16_to_byte(text, lo);
    let b = u16_to_byte(text, hi);
    text[a..b].to_string()
}

fn make_delta(doc: DocId, from: u64, edits: Vec<TextEdit>, full_len: u32) -> DocDelta {
    let mut list = EditList::new();
    list.extend(edits);
    DocDelta::new(
        doc,
        Revision::new(from),
        Revision::new(from + 1),
        ChangeOrigin::UserTyping,
        list,
        full_len,
    )
}

fn apply_edits(base: &DocCoords, edits: &[TextEdit]) -> DocCoords {
    let mut rope = base.rope().clone();
    apply_edits_to_rope(&mut rope, edits).unwrap();
    base.apply_edit(rope, edits)
}

fn line_text(lines: usize) -> String {
    (0..lines).map(|i| format!("l{i:04} abcdefgh\n")).collect()
}

fn mixed_doc(lines: usize) -> String {
    let mut text = String::new();
    for i in 0..lines {
        match i % 5 {
            0 => text.push_str(&format!("line{i:03} alpha\r\n")),
            1 => text.push_str(&format!("line{i:03} \u{1f980}emoji\u{4e2d}\r")),
            2 => text.push_str(&format!("line{i:03} x\n")),
            3 => text.push_str(&format!("line{i:03}\r\n")),
            _ => text.push_str(&format!("line{i:03} tail\u{1f980}\n")),
        }
    }
    text
}

fn same_opt<T: PartialEq>(got: &ScodeResult<T>, want: Option<T>) -> bool {
    match (got, want) {
        (Ok(g), Some(w)) => *g == w,
        (Err(_), None) => true,
        _ => false,
    }
}

fn next_rand(state: u64) -> u64 {
    state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407)
}

fn replace_first(text: &str, pattern: &str, repl: &str) -> Option<TextEdit> {
    let at = text.find(pattern)?;
    let lo = byte_to_u16(text, at);
    let hi = byte_to_u16(text, at + pattern.len());
    TextEdit::replace(lo, hi, repl).ok()
}

fn find_lone_cr(text: &str) -> Option<usize> {
    text.match_indices('\r')
        .find(|(at, _)| !text[*at + 1..].starts_with('\n'))
        .map(|(at, _)| at)
}

fn plan_edit(step: usize, text: &str) -> Vec<TextEdit> {
    let edit = match step % 6 {
        0 => {
            if text.starts_with('x') {
                Some(TextEdit::delete(0, 1).unwrap())
            } else {
                Some(TextEdit::insert(0, "x"))
            }
        }
        1 => {
            let crlf = text.matches("\r\n").count();
            let cr_only = text.matches('\r').count() - crlf;
            if crlf >= cr_only {
                replace_first(text, "\r\n", "\r")
            } else {
                find_lone_cr(text).map(|at| {
                    let lo = byte_to_u16(text, at);
                    TextEdit::replace(lo, lo + 1, "\r\n").unwrap()
                })
            }
        }
        2 => {
            if text.contains("EMOJI\u{1f980}") {
                replace_first(text, "EMOJI\u{1f980}", "emoji")
            } else {
                replace_first(text, "emoji", "EMOJI\u{1f980}")
            }
        }
        3 => {
            if let Some(at) = text.find("x\u{f8}\n") {
                let at = at + 1;
                Some(TextEdit::replace(byte_to_u16(text, at), byte_to_u16(text, at + 2), "").unwrap())
            } else {
                text.find("x\n").map(|at| TextEdit::insert(byte_to_u16(text, at + 1), "\u{f8}"))
            }
        }
        4 => {
            if text.contains("TAIL") {
                replace_first(text, "TAIL", "tail")
            } else {
                replace_first(text, "tail", "TAIL")
            }
        }
        _ => {
            if text.contains('\u{3b1}') {
                replace_first(text, "\u{3b1}", "alpha")
            } else {
                replace_first(text, "alpha", "\u{3b1}")
            }
        }
    };
    vec![edit.expect("plan_edit finds its target")]
}

fn one_random_check(coords: &DocCoords, o: &Oracle, rng: u64) -> (bool, String) {
    let len = o.text.len();
    let kind = (rng >> 58) % 6;
    let pick = ((rng >> 20) as usize) % (len.max(1) + 2);
    match kind {
        0 => {
            let got = coords.byte_to_line_col(pick as u32);
            let want = o.byte_to_line_col(pick);
            (same_opt(&got, want), format!("byte_to_line_col {pick} got={got:?} want={want:?}"))
        }
        1 => {
            let u = pick % (o.total_u16 as usize + 2);
            let got = coords.utf16_to_byte(u as u32);
            let want = o.utf16_to_byte(u).map(|v| v as u32);
            (same_opt(&got, want), format!("utf16_to_byte {u} got={got:?} want={want:?}"))
        }
        2 => {
            let l = (pick % (o.len_lines() + 2)) as u32;
            let c = ((rng >> 40) % 12) as u32;
            let got = coords.line_col_to_byte(LineCol::new(l, c));
            let want = o.line_col_to_byte(l, c).map(|v| v as u32);
            (same_opt(&got, want), format!("line_col_to_byte {l},{c} got={got:?} want={want:?}"))
        }
        3 => {
            let got = coords.byte_to_line_col_byte(pick as u32);
            let want = o.byte_to_line_col_byte(pick);
            (same_opt(&got, want), format!("byte_to_line_col_byte {pick} got={got:?} want={want:?}"))
        }
        4 => {
            let l = (pick % (o.len_lines() + 2)) as u32;
            let c = ((rng >> 40) % 12) as u32;
            let got = coords.line_col_byte_to_byte(LineColByte::new(l, c));
            let want = o.line_col_byte_to_byte(l, c).map(|v| v as u32);
            (same_opt(&got, want), format!("line_col_byte_to_byte {l},{c} got={got:?} want={want:?}"))
        }
        _ => {
            let got = coords.byte_to_utf16(pick as u32);
            let want = o.byte_to_u16(pick).map(|v| v as u32);
            (same_opt(&got, want), format!("byte_to_utf16 {pick} got={got:?} want={want:?}"))
        }
    }
}

type Gens = Arc<RwLock<Vec<(Arc<DocCoords>, Arc<Oracle>)>>>;

fn section_g() {
    let text = mixed_doc(300);
    let sync = Arc::new(DocumentSync::new(SyncConfig::default()));
    let doc = DocId::new(530_001);
    sync.did_open(doc, "file:///w53b.rs", "rust", &text).unwrap();
    let gens: Gens = Arc::new(RwLock::new(Vec::new()));
    gens.write().unwrap().push((sync.coords(doc).unwrap(), Arc::new(Oracle::new(&text))));
    let stop = Arc::new(AtomicBool::new(false));
    let checks = Arc::new(AtomicU64::new(0));
    let mismatches = Arc::new(AtomicU64::new(0));
    let first: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for t in 0..3u64 {
        let gens = Arc::clone(&gens);
        let stop = Arc::clone(&stop);
        let checks = Arc::clone(&checks);
        let mismatches = Arc::clone(&mismatches);
        let first = Arc::clone(&first);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ (t + 1).wrapping_mul(0xD1B5_4A32_D192_ED03);
            let mut idx = t as usize;
            while !stop.load(Ordering::Relaxed) {
                let (gen_idx, coords, o) = {
                    let g = gens.read().unwrap();
                    let gen_idx = idx % g.len();
                    let (c, ob) = &g[gen_idx];
                    (gen_idx, Arc::clone(c), Arc::clone(ob))
                };
                idx = idx.wrapping_add(3);
                for _ in 0..64 {
                    rng = next_rand(rng);
                    let (ok, what) = one_random_check(&coords, &o, rng);
                    checks.fetch_add(1, Ordering::Relaxed);
                    if !ok {
                        mismatches.fetch_add(1, Ordering::Relaxed);
                        let mut slot = first.lock().unwrap();
                        if slot.is_none() {
                            *slot = Some(format!("gen {gen_idx} {what}"));
                        }
                    }
                }
            }
        }));
    }
    barrier.wait();
    let mut cur = text.clone();
    let mut rev = 0u64;
    let steps = 400usize;
    for step in 0..steps {
        let edits = plan_edit(step, &cur);
        let new_text = apply_edits_to_string(&cur, &edits).unwrap();
        sync.did_change(&make_delta(doc, rev, edits, utf16_len(&new_text))).unwrap();
        rev += 1;
        cur = new_text.clone();
        gens.write().unwrap().push((sync.coords(doc).unwrap(), Arc::new(Oracle::new(&cur))));
        if step % 7 == 0 {
            std::thread::sleep(Duration::from_micros(300));
        }
    }
    stop.store(true, Ordering::Relaxed);
    for handle in handles {
        handle.join().unwrap();
    }
    let mut examples: Vec<String> = Vec::new();
    let g = gens.read().unwrap();
    let mut total_mm = 0usize;
    for (c, o) in g.iter() {
        total_mm += compare_all(c, &o.text, &mut examples);
    }
    let snapshot_ok = sync.text_snapshot(doc).as_deref() == Some(cur.as_str());
    println!(
        "G lsp_retained_generations steps={steps} gens={} checks={} mismatches={} first={:?} final_compare_all_mm={total_mm} snapshot_ok={snapshot_ok}",
        g.len(),
        checks.load(Ordering::Relaxed),
        mismatches.load(Ordering::Relaxed),
        first.lock().unwrap().clone()
    );
    print_examples("G", &examples);
}

fn section_h() {
    let text = line_text(1000);
    let new_text = format!("x{text}");
    let oracle0 = Oracle::new(&text);
    let oracle1 = Oracle::new(&new_text);
    let warm_lines = |c: &DocCoords| {
        for l in 500..510u32 {
            c.line_col_to_byte(LineCol::new(l, 3)).unwrap();
        }
    };
    let c0 = DocCoords::new(&text);
    warm_lines(&c0);
    let warm_comps = c0.line_cache_computations();
    let c1 = apply_edits(&c0, &[TextEdit::insert(0, "x")]);
    let before = c1.line_cache_computations();
    let v1 = c1.line_col_to_byte(LineCol::new(505, 3));
    let new_hit_delta = c1.line_cache_computations() - before;
    let before0 = c0.line_cache_computations();
    let v0 = c0.line_col_to_byte(LineCol::new(505, 3));
    let old_miss_delta = c0.line_cache_computations() - before0;
    let before1b = c1.line_cache_computations();
    let v1b = c1.line_col_to_byte(LineCol::new(505, 3));
    let new_again_delta = c1.line_cache_computations() - before1b;
    let want1 = oracle1.line_col_to_byte(505, 3).map(|v| v as u32);
    let want0 = oracle0.line_col_to_byte(505, 3).map(|v| v as u32);
    println!(
        "H1 entries_retag warm_comps={warm_comps} new_hit_delta={new_hit_delta} (want 0) new_value_ok={} old_miss_delta={old_miss_delta} (want 1) old_value_ok={} new_again_delta={new_again_delta} (ping-pong 1) new_again_ok={}",
        same_opt(&v1, want1),
        same_opt(&v0, want0),
        same_opt(&v1b, want1)
    );

    let mid = oracle0.starts[505] + 3;
    let c0 = DocCoords::new(&text);
    c0.byte_to_line_col(mid as u32).unwrap();
    let c0_memo_comps = c0.line_cache_computations();
    let c1 = apply_edits(&c0, &[TextEdit::insert(0, "x")]);
    let before = c1.line_cache_computations();
    let m1 = c1.byte_to_line_col((mid + 1) as u32);
    let memo_hit_delta = c1.line_cache_computations() - before;
    let before0 = c0.line_cache_computations();
    let m0 = c0.byte_to_line_col(mid as u32);
    let memo_old_delta = c0.line_cache_computations() - before0;
    let before1b = c1.line_cache_computations();
    let m1b = c1.byte_to_line_col((mid + 1) as u32);
    let memo_again_delta = c1.line_cache_computations() - before1b;
    println!(
        "H2 memo_shift c0_memo_comps={c0_memo_comps} (want 1) memo_hit_delta={memo_hit_delta} (want 0) new_value_ok={} memo_old_delta={memo_old_delta} (want 1) old_value_ok={} memo_again_delta={memo_again_delta} (want 1) new_again_ok={}",
        m1 == Ok(LineCol::new(505, 3)),
        m0 == Ok(LineCol::new(505, 3)),
        m1b == Ok(LineCol::new(505, 3))
    );

    let text3 = "ab\rxx\ncd";
    let c0 = DocCoords::new(text3);
    let oracle3 = Oracle::new(text3);
    let m = c0.byte_to_line_col(4).unwrap();
    let text3b = "ab\r\nxx\ncd";
    let edit3 = TextEdit::insert(3, "\n");
    let c1 = apply_edits(&c0, &[edit3]);
    let before = c1.line_cache_computations();
    let m1 = c1.byte_to_line_col(5);
    let dropped_delta = c1.line_cache_computations() - before;
    let before0 = c0.line_cache_computations();
    let m0 = c0.byte_to_line_col(4);
    let old3_delta = c0.line_cache_computations() - before0;
    let mut examples: Vec<String> = Vec::new();
    let mm0 = compare_all(&c0, text3, &mut examples);
    let mm1 = compare_all(&c1, text3b, &mut examples);
    println!(
        "H3 memo_on_touched_line primed={m:?} want={:?} dropped_delta={dropped_delta} (want 1) new_value_ok={} old_delta={old3_delta} (want 1: the memo is shared and dropped) old_value_ok={} compare_all_mm={}+{}",
        oracle3.byte_to_line_col(4),
        m1 == Ok(LineCol::new(1, 1)),
        m0 == Ok(m),
        mm0,
        mm1
    );

    let c0 = DocCoords::new(&text);
    warm_lines(&c0);
    let wide_text = format!("\n{text}");
    let oraclew = Oracle::new(&wide_text);
    let c1 = apply_edits(&c0, &[TextEdit::insert(0, "\n")]);
    let before0 = c0.line_cache_computations();
    let w0 = c0.line_col_to_byte(LineCol::new(505, 3));
    let wide_old_delta = c0.line_cache_computations() - before0;
    let before = c1.line_cache_computations();
    let w1 = c1.line_col_to_byte(LineCol::new(505, 3));
    let wide_new_delta = c1.line_cache_computations() - before;
    let before0b = c0.line_cache_computations();
    let w0b = c0.line_col_to_byte(LineCol::new(505, 3));
    let wide_old_again = c0.line_cache_computations() - before0b;
    println!(
        "H4 wide_no_retag old_delta={wide_old_delta} (want 0: untouched survivors still hit) old_value_ok={} new_delta={wide_new_delta} (want 1) new_value_ok={} old_again_delta={wide_old_again} (want 1: ping-pong) old_again_ok={}",
        same_opt(&w0, oracle0.line_col_to_byte(505, 3).map(|v| v as u32)),
        same_opt(&w1, oraclew.line_col_to_byte(505, 3).map(|v| v as u32)),
        same_opt(&w0b, oracle0.line_col_to_byte(505, 3).map(|v| v as u32))
    );

    let c0 = DocCoords::new(&text);
    warm_lines(&c0);
    let c1 = apply_edits(&c0, &[TextEdit::insert(0, "x")]);
    let before0 = c0.line_cache_computations();
    c0.line_col_to_byte(LineCol::new(505, 3)).unwrap();
    let mixed_insert = c0.line_cache_computations() - before0;
    let retained_inner = c1.clone();
    let text2 = format!("y{new_text}");
    let oracle2 = Oracle::new(&text2);
    let c2 = apply_edits(&c1, &[TextEdit::insert(0, "y")]);
    let before = c2.line_cache_computations();
    let a2 = c2.line_col_to_byte(LineCol::new(507, 3));
    let clone_hit = c2.line_cache_computations() - before;
    let before = c2.line_cache_computations();
    let b2 = c2.line_col_to_byte(LineCol::new(505, 3));
    let clone_miss = c2.line_cache_computations() - before;
    let before = c1.line_cache_computations();
    let a1 = c1.line_col_to_byte(LineCol::new(507, 3));
    let old1_hit = c1.line_cache_computations() - before;
    let before = c0.line_cache_computations();
    let a0 = c0.line_col_to_byte(LineCol::new(505, 3));
    let old0_hit = c0.line_cache_computations() - before;
    let r1 = retained_inner.line_col_to_byte(LineCol::new(507, 3));
    println!(
        "H5 clone_after_mixed_epochs mixed_insert={mixed_insert} (want 1) clone_hit={clone_hit} (want 0) clone_hit_ok={} clone_miss={clone_miss} (want 1) clone_miss_ok={} old1_hit={old1_hit} (want 0) old1_ok={} old0_hit={old0_hit} (want 0) old0_ok={} retained_inner_ok={}",
        same_opt(&a2, oracle2.line_col_to_byte(507, 3).map(|v| v as u32)),
        same_opt(&b2, oracle2.line_col_to_byte(505, 3).map(|v| v as u32)),
        same_opt(&a1, oracle1.line_col_to_byte(507, 3).map(|v| v as u32)),
        same_opt(&a0, oracle0.line_col_to_byte(505, 3).map(|v| v as u32)),
        same_opt(&r1, oracle1.line_col_to_byte(507, 3).map(|v| v as u32))
    );
}

fn section_h6() {
    let attempts = 20_000usize;
    let mut aliased = 0usize;
    let mut wrong = 0usize;
    let text = "alpha\nbbbbb\nccccc\nddddd\neeeee\n";
    let oracle_x = Oracle::new(&format!("x{text}"));
    let oracle_y = Oracle::new(&format!("yyyy{text}"));
    let edit_x = TextEdit::insert(0, "x");
    let edit_y = TextEdit::insert(0, "yyyy");
    for _ in 0..attempts {
        let c0 = DocCoords::new(text);
        c0.line_col_to_byte(LineCol::new(2, 2)).unwrap();
        let c0a = c0.clone();
        let c0b = c0.clone();
        let barrier = Arc::new(Barrier::new(2));
        let ba = Arc::clone(&barrier);
        let bb = Arc::clone(&barrier);
        let ex = edit_x.clone();
        let ey = edit_y.clone();
        let ha = std::thread::spawn(move || {
            ba.wait();
            apply_edits(&c0a, &[ex])
        });
        let hb = std::thread::spawn(move || {
            bb.wait();
            apply_edits(&c0b, &[ey])
        });
        let a = ha.join().unwrap();
        let b = hb.join().unwrap();
        let va = a.line_col_to_byte(LineCol::new(2, 2));
        let vb = b.line_col_to_byte(LineCol::new(2, 2));
        let want_a = oracle_x.line_col_to_byte(2, 2).map(|v| v as u32);
        let want_b = oracle_y.line_col_to_byte(2, 2).map(|v| v as u32);
        if !same_opt(&va, want_a) || !same_opt(&vb, want_b) {
            wrong += 1;
        }
        if vb == va && want_a != want_b {
            aliased += 1;
        }
    }
    println!("H6 concurrent_apply_edit_same_parent attempts={attempts} aliased={aliased} wrong_values={wrong}");
}

fn section_i1() {
    let big = "x\n".repeat(100_000);
    let small = "aaaa\nbbbbbb\ncc\nddddddddd\n";
    let base = live_bytes();
    let mut cur = DocCoords::new(&big);
    let after_new = live_bytes();
    let mut examples: Vec<String> = Vec::new();
    let mut max_live = after_new;
    let mut first_warm_bytes = 0i64;
    for cycle in 0..4 {
        for l in 0..100_000u32 {
            cur.line_col_to_byte(LineCol::new(l, 0)).unwrap();
        }
        let after_warm = live_bytes();
        if cycle == 0 {
            first_warm_bytes = after_warm;
        }
        max_live = max_live.max(after_warm);
        let edit = TextEdit::replace(0, cur.len_utf16(), small).unwrap();
        cur = apply_edits(&cur, &[edit]);
        let c0 = cur.line_cache_computations();
        let mut shrink_values_ok = true;
        for l in 0..4u32 {
            let got = cur.line_col_to_byte(LineCol::new(l, 0));
            shrink_values_ok &= same_opt(&got, Oracle::new(small).line_col_to_byte(l, 0).map(|v| v as u32));
        }
        let c1 = cur.line_cache_computations();
        for l in 0..4u32 {
            cur.line_col_to_byte(LineCol::new(l, 0)).unwrap();
        }
        let c2 = cur.line_cache_computations();
        let mm = compare_all(&cur, small, &mut examples);
        let edit = TextEdit::replace(0, cur.len_utf16(), big.as_str()).unwrap();
        cur = apply_edits(&cur, &[edit]);
        let c3 = cur.line_cache_computations();
        for l in 0..100_000u32 {
            cur.line_col_to_byte(LineCol::new(l, 0)).unwrap();
        }
        let c4 = cur.line_cache_computations();
        for l in 0..100_000u32 {
            cur.line_col_to_byte(LineCol::new(l, 0)).unwrap();
        }
        let c5 = cur.line_cache_computations();
        println!(
            "I1 cycle={cycle} shrink_mm={mm} shrink_values_ok={shrink_values_ok} shrink_first_pass={} (want 4: stale-epoch survivors miss) shrink_second_pass={} (want 0) grow_first_pass={} (want 100000) grow_second_pass={} (want 0) live_after_grow_bytes={}",
            c1 - c0,
            c2 - c1,
            c4 - c3,
            c5 - c4,
            live_bytes() - base
        );
    }
    println!(
        "I1 bound_proxy new_bytes={} first_warm_bytes={} per_entry_bytes={} max_live_bytes={} cap_200k_entries_at_33B={}",
        after_new - base,
        first_warm_bytes - after_new,
        (first_warm_bytes - after_new) / 100_000,
        max_live - base,
        200_000 * 33
    );
    print_examples("I1", &examples);
}

fn section_i2() {
    let big = "x\n".repeat(100_000);
    let small = "aaaa\nbbbbbb\ncc\nddddddddd\n";
    let oracle_small = Oracle::new(small);
    let c0 = Arc::new(DocCoords::new(&big));
    let edit = TextEdit::replace(0, c0.len_utf16(), small).unwrap();
    let c1 = apply_edits(&c0, &[edit]);
    let t = Instant::now();
    for l in 0..100_000u32 {
        c0.line_col_to_byte(LineCol::new(l, 0)).unwrap();
    }
    let warm_ns = t.elapsed().as_nanos();
    let mut per_conv = Vec::new();
    let mut ok = true;
    for l in 0..4u32 {
        let t = Instant::now();
        let got = c1.line_col_to_byte(LineCol::new(l, 0));
        per_conv.push(t.elapsed().as_nanos());
        ok &= same_opt(&got, oracle_small.line_col_to_byte(l, 0).map(|v| v as u32));
    }
    let t = Instant::now();
    for l in 0..4u32 {
        c1.line_col_to_byte(LineCol::new(l, 0)).unwrap();
    }
    let hit_ns = t.elapsed().as_nanos() / 4;
    let fresh = DocCoords::new(small);
    let mut fresh_miss = Vec::new();
    for l in 0..4u32 {
        let t = Instant::now();
        fresh.line_col_to_byte(LineCol::new(l, 0)).unwrap();
        fresh_miss.push(t.elapsed().as_nanos());
    }
    let before = c0.line_cache_computations();
    let t = Instant::now();
    for l in 0..100_000u32 {
        c0.line_col_to_byte(LineCol::new(l, 0)).unwrap();
    }
    let rewarm_ns = t.elapsed().as_nanos();
    let recomputes = c0.line_cache_computations() - before;
    println!(
        "I2 retained_large_plus_small warm_100k_ns={warm_ns} small_miss_ns_with_100k_stale_entries={per_conv:?} small_hit_ns={hit_ns} fresh_small_miss_ns={fresh_miss:?} values_ok={ok} large_recomputes_after_eviction={recomputes} rewarm_ns={rewarm_ns}"
    );
}

fn section_i3() {
    for lines in [1_000usize, 10_000, 100_000] {
        let text = line_text(lines);
        for warm in [0usize, lines / 10, lines] {
            for clone_holder in [false, true] {
                let mut cur = DocCoords::new(&text);
                for l in 0..warm as u32 {
                    cur.line_col_to_byte(LineCol::new(l, 0)).unwrap();
                }
                let steps = 200usize;
                let mut total_ns = 0u128;
                let mut total_allocs = 0u64;
                for step in 0..steps {
                    let edit = if step % 2 == 0 { TextEdit::insert(0, "x") } else { TextEdit::delete(0, 1).unwrap() };
                    let holder = clone_holder.then(|| cur.clone());
                    MEASURING.store(true, Ordering::Relaxed);
                    let t = Instant::now();
                    cur = apply_edits(&cur, &[edit]);
                    total_ns += t.elapsed().as_nanos();
                    MEASURING.store(false, Ordering::Relaxed);
                    total_allocs += ALLOCS.swap(0, Ordering::Relaxed);
                    ALLOC_BYTES.swap(0, Ordering::Relaxed);
                    drop(holder);
                }
                println!(
                    "I3 narrow_edit_cost lines={lines} warm_entries={warm} inner_clone_holder={clone_holder} per_edit_ns={} allocs_per_edit={}",
                    total_ns / steps as u128,
                    total_allocs / steps as u64
                );
            }
        }
    }
}

fn corpus() -> Vec<&'static str> {
    vec![
        "",
        "a",
        "\n\n",
        "a\r\nb\rc\n",
        "trailing\r\n",
        "trailing\r",
        "a\u{4e2d}\u{1f980}\u{e9}x\r\ny\rz\n",
        "\u{2028}\u{b}\u{c}\u{85}\u{2029}plain\n",
        "x\ny\r\nz\r",
        "\r\n\r\n",
        "no breaks \u{4e2d}\u{1f980}",
        "\r\na\rb\n\nc",
        "a\r\nb\r\nc\r\n",
        "\u{1f980}\r\n\u{1f980}",
        "x\u{2028}y\u{2028}",
        "\u{85}a\r\n\u{85}",
        "ab\rc\r\nd\n\u{1f980}\n",
        "\r\n\r",
        "\r\r\n",
        "a\n\r\nb",
        "\u{1f980}\n\u{1f980}\r\n\u{4e2d}\r",
        "line1\u{1f980}\r\nline2\u{4e2d}\rline3\n\u{e9}\u{301}\r\n",
        "\u{1f980}\u{1f980}\u{1f980}\r\r\n\n\u{4e2d}",
    ]
}

fn section_j(retain_all: bool) {
    let replacements = ["\n", "\r", "\r\n", "", "x", "\r\n\r", "\n\n", "\u{2028}", "\u{e9}\u{1f980}"];
    let mut cases = 0usize;
    let mut mm = 0usize;
    let mut skipped = 0usize;
    let mut examples: Vec<String> = Vec::new();
    let sync = DocumentSync::new(SyncConfig::default());
    let mut doc_n: u32 = if retain_all { 530_100 } else { 531_100 };
    for text in corpus() {
        let bounds = boundaries(text);
        for (i, &lo) in bounds.iter().enumerate() {
            for &hi in bounds.iter().skip(i) {
                for repl in &replacements {
                    let Ok(edit) = TextEdit::replace(lo, hi, *repl) else {
                        skipped += 1;
                        continue;
                    };
                    let Ok(new_text) = apply_edits_to_string(text, &[edit.clone()]) else {
                        skipped += 1;
                        continue;
                    };
                    doc_n += 1;
                    let doc = DocId::new(doc_n);
                    sync.did_open(doc, &format!("file:///w53b_{doc_n}.rs"), "rust", text).unwrap();
                    let mut gens: Vec<Arc<DocCoords>> = Vec::new();
                    let mut texts: Vec<String> = Vec::new();
                    gens.push(sync.coords(doc).unwrap());
                    texts.push(text.to_string());
                    mm += compare_all(&gens[0], text, &mut examples);
                    let mut rev = 0u64;
                    let edit2 = TextEdit::insert(0, "z");
                    let new_text2 = apply_edits_to_string(&new_text, std::slice::from_ref(&edit2)).unwrap();
                    let edit3 = TextEdit::delete(0, 1).unwrap();
                    let new_text3 = apply_edits_to_string(&new_text2, std::slice::from_ref(&edit3)).unwrap();
                    for (edits, want) in [(vec![edit], new_text.clone()), (vec![edit2], new_text2.clone()), (vec![edit3], new_text3.clone())] {
                        sync.did_change(&make_delta(doc, rev, edits, utf16_len(&want))).unwrap();
                        rev += 1;
                        let cur = sync.coords(doc).unwrap();
                        mm += compare_all(&cur, &want, &mut examples);
                        if retain_all {
                            gens.push(Arc::clone(&cur));
                            texts.push(want);
                        } else {
                            let prev = gens[0].clone();
                            let prev_text = texts[0].clone();
                            mm += compare_all(&prev, &prev_text, &mut examples);
                            gens[0] = Arc::clone(&cur);
                            texts[0] = want;
                        }
                    }
                    if retain_all {
                        for (g, t) in gens.iter().zip(texts.iter()) {
                            mm += compare_all(g, t, &mut examples);
                        }
                    }
                    sync.did_close(doc).unwrap();
                    cases += 1;
                }
            }
        }
    }
    println!(
        "J{} lsp_edge_sweep retain_all={retain_all} cases={cases} skipped={skipped} mismatches={mm}",
        if retain_all { "" } else { "2" },
    );
    print_examples(if retain_all { "J" } else { "J2" }, &examples);
}

fn inverse_edits(old: &str, edits: &[TextEdit]) -> Vec<TextEdit> {
    let mut offset: i64 = 0;
    let mut inv = Vec::new();
    for e in edits {
        let s = (e.start_utf16 as i64 + offset) as u32;
        let removed = utf16_slice(old, e.start_utf16, e.end_utf16);
        let new_len = utf16_len(&e.new_text);
        offset += new_len as i64 - (e.end_utf16 - e.start_utf16) as i64;
        inv.push(TextEdit::replace(s, s + new_len, removed).unwrap());
    }
    inv
}

fn section_k() {
    let text = mixed_doc(40);
    let o = Oracle::new(&text);
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(530_500);
    sync.did_open(doc, "file:///w53bk.rs", "rust", &text).unwrap();
    let mut examples: Vec<String> = Vec::new();
    let mut gens: Vec<Arc<DocCoords>> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    gens.push(sync.coords(doc).unwrap());
    texts.push(text.clone());
    let mut rev = 0u64;
    let a1 = byte_to_u16(&text, text.find("alpha").unwrap());
    let b1 = a1 + 5;
    let a2 = o.starts[10] as u32;
    let b2 = o.starts[11] as u32;
    let batch1 = vec![TextEdit::replace(a1, b1, "x\ny").unwrap(), TextEdit::replace(a2, b2, "\r").unwrap()];
    let text1 = apply_edits_to_string(&text, &batch1).unwrap();
    let undo1 = inverse_edits(&text, &batch1);
    let text_back = apply_edits_to_string(&text1, &undo1).unwrap();
    let single = TextEdit::insert(0, "q");
    let text2 = apply_edits_to_string(&text, std::slice::from_ref(&single)).unwrap();
    let single_undo = inverse_edits(&text, std::slice::from_ref(&single));
    let pair = vec![TextEdit::replace(0, 1, "Q").unwrap(), TextEdit::replace(1, 2, "R").unwrap()];
    let text3 = apply_edits_to_string(&text, &pair).unwrap();
    let pair_undo = inverse_edits(&text, &pair);
    let text3_back = apply_edits_to_string(&text3, &pair_undo).unwrap();
    let mut mm = 0usize;
    for (edits, want) in [
        (batch1.clone(), text1.clone()),
        (undo1.clone(), text_back.clone()),
        (vec![single.clone()], text2.clone()),
        (single_undo.clone(), text.clone()),
        (pair.clone(), text3.clone()),
        (pair_undo.clone(), text3_back.clone()),
    ] {
        let before = sync.coords(doc).unwrap().line_cache_computations();
        sync.did_change(&make_delta(doc, rev, edits.clone(), utf16_len(&want))).unwrap();
        rev += 1;
        let cur = sync.coords(doc).unwrap();
        let delta = cur.line_cache_computations() - before;
        println!(
            "K step edits={} text_len={} computations_delta_during_edit={delta} pending={} roundtrip_ok={}",
            edits.len(),
            want.len(),
            sync.pending_count(doc),
            sync.text_snapshot(doc).as_deref() == Some(want.as_str())
        );
        mm += compare_all(&cur, &want, &mut examples);
        gens.push(Arc::clone(&cur));
        texts.push(want);
    }
    for (g, t) in gens.iter().zip(texts.iter()) {
        mm += compare_all(g, t, &mut examples);
    }
    println!("K undo_batches generations={} mismatches={mm} text_back_ok={} text3_back_ok={}", gens.len(), text_back == text, text3_back == text);
    print_examples("K", &examples);
}

#[derive(Clone, Copy, PartialEq)]
enum Holder {
    None,
    ArcPrevious,
    InnerClone,
}

fn measure_edit(text: &str, warm: usize, holder: Holder, samples: usize) -> (u64, u64, u128) {
    let mut ns: Vec<u128> = Vec::new();
    let mut allocs = 0u64;
    let mut bytes = 0u64;
    for _ in 0..samples {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(530_600);
        sync.did_open(doc, "file:///l.rs", "rust", text).unwrap();
        let installed = sync.coords(doc).unwrap();
        for l in 0..warm as u32 {
            installed.line_col_to_byte(LineCol::new(l, 0)).unwrap();
        }
        let h_arc = (holder == Holder::ArcPrevious).then(|| Arc::clone(&installed));
        let h_inner = (holder == Holder::InnerClone).then(|| (*installed).clone());
        let len16 = installed.len_utf16();
        let delta = make_delta(doc, 0, vec![TextEdit::insert(0, "x")], len16 + 1);
        MEASURING.store(true, Ordering::Relaxed);
        let t = Instant::now();
        sync.did_change(&delta).unwrap();
        ns.push(t.elapsed().as_nanos());
        MEASURING.store(false, Ordering::Relaxed);
        allocs += ALLOCS.swap(0, Ordering::Relaxed);
        bytes += ALLOC_BYTES.swap(0, Ordering::Relaxed);
        drop((h_arc, h_inner, installed));
    }
    ns.sort_unstable();
    (allocs / samples as u64, bytes / samples as u64, ns[samples / 2])
}

fn section_l() {
    let samples = 15usize;
    for lines in [1_000usize, 10_000, 100_000] {
        let text = line_text(lines);
        for warm in [0usize, lines] {
            let none = measure_edit(&text, warm, Holder::None, samples);
            let arc = measure_edit(&text, warm, Holder::ArcPrevious, samples);
            let inner = measure_edit(&text, warm, Holder::InnerClone, samples);
            println!(
                "L did_change_cost lines={lines} warm_entries={warm} none_allocs={} none_bytes={} none_ns={} | arc_holder_allocs={} bytes={} ns={} | inner_clone_allocs={} bytes={} ns={}",
                none.0, none.1, none.2, arc.0, arc.1, arc.2, inner.0, inner.1, inner.2
            );
        }
    }
    let text = line_text(1000);
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(530_601);
    sync.did_open(doc, "file:///l2.rs", "rust", &text).unwrap();
    let holder = sync.coords(doc).unwrap();
    let len16 = holder.len_utf16();
    sync.did_change(&make_delta(doc, 0, vec![TextEdit::insert(0, "x")], len16 + 1)).unwrap();
    let installed = sync.coords(doc).unwrap();
    let c0 = installed.line_cache_computations();
    let t = Instant::now();
    for _ in 0..1000 {
        installed.line_col_to_byte(LineCol::new(500, 3)).unwrap();
        holder.line_col_to_byte(LineCol::new(500, 3)).unwrap();
    }
    let alternating_ns = t.elapsed().as_nanos();
    let alternating = installed.line_cache_computations() - c0;
    let c1 = installed.line_cache_computations();
    let t = Instant::now();
    for _ in 0..1000 {
        installed.line_col_to_byte(LineCol::new(500, 3)).unwrap();
    }
    let installed_only_ns = t.elapsed().as_nanos();
    let installed_only = installed.line_cache_computations() - c1;
    println!(
        "L ping_pong alternating_computations={alternating} (2000 = every alternation recomputes) alternating_ns={alternating_ns} installed_only_computations={installed_only} installed_only_ns={installed_only_ns}"
    );
}

fn main() {
    let which = std::env::args().nth(1).unwrap_or_default();
    let run = |name: &str, f: &dyn Fn()| {
        if which.is_empty() || which.split(',').any(|w| w == name) {
            let t = Instant::now();
            f();
            eprintln!("[{name} {} ms]", t.elapsed().as_millis());
        }
    };
    run("G", &section_g);
    run("H", &section_h);
    run("H6", &section_h6);
    run("I1", &section_i1);
    run("I2", &section_i2);
    run("I3", &section_i3);
    run("J", &|| section_j(true));
    run("J2", &|| section_j(false));
    run("K", &section_k);
    run("L", &section_l);
}
