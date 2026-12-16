
use crate::{make_delta, mock_setup, print_record, wait_ready};
use scode_lsp::sync::{DocumentSync, SyncConfig};
use scode_proto::{DocId, TextEdit};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn mock_setup_script(tag: &str, script: &str) -> (std::path::PathBuf, Arc<scode_lsp::Client>, tokio::runtime::Runtime) {
    let dir = crate::tmpdir().join(tag);
    std::fs::create_dir_all(&dir).unwrap();
    let record = dir.join("mock-record.txt");
    let mut recipe = scode_lsp::router::Recipe::new("mock", &scode_lsp::mock_server::mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = scode_lsp::mock_server::mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.to_owned().into_boxed_str());
    recipe.env.insert("SCODE_MOCK_RECORD".into(), record.to_string_lossy().into_owned().into_boxed_str());
    let mut recipes = scode_lsp::router::Recipes::empty();
    recipes.upsert(recipe);
    let mut config = scode_lsp::ClientConfig::new(dir.clone());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.request_timeout = Duration::from_secs(5);
    config.sync_config.debounce = Duration::from_secs(3600);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let client = Arc::new(scode_lsp::Client::start(config, scode_lsp::WorkspaceTrust::Trusted, rt.handle().clone()).unwrap());
    (record, client, rt)
}

pub fn scenario_collision() {
    let sync = DocumentSync::new(SyncConfig::default());
    let a = DocId::new(9901);
    let b = DocId::new(9902);
    let ra = sync.did_open(a, "file:///my file.rs", "rust", "fn main() {}\n");
    let rb = sync.did_open(b, "file:///my%20file.rs", "rust", "fn main() {}\n");
    println!("collision openA(space)={ra:?} openB(pct20)={rb:?}");
    println!("collision uri_of A={:?} B={:?}", sync.uri_of(a), sync.uri_of(b));
    if sync.did_change(&make_delta(b, 0, vec![TextEdit::insert(13, "x")], 14)).is_err() {
        println!("collision openB refused; survivor A uri={:?} pendingA={}", sync.uri_of(a), sync.pending_count(a));
        return;
    }
    let out = sync.flush_due(Instant::now(), true).unwrap();
    println!("collision B edit1 flush_due={out:?} pendingB={}", sync.pending_count(b));
    sync.commit_flush(&out, Instant::now());
    println!("collision after commit1 pendingB={} pendingA={}", sync.pending_count(b), sync.pending_count(a));
    let closed = sync.did_close(a);
    println!("collision closeA={closed:?} uri_ofB={:?}", sync.uri_of(b));
    sync.did_change(&make_delta(b, 1, vec![TextEdit::insert(14, "y")], 15)).unwrap();
    let out2 = sync.flush_due(Instant::now(), true).unwrap();
    println!("collision B edit2 flush_due={out2:?} pendingB={}", sync.pending_count(b));
    sync.commit_flush(&out2, Instant::now());
    println!("collision after commit2 pendingB={}", sync.pending_count(b));
    let out3 = sync.flush_due(Instant::now(), true).unwrap();
    println!("collision flush_due again (expect empty if commit landed)={out3:?}");
    let ren = sync.rename_uri(b, "file:///moved.rs");
    println!("collision rename B after closeA={ren:?} uri_ofB={:?}", sync.uri_of(b));
}

pub fn scenario_closed_held() {
    let (record, client, rt) = mock_setup("closedheld");
    let b = DocId::new(9961);
    client.open_document(b, "file:///held.rs", "rust", "fn main() {}\n").unwrap();
    wait_ready(&client, "mock");
    std::thread::sleep(Duration::from_millis(200));
    let r1 = client.did_rename_files("file:///closed.rs", "file:///held.rs");
    println!("closedheld rename closed->held-uri = {r1:?}");
    let r2 = client.did_rename_files("file:///closed file.rs", "file:///other.rs");
    println!("closedheld rename closed(space)->other = {r2:?}");
    std::thread::sleep(Duration::from_millis(300));
    print_record(&record);
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

pub fn scenario_alias_old() {
    let cases: Vec<(u32, &str, &str, &str)> = vec![
        (9971, "file:///orig1.rs", "file://localhost/orig1.rs", "file:///dest1.rs"),
        (9972, "file:///orig2.rs", "file:///x/../orig2.rs", "file:///dest2.rs"),
        (9973, "file:///orig3.rs", "file:///orig3%2ers", "file:///dest3.rs"),
        (9974, "file:///orig4.rs", "FILE:///orig4.rs", "file:///dest4.rs"),
        (9975, "file:///my file.rs", "file:///my file.rs", "file:///dest5.rs"),
        (9976, "file:///orig6.rs", "file:///orig6.rs", "file:///dest 6.rs"),
    ];
    for (idx, (docid, open_uri, old_alias, dest)) in cases.iter().enumerate() {
        let parsed: Vec<String> = [open_uri, old_alias].iter().map(|u| match u.parse::<lsp_types::Url>() { Ok(p) => p.to_string(), Err(e) => format!("ERR {e}") }).collect();
        println!("alias[{idx}] open={open_uri:?} canon={:?} old={old_alias:?} canon={:?}", parsed[0], parsed[1]);
        let (record, client, rt) = mock_setup(&format!("alias{idx}"));
        let doc = DocId::new(*docid);
        client.open_document(doc, open_uri, "rust", "fn main() {}\n").unwrap();
        wait_ready(&client, "mock");
        std::thread::sleep(Duration::from_millis(150));
        let renamed = client.did_rename_files(old_alias, dest);
        println!("alias[{idx}] did_rename_files({old_alias:?}->{dest:?}) = {renamed:?}");
        std::thread::sleep(Duration::from_millis(150));
        client.did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14)).unwrap();
        let flushed = client.flush_documents(true);
        println!("alias[{idx}] post-rename flush={flushed:?}");
        std::thread::sleep(Duration::from_millis(200));
        print_record(&record);
        drop(client);
        rt.shutdown_timeout(Duration::from_secs(2));
    }
}

pub fn scenario_willrename_alias() {
    let (record, client, rt) = mock_setup_script("willalias2", "will_rename_edit");
    let root = crate::tmpdir().join("willalias2");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("other.rs"), "fn sibling() {}\n").unwrap();
    let doc = DocId::new(9981);
    let space_uri = format!("file://{}/my file.rs", root.display());
    let canon_uri = format!("file://{}/my%20file.rs", root.display());
    let space_new = format!("file://{}/new name.rs", root.display());
    let canon_new = format!("file://{}/new%20name.rs", root.display());
    client.open_document(doc, &space_uri, "rust", "fn main() {}\n").unwrap();
    wait_ready(&client, "mock");
    std::thread::sleep(Duration::from_millis(200));
    let res = rt.block_on(client.will_rename_files("rust", &space_uri, &space_new));
    println!("willalias2 will_rename_files(space-old, space-new) = {res:?}");
    let res2 = rt.block_on(client.will_rename_files("rust", &canon_uri, &canon_new));
    println!("willalias2 will_rename_files(canon-old, canon-new) = {res2:?}");
    std::thread::sleep(Duration::from_millis(300));
    print_record(&record);
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

pub fn scenario_rename_race() {
    let (record, client, rt) = mock_setup("renamerace2");
    let doc = DocId::new(9801);
    client.open_document(doc, "file:///race1.rs", "rust", "fn main() {}\n").unwrap();
    wait_ready(&client, "mock");
    std::thread::sleep(Duration::from_millis(200));
    let stop = Arc::new(AtomicBool::new(false));
    let edits = Arc::new(AtomicU64::new(0));
    let flush_errs = Arc::new(AtomicU64::new(0));
    let renames = Arc::new(AtomicU64::new(0));
    let rename_errs = Arc::new(AtomicU64::new(0));
    let edit_client = Arc::clone(&client);
    let stop_e = Arc::clone(&stop);
    let edits_t = Arc::clone(&edits);
    let ferr_t = Arc::clone(&flush_errs);
    let edit_thread = std::thread::spawn(move || {
        let mut len: u32 = 13;
        let mut rev: u64 = 0;
        let mut first = true;
        while !stop_e.load(Ordering::Relaxed) {
            let d = make_delta(doc, rev, vec![TextEdit::insert(len, "x")], len + 1);
            match edit_client.did_change(&d) {
                Ok(()) => { rev += 1; len += 1; }
                Err(e) => { if first { println!("renamerace2 did_change err first: {e:?}"); first = false; } std::thread::sleep(Duration::from_millis(5)); continue; }
            }
            if edit_client.flush_documents(true).is_err() { ferr_t.fetch_add(1, Ordering::Relaxed); }
            edits_t.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_micros(400));
        }
    });
    let rename_client = Arc::clone(&client);
    let stop_r = Arc::clone(&stop);
    let renames_t = Arc::clone(&renames);
    let rerr_t = Arc::clone(&rename_errs);
    let rename_thread = std::thread::spawn(move || {
        let mut cur = "file:///race1.rs";
        let mut first_err = true;
        while !stop_r.load(Ordering::Relaxed) {
            let other = if cur == "file:///race1.rs" { "file:///race2.rs" } else { "file:///race1.rs" };
            match rename_client.did_rename_files(cur, other) {
                Ok(true) => { cur = other; renames_t.fetch_add(1, Ordering::Relaxed); }
                Ok(false) => {}
                Err(e) => {
                    rerr_t.fetch_add(1, Ordering::Relaxed);
                    if first_err { println!("renamerace2 rename err first: {e:?}"); first_err = false; }
                }
            }
            std::thread::sleep(Duration::from_micros(900));
        }
    });
    std::thread::sleep(Duration::from_secs(20));
    stop.store(true, Ordering::Relaxed);
    let _ = edit_thread.join();
    let _ = rename_thread.join();
    std::thread::sleep(Duration::from_millis(500));
    println!("renamerace2 edits={} flush_errs={} renames_ok={} rename_errs={}", edits.load(Ordering::Relaxed), flush_errs.load(Ordering::Relaxed), renames.load(Ordering::Relaxed), rename_errs.load(Ordering::Relaxed));
    let rec = std::fs::read_to_string(&record).unwrap_or_default();
    let mut current = "file:///race1.rs".to_string();
    let mut violations = 0usize;
    let mut n_change = 0usize;
    let mut n_rename = 0usize;
    for (i, line) in rec.lines().enumerate() {
        if line.contains("method=didRenameFiles") {
            n_rename += 1;
            current = if current == "file:///race1.rs" { "file:///race2.rs".into() } else { "file:///race1.rs".into() };
        } else if line.contains("method=didChange") {
            n_change += 1;
            if let Some(pos) = line.rfind("uri=") {
                let u = line[pos + 4..].trim();
                if u != current {
                    violations += 1;
                    if violations <= 5 {
                        println!("renamerace2 VIOLATION line={i} didChange uri={u} expected-current={current} :: {line}");
                    }
                }
            }
        }
    }
    println!("renamerace2 didChange={n_change} didRenameFiles={n_rename} violations={violations} final-current={current}");
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

pub fn scenario_deadlock() {
    let sync = Arc::new(DocumentSync::new(SyncConfig::default()));
    let ops = Arc::new(AtomicU64::new(0));
    let idgen = Arc::new(AtomicU64::new(20000));
    let nthreads = 4;
    for t in 0..nthreads {
        let s = Arc::clone(&sync);
        let o = Arc::clone(&ops);
        std::thread::spawn(move || {
            let doc = DocId::new(30000 + t);
            let u1 = format!("file:///dl{t}a.rs");
            let u2 = format!("file:///dl{t}b.rs");
            if s.did_open(doc, &u1, "rust", "fn main() {}\n").is_ok() {
                let mut flip = false;
                loop {
                    let target = if flip { &u1 } else { &u2 };
                    let _ = s.rename_uri(doc, target);
                    flip = !flip;
                    o.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }
    for _ in 0..nthreads {
        let s = Arc::clone(&sync);
        let o = Arc::clone(&ops);
        let g = Arc::clone(&idgen);
        std::thread::spawn(move || {
            loop {
                let id = g.fetch_add(1, Ordering::Relaxed);
                let doc = DocId::new(id as u32);
                let uri = format!("file:///dlopen{id}.rs");
                if s.did_open(doc, &uri, "rust", "fn main() {}\n").is_ok() {
                    let _ = s.did_close(doc);
                    o.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }
    let mut last = 0u64;
    for tick in 0..6 {
        std::thread::sleep(Duration::from_secs(5));
        let cur = ops.load(Ordering::Relaxed);
        println!("deadlock tick={} ops={cur} delta={}", tick, cur - last);
        if cur == last && last > 0 {
            println!("deadlock SUSPECT stall: ops unchanged for 5s at {cur}");
            std::process::exit(3);
        }
        last = cur;
    }
    println!("deadlock no stall in 30s ops={last}");
    std::process::exit(0);
}

pub fn scenario_diaglookup() {
    use scode_lsp::features::DiagnosticOut;
    use scode_lsp::server::DiagnosticsStore;
    use scode_proto::{LineCol, LineColRange};
    let store = DiagnosticsStore::new();
    let canonical = "file:///my%20file.rs";
    let diag = DiagnosticOut {
        range: LineColRange { start: LineCol { line: 0, column_utf16: 0 }, end: LineCol { line: 0, column_utf16: 1 } },
        severity: 1,
        message: "boom".into(),
        source: None,
        code: None,
    };
    let accepted = store.publish("mock", canonical, None, vec![diag]);
    println!("diaglookup publish canonical accepted={accepted}");
    println!("diaglookup snapshot(canonical)={} snapshot(space-form)={} snapshot(FILE-scheme)={}", store.snapshot(canonical).len(), store.snapshot("file:///my file.rs").len(), store.snapshot("FILE:///my%20file.rs").len());
    println!("diaglookup uri_generation(canonical)={} uri_generation(space)={} has_entry(space)={}", store.uri_generation(canonical), store.uri_generation("file:///my file.rs"), store.has_entry("file:///my file.rs"));
}
