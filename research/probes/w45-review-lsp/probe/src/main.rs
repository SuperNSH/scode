
use scode_doc::{DocCoords, ShadowDoc, apply_edits_to_string, diff_ropes, DiffScratch, Rope, utf16_len_str, utf16_to_byte_in_str};
use scode_lsp::positions::{PositionEncoding, line_col_to_lsp, utf16_offset_to_lsp};
use scode_lsp::router::{Recipe, Recipes};
use scode_lsp::server::ServerState;
use scode_lsp::{Client, ClientConfig, WorkspaceTrust};
use scode_proto::{ChangeOrigin, DocDelta, DocId, DocumentConfig, EditList, Revision, TextEdit};
use std::io::Write;
use std::time::{Duration, Instant};

fn naive_utf16_to_byte(s: &str, target: usize) -> Result<usize, String> {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        if units == target {
            return Ok(idx);
        }
        units += ch.len_utf16();
        if units > target {
            return Err(format!("E_PARSE:utf16 offset {target} splits a surrogate pair"));
        }
    }
    if units == target {
        Ok(s.len())
    } else {
        Err(format!("E_PARSE:utf16 offset {target} exceeds string utf16 length {units}"))
    }
}

fn scenario_positions() {
    let texts: Vec<String> = vec![
        String::new(),
        "a".into(),
        "a\n".into(),
        "\n".into(),
        "\r\n".into(),
        "\r\r".into(),
        "a\r\nb\rc\n\r\rd\n\n".into(),
        "ab\r\n\r\ncd\r\r\n".into(),
        "é\u{1f980}\r\n中x\r𝄞\n\u{2028}z".into(),
        "x".repeat(40) + "\r\n" + &"é".repeat(40) + "\r" + &"\u{1f980}".repeat(10) + "\nend",
        "\u{1f980}\u{1f980}\r\r\u{1f980}\n".into(),
        "line1\rline2\r\nline3\nline4\r\n\r\n".into(),
    ];
    let mut cases = 0usize;
    let mut mismatches = 0usize;
    let mut first = String::new();
    for text in &texts {
        let coords = DocCoords::new(text);
        let total = coords.len_utf16();
        for enc in [PositionEncoding::Utf16, PositionEncoding::Utf8] {
            for offset in 0..=(total + 2) {
                cases += 1;
                let expected = coords.utf16_to_line_col(offset).and_then(|lc| line_col_to_lsp(lc, &coords, enc));
                let got = utf16_offset_to_lsp(offset, &coords, enc);
                let same = match (&expected, &got) {
                    (Ok(a), Ok(b)) => a.line == b.line && a.character == b.character,
                    (Err(a), Err(b)) => a.code == b.code && a.message == b.message,
                    _ => false,
                };
                if !same {
                    mismatches += 1;
                    if mismatches == 1 {
                        first = format!("text={text:?} enc={enc:?} offset={offset} expected={expected:?} got={got:?}");
                    }
                }
            }
        }
    }
    println!("positions cases={cases} mismatches={mismatches} first={first}");
}

fn scenario_swar() {
    let mut texts: Vec<String> = Vec::new();
    for k in 0..70usize {
        texts.push(format!("{}é{}\u{1f980}{}中𝄞\r\n{}", "a".repeat(k), "b".repeat(k % 7), "c".repeat(k % 11), "d".repeat(k % 5)));
        texts.push(format!("{}{}{}{}", "é".repeat(k), "中".repeat(k % 13), "\u{1f980}".repeat(k % 9), "𝄞".repeat(k % 3)));
    }
    let mut seed = 0x243f6a8885a308d3u64;
    let mut next = move || { seed = seed.wrapping_add(0x9e3779b97f4a7c15); let mut z = seed; z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9); z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb); z ^ (z >> 31) };
    let alphabet = ['a', 'Z', ' ', '\n', '\r', 'é', 'ß', '中', '文', '\u{1f980}', '𝄞', '"', '\\'];
    for _ in 0..80 {
        let n = (next() % 400) as usize;
        texts.push((0..n).map(|_| alphabet[(next() as usize) % alphabet.len()]).collect());
    }
    let mut cases = 0usize;
    let mut mismatches = 0usize;
    let mut first = String::new();
    for text in &texts {
        let total = utf16_len_str(text);
        for target in 0..=(total + 2) {
            cases += 1;
            let got = utf16_to_byte_in_str(text, target).map(|v| format!("OK:{v}")).unwrap_or_else(|e| format!("ERR:{}:{}", e.code.as_str(), e.message));
            let want = naive_utf16_to_byte(text, target).map(|v| format!("OK:{v}")).unwrap_or_else(|e| format!("ERR:{e}"));
            if got != want {
                mismatches += 1;
                if mismatches == 1 {
                    first = format!("target={target} want={want} got={got} text={text:?}");
                }
            }
        }
    }
    println!("swar cases={cases} mismatches={mismatches} first={first}");
}

fn naive_line_starts(s: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    let mut chars = s.chars().peekable();
    let mut pos = 0usize;
    while let Some(ch) = chars.next() {
        pos += ch.len_utf8();
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                pos += 1;
                chars.next();
            }
            starts.push(pos as u32);
        } else if ch == '\n' {
            starts.push(pos as u32);
        }
    }
    starts
}

fn scenario_crcr() {
    let mut failures = 0usize;
    let mut checks = 0usize;
    for size in [3_000usize, 10_000, 100_000, 200_000, 400_000] {
        let unit = "some content line\r\r";
        let mut old = String::new();
        while old.len() < size { old.push_str(unit); }
        old.truncate(size);
        while !old.is_char_boundary(old.len()) { old.pop(); }
        let mut new = old.clone();
        for rel in [10usize, 1500, 3000, 4500, 6000, 50_000, 150_000] {
            if rel + 4 <= new.len() {
                if let Some(r) = new[rel..].find("some") {
                    let at = rel + r;
                    if at + 4 <= new.len() { new.replace_range(at..at + 4, "s0me"); }
                }
            }
        }
        for probe_slice in [&new] {
            checks += 1;
            let mut doc = ShadowDoc::new(DocId::new(77), &old);
            match doc.observe(probe_slice) {
                Ok(Some(delta)) => {
                    let rebuilt = apply_edits_to_string(&old, &delta.edits);
                    if rebuilt.as_deref() != Ok(new.as_str()) || doc.text() != *probe_slice || doc.line_starts() != naive_line_starts(probe_slice).as_slice() {
                        failures += 1;
                        println!("crcr size={size} FAIL rebuilt_ok={} text_ok={} starts_ok={}", rebuilt.as_deref() == Ok(new.as_str()), doc.text() == *probe_slice, doc.line_starts() == naive_line_starts(probe_slice).as_slice());
                    }
                }
                Ok(None) => { failures += 1; println!("crcr size={size} FAIL observe None"); }
                Err(e) => { failures += 1; println!("crcr size={size} FAIL observe err {e:?}"); }
            }
            if size <= 256 * 1024 {
                checks += 1;
                let config = DocumentConfig::default();
                let rope = Rope::from_str(&old);
                let mut scratch = DiffScratch::new();
                let result = diff_ropes(&rope, &new, &config, &mut scratch);
                let ok = apply_edits_to_string(&old, &result.utf16_edits).as_deref() == Ok(new.as_str());
                if !ok { failures += 1; println!("crcr size={size} FAIL diff_ropes tier2 reconstruct used_imara={}", result.used_imara); }
            }
        }
    }
    for n in [1020usize, 1023, 1024, 1025, 2047, 2048, 4093] {
        checks += 1;
        let old = format!("{}{}", "x".repeat(n), "\r\rsecond\r\nthird\r");
        let new = format!("{}{}", "x".repeat(n), "\r\rsec0nd\r\nthird\r");
        let mut doc = ShadowDoc::new(DocId::new(78), &old);
        let rebuilt_ok = match doc.observe(&new) {
            Ok(Some(delta)) => apply_edits_to_string(&old, &delta.edits).as_deref() == Ok(new.as_str()),
            Ok(None) => old == new,
            Err(_) => false,
        };
        if !rebuilt_ok || doc.text() != new || doc.line_starts() != naive_line_starts(&new).as_slice() {
            failures += 1;
            println!("crcr boundary n={n} FAIL rebuilt_ok={rebuilt_ok} starts_ok={}", doc.line_starts() == naive_line_starts(&new).as_slice());
        }
    }
    println!("crcr checks={checks} failures={failures}");
}

mod attack;
mod extra;
mod scenarios;

fn tmpdir() -> std::path::PathBuf {
    let base = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
    let dir = std::path::PathBuf::from(base).join(format!("w35-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn scenario_watchdog() {
    let dir = tmpdir();
    let bin = dir.join("w35-garbage-bin");
    std::fs::write(&bin, "this is not an executable format\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let recipe = Recipe::new("garbage", &bin.to_string_lossy(), &["rust"]);
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(dir.clone());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(2);
    config.supervisor_config.request_timeout = Duration::from_secs(2);
    config.request_timeout = Duration::from_secs(2);
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    client.open_document(DocId::new(1), "file:///w33-watchdog.rs", "rust", "fn main() {}\n").unwrap();
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < Duration::from_secs(3) {
        let st = client.status();
        let cur = format!("{:?}", st.iter().map(|s| (s.state, s.failures)).collect::<Vec<_>>());
        if cur != last { println!("watchdog t={:?} {cur}", start.elapsed()); last = cur; }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("watchdog after lazy start: {:?}", client.status().iter().map(|s| (s.state, s.failures)).collect::<Vec<_>>());
    let res = rt.block_on(client.restart_server("garbage"));
    println!("watchdog manual restart_server -> {res:?} state={:?}", client.status().iter().map(|s| (s.state, s.failures)).collect::<Vec<_>>());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) { std::thread::sleep(Duration::from_millis(100)); }
    println!("watchdog after manual restart +2s: {:?}", client.status().iter().map(|s| (s.state, s.failures)).collect::<Vec<_>>());
    let _ = rt.block_on(client.shutdown());
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn make_delta(doc: DocId, from: u64, edits: Vec<TextEdit>, full_len: u32) -> DocDelta {
    let mut list = EditList::new();
    list.extend(edits);
    DocDelta::new(doc, Revision::new(from), Revision::new(from + 1), ChangeOrigin::UserTyping, list, full_len)
}

fn scenario_uri() {
    let dir = tmpdir();
    let record = dir.join("mock-record.txt");
    let mut recipe = Recipe::new("mock", &scode_lsp::mock_server::mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = scode_lsp::mock_server::mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert("SCODE_MOCK_RECORD".into(), record.to_string_lossy().into_owned().into_boxed_str());
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(dir.clone());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.request_timeout = Duration::from_secs(5);
    config.sync_config.debounce = Duration::from_secs(3600);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let client = std::sync::Arc::new(Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap());
    for (label, uri) in [("invalid", "not a uri"), ("untitled", "untitled:Untitled-1")] {
        let doc = DocId::new(if label == "invalid" { 9101 } else { 9102 });
        let open_res = client.open_document(doc, uri, "rust", "fn main() {}\n");
        println!("uri {label} uri={uri:?} open={open_res:?}");
        if open_res.is_err() {
            continue;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let ready = client.status().iter().any(|s| s.server_id.as_ref() == "mock" && s.state == ServerState::Ready);
            if ready { break; }
            assert!(Instant::now() < deadline, "mock never Ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        client.did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14)).unwrap();
        let first = client.flush_documents(true);
        let second = client.flush_documents(true);
        std::thread::sleep(Duration::from_millis(300));
        println!("uri {label} uri={uri:?} flush1={first:?} flush2={second:?}");
        let _ = client.close_document(doc);
        std::thread::sleep(Duration::from_millis(100));
    }
    let rec = std::fs::read_to_string(&record).unwrap_or_default();
    for line in rec.lines() {
        if line.contains("didOpen") || line.contains("didChange") || line.contains("didClose") {
            println!("record: {line}");
        }
    }
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn mock_setup(tag: &str) -> (std::path::PathBuf, std::sync::Arc<Client>, tokio::runtime::Runtime) {
    let dir = tmpdir().join(tag);
    std::fs::create_dir_all(&dir).unwrap();
    let record = dir.join("mock-record.txt");
    let mut recipe = Recipe::new("mock", &scode_lsp::mock_server::mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = scode_lsp::mock_server::mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert("SCODE_MOCK_RECORD".into(), record.to_string_lossy().into_owned().into_boxed_str());
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(dir.clone());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.request_timeout = Duration::from_secs(5);
    config.sync_config.debounce = Duration::from_secs(3600);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let client = std::sync::Arc::new(Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap());
    (record, client, rt)
}

fn wait_ready(client: &Client, sid: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if client.status().iter().any(|s| s.server_id.as_ref() == sid && s.state == ServerState::Ready) {
            break;
        }
        assert!(Instant::now() < deadline, "mock never Ready");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
}

fn print_record(record: &std::path::Path) {
    let rec = std::fs::read_to_string(record).unwrap_or_default();
    for line in rec.lines() {
        if line.contains("didOpen") || line.contains("didChange") || line.contains("didClose") || line.contains("didRenameFiles") {
            println!("record: {line}");
        }
    }
}

fn scenario_canonical() {
    let (record, client, rt) = mock_setup("canonical");
    for (docid, uri) in [(9301, "file:///my file.rs"), (9302, "file:///a/../b.rs"), (9303, "FILE:///UP.rs")] {
        let doc = DocId::new(docid);
        let open_res = client.open_document(doc, uri, "rust", "fn main() {}\n");
        println!("canonical uri={uri:?} open_ok={}", open_res.is_ok());
        if open_res.is_err() {
            continue;
        }
        wait_ready(&client, "mock");
        client.did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14)).unwrap();
        let flushed = client.flush_documents(true);
        println!("canonical uri={uri:?} flush={flushed:?}");
        std::thread::sleep(Duration::from_millis(300));
        let _ = client.close_document(doc);
        std::thread::sleep(Duration::from_millis(100));
    }
    print_record(&record);
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn scenario_rename_sync() {
    let sync = scode_lsp::sync::DocumentSync::new(scode_lsp::sync::SyncConfig::default());
    let a = DocId::new(9401);
    sync.did_open(a, "file:///r.rs", "rust", "fn main() {}\n").unwrap();
    let renamed = sync.rename_uri(a, "not a uri");
    println!("rename_sync invalid rename={renamed:?} uri_of={:?}", sync.uri_of(a));
    let _ = sync.did_change(&make_delta(a, 0, vec![TextEdit::insert(13, "x")], 14));
    let pending = sync.flush_due(Instant::now(), true);
    let uris: Vec<String> = pending.as_ref().map(|v| v.iter().map(|c| c.uri.to_string()).collect()).unwrap_or_default();
    println!("rename_sync flush_due={pending:?} pending_uris={uris:?}");
    let b = DocId::new(9402);
    sync.did_open(b, "file:///s.rs", "rust", "fn main() {}\n").unwrap();
    let renamed2 = sync.rename_uri(b, "file:///has space.rs");
    println!("rename_sync space rename={renamed2:?} uri_of={:?}", sync.uri_of(b));
}

fn scenario_rename_client() {
    let (record, client, rt) = mock_setup("renameclient");
    let doc = DocId::new(9501);
    client.open_document(doc, "file:///orig.rs", "rust", "fn main() {}\n").unwrap();
    wait_ready(&client, "mock");
    let renamed = client.did_rename_files("file:///orig.rs", "not a uri");
    println!("rename_client did_rename_files invalid -> {renamed:?}");
    client.did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14)).unwrap();
    let flushed = client.flush_documents(true);
    let flushed2 = client.flush_documents(true);
    println!("rename_client flush1={flushed:?} flush2={flushed2:?}");
    std::thread::sleep(Duration::from_millis(300));
    print_record(&record);
    let _ = client.close_document(doc);
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn scenario_rename_conflict() {
    let (record, client, rt) = mock_setup("renameconflict");
    let a = DocId::new(9701);
    let b = DocId::new(9702);
    client.open_document(a, "file:///ca.rs", "rust", "fn main() {}\n").unwrap();
    wait_ready(&client, "mock");
    client.open_document(b, "file:///cb.rs", "rust", "fn main() {}\n").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    client.did_change(&make_delta(a, 0, vec![TextEdit::insert(13, "x")], 14)).unwrap();
    println!("renameconflict control A flush={:?}", client.flush_documents(true));
    std::thread::sleep(Duration::from_millis(200));
    let renamed = client.did_rename_files("file:///ca.rs", "file:///cb.rs");
    println!("renameconflict did_rename_files A->B-held-uri -> {renamed:?}");
    std::thread::sleep(Duration::from_millis(200));
    client.did_change(&make_delta(b, 0, vec![TextEdit::insert(13, "y")], 14)).unwrap();
    println!("renameconflict B edit flush={:?} (expect wire didChange cb v2 if healthy)", client.flush_documents(true));
    std::thread::sleep(Duration::from_millis(200));
    client.did_change(&make_delta(a, 1, vec![TextEdit::insert(14, "z")], 15)).unwrap();
    println!("renameconflict A edit2 flush={:?} (expect wire didChange ca v3 if healthy)", client.flush_documents(true));
    std::thread::sleep(Duration::from_millis(300));
    print_record(&record);
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn scenario_notinstalled() {
    let dir = tmpdir().join("notinstalled");
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("no-such-lsp-bin");
    let record = dir.join("ghost-record.txt");
    let mut recipe = Recipe::new("ghost", &bin.to_string_lossy(), &["rust"]);
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert("SCODE_MOCK_RECORD".into(), record.to_string_lossy().into_owned().into_boxed_str());
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(dir.clone());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.request_timeout = Duration::from_secs(5);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    client.open_document(DocId::new(9601), "file:///ghost.rs", "rust", "fn main() {}\n").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    println!("notinstalled after lazy start: {:?}", client.status().iter().map(|s| (s.state.clone(), s.failures, s.detail.clone())).collect::<Vec<_>>());
    std::fs::copy(std::env::current_exe().unwrap(), &bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let restart = rt.block_on(client.restart_server("ghost"));
    println!("notinstalled manual restart after install -> {restart:?} status={:?}", client.status().iter().map(|s| (s.state.clone(), s.failures)).collect::<Vec<_>>());
    let _ = rt.block_on(client.shutdown());
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn scenario_notinstalled_sup() {
    let dir = tmpdir().join("notinstalledsup");
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("no-such-lsp-bin");
    let record = dir.join("ghost-record.txt");
    let mut recipe = Recipe::new("ghost", &bin.to_string_lossy(), &["rust"]);
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert("SCODE_MOCK_RECORD".into(), record.to_string_lossy().into_owned().into_boxed_str());
    let mut sup_config = scode_lsp::server::SupervisorConfig::default();
    sup_config.backoff_base = Duration::from_millis(20);
    sup_config.init_timeout = Duration::from_secs(5);
    sup_config.request_timeout = Duration::from_secs(5);
    let sup = std::sync::Arc::new(scode_lsp::server::ServerSupervisor::new(
        "ghost",
        recipe,
        dir.clone(),
        sup_config,
        std::sync::Arc::new(scode_lsp::server::DiagnosticsStore::new()),
        std::sync::Arc::new(scode_lsp::server::HookSlot::new()),
        std::sync::Arc::new(|_| None),
    ));
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let _wd = {
        let _enter = rt.enter();
        sup.spawn_watchdog()
    };
    let first = rt.block_on(async { sup.start().await });
    println!("notinstalledsup first start -> {first:?} status={:?}", sup.status());
    std::thread::sleep(Duration::from_millis(1200));
    println!("notinstalledsup after 1.2s no-install (watchdog retries?): {:?}", sup.status());
    std::fs::copy(std::env::current_exe().unwrap(), &bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let second = rt.block_on(async { sup.start().await });
    println!("notinstalledsup manual start after install -> {second:?} status={:?}", sup.status());
    let _ = rt.block_on(sup.shutdown());
    println!("notinstalledsup after shutdown: {:?}", sup.status());
    drop(_wd);
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn scenario_frame() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let mut framed = b"Content-Length: 10\r\n\r\nabc".to_vec();
        let mut reader = scode_lsp::transport::CappedLspReader::new(tokio::io::BufReader::new(std::io::Cursor::new(framed.clone())));
        let mut body: Vec<u8> = Vec::new();
        let res = reader.next_frame_with_body(&mut body).await;
        println!("frame truncated-body -> {res:?} body={body:?}");
        framed = b"Content-Length: 0\r\n\r\n".to_vec();
        let mut reader = scode_lsp::transport::CappedLspReader::new(tokio::io::BufReader::new(std::io::Cursor::new(framed)));
        let mut body: Vec<u8> = vec![9];
        let res = reader.next_frame_with_body(&mut body).await;
        println!("frame zero-length -> {res:?} body={body:?}");
    });
}

fn main() {
    scode_lsp::mock_server::maybe_run_mock_server();
    if std::env::var_os("SCODE_MOCK_LSP").is_some() {
        return;
    }
    let which = std::env::args().nth(1).unwrap_or_else(|| "all".into());
    let _ = std::io::stdout().flush();
    match which.as_str() {
        "positions" => scenario_positions(),
        "swar" => scenario_swar(),
        "crcr" => scenario_crcr(),
        "watchdog" => scenario_watchdog(),
        "uri" => scenario_uri(),
        "frame" => scenario_frame(),
        "canonical" => scenario_canonical(),
        "rename" => scenario_rename_sync(),
        "renameclient" => scenario_rename_client(),
        "notinstalled" => scenario_notinstalled(),
        "renameconflict" => scenario_rename_conflict(),
        "notinstalledsup" => scenario_notinstalled_sup(),
        "collision" => extra::scenario_collision(),
        "closedheld" => extra::scenario_closed_held(),
        "aliasold" => extra::scenario_alias_old(),
        "willalias" => extra::scenario_willrename_alias(),
        "renamerace" => extra::scenario_rename_race(),
        "deadlock" => extra::scenario_deadlock(),
        "diaglookup" => extra::scenario_diaglookup(),
        "diaggen" => scenarios::scenario_diaggen(),
        "fileopsalias" => scenarios::scenario_fileopsalias(),
        "diaggen2" => attack::scenario_diaggen2(),
        "genrace" => attack::scenario_genrace(),
        "fileopsdisk" => attack::scenario_fileopsdisk(),
        "prepfalse" => attack::scenario_prepfalse(),
        "duprace" => scenarios::scenario_duprace(),
        "syncstress" => scenarios::scenario_syncstress(),
        "o7sim" => scenarios::scenario_o7sim(),
        "clientstress" => scenarios::scenario_clientstress(),
        _ => {
            scenario_positions();
            scenario_swar();
            scenario_crcr();
            scenario_frame();
        }
    }
}
