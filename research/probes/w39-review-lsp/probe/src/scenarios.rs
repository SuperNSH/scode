use crate::{make_delta, mock_setup, wait_ready};
use scode_lsp::features::{DiagnosticOut, FileOps};
use scode_lsp::server::DiagnosticsStore;
use scode_lsp::sync::{DocumentSync, SyncConfig};
use scode_proto::{DocId, LineCol, LineColRange, TextEdit};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

fn diag() -> DiagnosticOut {
    DiagnosticOut {
        range: LineColRange {
            start: LineCol { line: 0, column_utf16: 0 },
            end: LineCol { line: 0, column_utf16: 1 },
        },
        severity: 1,
        message: "boom".into(),
        source: None,
        code: None,
    }
}

pub fn scenario_diaggen() {
    let canonical = "file:///my%20file.rs";
    let aliases = [
        canonical,
        "file:///my file.rs",
        "FILE:///my%20file.rs",
        "file:///x/../my%20file.rs",
        "file://localhost/my%20file.rs",
        "file:///my%2efile.rs",
        "file:///my%2Efile.rs",
    ];
    let store = DiagnosticsStore::new();
    let accepted = store.publish("mock", canonical, None, vec![diag()]);
    println!("diaggen publish(canonical) accepted={accepted}");
    for alias in aliases {
        println!(
            "diaggen alias={alias:?} snapshot={} snapshot_shared={} has_entry={} uri_generation={} generation(mock)={} last_update_some={}",
            store.snapshot(alias).len(),
            store.snapshot_shared(alias).len(),
            store.has_entry(alias),
            store.uri_generation(alias),
            store.generation("mock", alias),
            store.last_update(alias).is_some()
        );
    }
    let store2 = DiagnosticsStore::new();
    store2.publish("mock", canonical, None, vec![diag()]);
    store2.clear_uri("file:///my file.rs");
    println!(
        "diaggen clear_uri(space) then snapshot(canonical)={} has_entry(canonical)={}",
        store2.snapshot(canonical).len(),
        store2.has_entry(canonical)
    );
    let store3 = DiagnosticsStore::new();
    let pub_unparseable = store3.publish("mock", "not a uri", None, vec![diag()]);
    println!(
        "diaggen publish(unparseable) accepted={pub_unparseable} snapshot(unparseable)={} generation(unparseable)={}",
        store3.snapshot("not a uri").len(),
        store3.generation("mock", "not a uri")
    );
}

pub fn scenario_fileopsalias() {
    let (record, client, rt) = mock_setup("fileopsalias");
    let root = crate::tmpdir().join("fileopsalias");
    let space_uri = format!("file://{}/my file.rs", root.display());
    let canon_uri = format!("file://{}/my%20file.rs", root.display());
    let doc = DocId::new(9911);
    let opened = client.open_document(doc, &space_uri, "rust", "fn main() {}\n");
    println!("fileopsalias open(space)={opened:?}");
    wait_ready(&client, "mock");
    std::thread::sleep(Duration::from_millis(200));
    let ops = client.file_ops();
    println!(
        "fileopsalias version_of(canon)={:?} version_of(space)={:?}",
        ops.version_of(&canon_uri),
        ops.version_of(&space_uri)
    );
    println!(
        "fileopsalias read_text(canon)={:?} read_text(space)={:?}",
        ops.read_text(&canon_uri),
        ops.read_text(&space_uri)
    );
    let write_space = ops.write_text(&space_uri, "written-through-alias\n");
    let disk_path = root.join("my file.rs");
    println!(
        "fileopsalias write_text(space)={write_space:?} disk_file_exists={} disk_content={:?}",
        disk_path.exists(),
        std::fs::read_to_string(&disk_path).ok()
    );
    let write_canon = ops.write_text(&canon_uri, "written-through-canon\n");
    println!("fileopsalias write_text(canon)={write_canon:?}");
    let _ = std::fs::remove_file(&disk_path);
    let _ = std::fs::read_to_string(&record);
    drop(ops);
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

pub fn scenario_duprace() {
    let pairs: Vec<(&str, &str)> = vec![
        ("file:///my file.rs", "file:///my%20file.rs"),
        ("FILE:///alias1.rs", "file:///alias1.rs"),
        ("file:///x/../alias2.rs", "file:///alias2.rs"),
        ("file:///alias3.rs", "file://localhost/alias3.rs"),
        ("file:///my%2efile.rs", "file:///my.file.rs"),
        ("file:///a%2fb.rs", "file:///a/b.rs"),
    ];
    for (i, (first, second)) in pairs.iter().enumerate() {
        let sync = DocumentSync::new(SyncConfig::default());
        let a = DocId::new(9920 + (i as u32) * 2);
        let b = DocId::new(9921 + (i as u32) * 2);
        let ra = sync.did_open(a, first, "rust", "fn main() {}\n");
        let rb = sync.did_open(b, second, "rust", "fn main() {}\n");
        println!(
            "duprace[{i}] seq openA({first:?})={} openB({second:?})={} uriA={:?} uriB={:?}",
            code_name(&ra), code_name(&rb), sync.uri_of(a), sync.uri_of(b)
        );
    }
    let mut both_ok = 0u64;
    let mut both_err = 0u64;
    let mut exactly_one_ok = 0u64;
    for iter in 0..200u32 {
        let sync = Arc::new(DocumentSync::new(SyncConfig::default()));
        let barrier = Arc::new(Barrier::new(3));
        let mut handles = Vec::new();
        for t in 0..2u32 {
            let sync_c = Arc::clone(&sync);
            let barrier_c = Arc::clone(&barrier);
            let uri = if t == 0 { "file:///race%20dup.rs" } else { "file:///race dup.rs" };
            handles.push(std::thread::spawn(move || {
                barrier_c.wait();
                let doc = if t == 0 { DocId::new(9930) } else { DocId::new(9931) };
                sync_c.did_open(doc, uri, "rust", "fn main() {}\n").map(|_| ())
            }));
        }
        barrier.wait();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let oks = results.iter().filter(|r| r.is_ok()).count();
        match oks {
            2 => both_ok += 1,
            0 => both_err += 1,
            _ => exactly_one_ok += 1,
        }
        let codes: Vec<String> = results.iter().map(|r| match r { Ok(()) => "Ok".into(), Err(e) => format!("{}", e.code.as_str()) }).collect();
        if iter < 3 || oks != 1 {
            println!("duprace iter={iter} oks={oks} codes={codes:?} uriA={:?} uriB={:?}", sync.uri_of(DocId::new(9930)), sync.uri_of(DocId::new(9931)));
        }
    }
    println!("duprace race200 exactly_one_ok={exactly_one_ok} both_ok={both_ok} both_err={both_err}");
}

fn code_name<T>(r: &scode_proto::ScodeResult<T>) -> String {
    match r {
        Ok(_) => "Ok".into(),
        Err(e) => format!("Err({}:{})", e.code.as_str(), e.message),
    }
}

pub fn scenario_syncstress() {
    let sync = Arc::new(DocumentSync::new(SyncConfig::default()));
    let ops = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for t in 0..8u32 {
        let sync_c = Arc::clone(&sync);
        let ops_c = Arc::clone(&ops);
        let stop_c = Arc::clone(&stop);
        let idgen_base = 20000u32 + t * 100000;
        handles.push(std::thread::spawn(move || {
            let role = t % 4;
            let doc = DocId::new(30000 + t);
            let u1 = format!("file:///ss{t}a.rs");
            let u2 = format!("file:///ss{t}b.rs");
            let mut seq = 0u64;
            let mut len: u32 = 13;
            let mut rev: u64 = 0;
            let mut flip = false;
            let mut opened = sync_c.did_open(doc, &u1, "rust", "fn main() {}\n").is_ok();
            while !stop_c.load(Ordering::Relaxed) {
                match role {
                    0 => {
                        let target = if flip { &u1 } else { &u2 };
                        let _ = sync_c.rename_uri(doc, target);
                        flip = !flip;
                        ops_c.fetch_add(1, Ordering::Relaxed);
                    }
                    1 => {
                        seq += 1;
                        let fresh = DocId::new(idgen_base + (seq as u32 % 50000));
                        let uri = format!("file:///ssopen{}_{seq}.rs", fresh.0);
                        if sync_c.did_open(fresh, &uri, "rust", "fn main() {}\n").is_ok() {
                            let _ = sync_c.did_close(fresh);
                            ops_c.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    2 => {
                        if !opened {
                            opened = sync_c.did_open(doc, &u1, "rust", "fn main() {}\n").is_ok();
                            rev = 0;
                            len = 13;
                            continue;
                        }
                        let d = make_delta(doc, rev, vec![TextEdit::insert(len, "x")], len + 1);
                        if sync_c.did_change(&d).is_ok() {
                            rev += 1;
                            len += 1;
                            if let Ok(out) = sync_c.flush_due(Instant::now(), true) {
                                sync_c.commit_flush(&out, Instant::now());
                            }
                            ops_c.fetch_add(1, Ordering::Relaxed);
                        } else {
                            opened = false;
                        }
                    }
                    _ => {
                        let alias = format!("file:///ss shared{}.rs", t);
                        let _ = sync_c.did_open(DocId::new(39999), &alias, "rust", "fn main() {}\n");
                        let _ = sync_c.rename_uri(doc, "file:///ss shared target.rs");
                        let _ = sync_c.uri_of(doc);
                        let _ = sync_c.open_docs();
                        ops_c.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            let _ = sync_c.did_close(doc);
        }));
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut last = 0u64;
    let mut stall_ticks = 0u32;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(2));
        let cur = ops.load(Ordering::Relaxed);
        println!("syncstress ops={cur} delta={}", cur - last);
        if cur == last && last > 0 {
            stall_ticks += 1;
            if stall_ticks >= 2 {
                println!("syncstress SUSPECT stall ops={cur}");
                drop(handles);
                std::process::exit(3);
            }
        } else {
            stall_ticks = 0;
        }
        last = cur;
    }
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    let open = sync.open_docs();
    let mut inverse_violations = 0u64;
    for doc in &open {
        if let Some(uri) = sync.uri_of(*doc) {
            let probe = DocId::new(499999);
            if sync.did_open(probe, &uri, "rust", "fn main() {}\n").is_ok() {
                inverse_violations += 1;
                let _ = sync.did_close(probe);
            }
        } else {
            inverse_violations += 1;
        }
    }
    let mut reopen_fails = 0u64;
    for doc in &open {
        if let Some(uri) = sync.uri_of(*doc) {
            let fresh = DocId::new(499998);
            let _ = sync.did_close(*doc);
            if sync.did_open(fresh, &uri, "rust", "fn main() {}\n").is_err() {
                reopen_fails += 1;
            } else {
                let _ = sync.did_close(fresh);
            }
        }
    }
    println!(
        "syncstress done ops={} open_at_end={} inverse_violations={inverse_violations} reopen_fails={reopen_fails}",
        ops.load(Ordering::Relaxed),
        open.len()
    );
}

pub fn scenario_o7sim() {
    use scode_lsp::transport::{CappedLspReader, encode_frame};
    use tokio::io::BufReader;
    let mut envelope = String::from(
        "{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///fixture.rs\",\"version\":3,\"diagnostics\":[",
    );
    for i in 0..5000 {
        if i > 0 {
            envelope.push(',');
        }
        envelope.push_str(&format!("{{\"range\":{{\"start\":{{\"line\":{i},\"character\":0}},\"end\":{{\"line\":{i},\"character\":4}}}},\"severity\":2,\"message\":\"warning number {i} with some text\",\"source\":\"bench\"}}"));
    }
    envelope.push_str("]}}");
    let mut framed = Vec::new();
    encode_frame(envelope.as_bytes(), &mut framed);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (fast, checked1, checked2) = rt.block_on(async {
        let mut stream = Vec::with_capacity(framed.len() * 40);
        for _ in 0..40 {
            stream.extend_from_slice(&framed);
        }
        let mut fast_frames: Vec<Duration> = Vec::new();
        let mut checked1_frames: Vec<Duration> = Vec::new();
        let mut checked2_frames: Vec<Duration> = Vec::new();
        for _ in 0..25 {
            let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(stream.clone())));
            let mut cursor1 = BufReader::new(std::io::Cursor::new(stream.clone()));
            let mut cursor2 = BufReader::new(std::io::Cursor::new(stream.clone()));
            let mut body: Vec<u8> = Vec::with_capacity(envelope.len());
            let mut body1: Vec<u8> = Vec::with_capacity(envelope.len());
            let mut body2: Vec<u8> = Vec::with_capacity(envelope.len());
            for _ in 0..40 {
                let started = Instant::now();
                reader.next_frame_with_body(&mut body).await.unwrap().unwrap();
                fast_frames.push(started.elapsed());
                assert_eq!(body, envelope.as_bytes());
                let started = Instant::now();
                read_checked(&mut cursor1, &mut body1).await;
                checked1_frames.push(started.elapsed());
                assert_eq!(body1, envelope.as_bytes());
                let started = Instant::now();
                read_checked(&mut cursor2, &mut body2).await;
                checked2_frames.push(started.elapsed());
                assert_eq!(body2, envelope.as_bytes());
            }
        }
        (fast_frames, checked1_frames, checked2_frames)
    });
    println!(
        "o7sim median(checked1/fast)={:.3} median(checked2/checked1)={:.3} median(checked2/fast)={:.3} n={}",
        median_ratio(&checked1, &fast),
        median_ratio(&checked2, &checked1),
        median_ratio(&checked2, &fast),
        fast.len()
    );
}

async fn read_checked(cursor: &mut tokio::io::BufReader<std::io::Cursor<Vec<u8>>>, body: &mut Vec<u8>) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        let n = cursor.read_line(&mut line).await.unwrap();
        assert!(n > 0, "checked oracle hit EOF in frame header");
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length:") {
            content_len = value.trim().parse().unwrap();
        }
    }
    body.clear();
    body.resize(content_len, 0);
    cursor.read_exact(body).await.unwrap();
}

fn median_ratio(num: &[Duration], den: &[Duration]) -> f64 {
    let mut ratios: Vec<f64> = num.iter().zip(den.iter()).map(|(a, b)| a.as_nanos() as f64 / b.as_nanos() as f64).collect();
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    ratios[ratios.len() / 2]
}

pub fn scenario_clientstress() {
    let (record, client, rt) = mock_setup("clientstress");
    let doc = DocId::new(9951);
    let uri1 = "file:///cs-race1.rs";
    let uri2 = "file:///cs-race2.rs";
    client.open_document(doc, uri1, "rust", "fn main() {}\n").unwrap();
    wait_ready(&client, "mock");
    std::thread::sleep(Duration::from_millis(200));
    let stop = Arc::new(AtomicBool::new(false));
    let edits = Arc::new(AtomicU64::new(0));
    let renames = Arc::new(AtomicU64::new(0));
    let rename_errs = Arc::new(AtomicU64::new(0));
    let opens = Arc::new(AtomicU64::new(0));
    let closes = Arc::new(AtomicU64::new(0));
    let diags = Arc::new(AtomicU64::new(0));
    let saves = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    {
        let c = Arc::clone(&client);
        let s = Arc::clone(&stop);
        let o = Arc::clone(&edits);
        handles.push(std::thread::spawn(move || {
            let mut len: u32 = 13;
            let mut rev: u64 = 0;
            while !s.load(Ordering::Relaxed) {
                let d = make_delta(doc, rev, vec![TextEdit::insert(len, "x")], len + 1);
                match c.did_change(&d) {
                    Ok(()) => { rev += 1; len += 1; }
                    Err(_) => { std::thread::sleep(Duration::from_millis(5)); continue; }
                }
                let _ = c.flush_documents(true);
                o.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_micros(400));
            }
        }));
    }
    {
        let c = Arc::clone(&client);
        let s = Arc::clone(&stop);
        let o = Arc::clone(&renames);
        let e = Arc::clone(&rename_errs);
        handles.push(std::thread::spawn(move || {
            let mut cur = uri1;
            while !s.load(Ordering::Relaxed) {
                let other = if cur == uri1 { uri2 } else { uri1 };
                match c.did_rename_files(cur, other) {
                    Ok(true) => { cur = other; o.fetch_add(1, Ordering::Relaxed); }
                    Ok(false) => {}
                    Err(_) => { e.fetch_add(1, Ordering::Relaxed); }
                }
                std::thread::sleep(Duration::from_micros(900));
            }
        }));
    }
    {
        let c = Arc::clone(&client);
        let s = Arc::clone(&stop);
        let o = Arc::clone(&opens);
        let cl = Arc::clone(&closes);
        handles.push(std::thread::spawn(move || {
            let mut seq = 0u64;
            while !s.load(Ordering::Relaxed) {
                seq += 1;
                let temp = DocId::new(60000 + (seq % 40000) as u32);
                let uri = format!("file:///cs-temp{seq}.rs");
                if c.open_document(temp, &uri, "rust", "fn main() {}\n").is_ok() {
                    o.fetch_add(1, Ordering::Relaxed);
                    if c.close_document(temp).is_ok() {
                        cl.fetch_add(1, Ordering::Relaxed);
                    }
                }
                std::thread::sleep(Duration::from_micros(300));
            }
        }));
    }
    {
        let c = Arc::clone(&client);
        let s = Arc::clone(&stop);
        let o = Arc::clone(&diags);
        let sv = Arc::clone(&saves);
        handles.push(std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let _ = c.diagnostics(uri1);
                let _ = c.diagnostics(uri2);
                let _ = c.has_diagnostics(uri1);
                let _ = c.diagnostics_generation(uri1);
                let _ = c.status();
                let _ = c.save_document(doc);
                o.fetch_add(1, Ordering::Relaxed);
                sv.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_micros(700));
            }
        }));
    }
    let mut last_total = 0u64;
    let mut stall_ticks = 0u32;
    for _tick in 0..4 {
        std::thread::sleep(Duration::from_secs(3));
        let total = edits.load(Ordering::Relaxed) + renames.load(Ordering::Relaxed) + opens.load(Ordering::Relaxed) + diags.load(Ordering::Relaxed);
        println!("clientstress total={total} delta={} edits={} renames={} rename_errs={} opens={} closes={} diagloops={} saves={}", total - last_total, edits.load(Ordering::Relaxed), renames.load(Ordering::Relaxed), rename_errs.load(Ordering::Relaxed), opens.load(Ordering::Relaxed), closes.load(Ordering::Relaxed), diags.load(Ordering::Relaxed), saves.load(Ordering::Relaxed));
        if total == last_total && last_total > 0 {
            stall_ticks += 1;
            if stall_ticks >= 2 {
                println!("clientstress SUSPECT stall total={total}");
                std::process::exit(3);
            }
        } else {
            stall_ticks = 0;
        }
        last_total = total;
    }
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    std::thread::sleep(Duration::from_millis(500));
    let rec = std::fs::read_to_string(&record).unwrap_or_default();
    let mut current = uri1.to_string();
    let mut violations = 0usize;
    let mut n_change = 0usize;
    let mut n_rename = 0usize;
    let mut first_violation = String::new();
    for (i, line) in rec.lines().enumerate() {
        if line.contains("method=didRenameFiles") {
            n_rename += 1;
            current = if current == uri1 { uri2.to_string() } else { uri1.to_string() };
        } else if line.contains("method=didChange") {
            n_change += 1;
            if let Some(pos) = line.rfind("uri=") {
                let u = line[pos + 4..].trim();
                if u == uri1 || u == uri2 {
                    if u != current {
                        violations += 1;
                        if first_violation.is_empty() {
                            first_violation = format!("line={i} :: {line}");
                        }
                    }
                }
            }
        }
    }
    println!(
        "clientstress done edits={} renames={} rename_errs={} opens={} closes={} didChange={n_change} didRenameFiles={n_rename} violations={violations} first={first_violation}",
        edits.load(Ordering::Relaxed),
        renames.load(Ordering::Relaxed),
        rename_errs.load(Ordering::Relaxed),
        opens.load(Ordering::Relaxed),
        closes.load(Ordering::Relaxed)
    );
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}